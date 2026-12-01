//! Git tools against a temporary repository, run through the executor.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod common;

use std::process::Command;

use craft_application::ports::ToolOutcomeStatus;
use serde_json::json;

use common::{Harness, completed, tools_harness};

fn git(dir: &std::path::Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git must be installed to run these tests");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn repo() -> Harness {
    let h = tools_harness();
    let root = h.root();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["config", "user.email", "test@example.invalid"]);
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    git(&root, &["add", "a.txt"]);
    git(&root, &["commit", "-q", "-m", "initial commit"]);
    h
}

#[tokio::test]
async fn status_diff_log_commit_flow() {
    let h = repo();
    let clean = completed(h.begin("git_status", json!({})).await);
    assert_eq!(
        clean.status,
        ToolOutcomeStatus::Succeeded,
        "{}",
        clean.model_text
    );
    assert!(clean.model_text.contains("## main"), "{}", clean.model_text);
    assert!(clean.model_text.contains("clean"));

    std::fs::write(h.root().join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(h.root().join("new.txt"), "n\n").unwrap();
    let dirty = completed(h.begin("git_status", json!({})).await);
    assert!(
        dirty.model_text.contains(".M a.txt"),
        "{}",
        dirty.model_text
    );
    assert!(dirty.model_text.contains("new.txt"));

    let diff = completed(h.begin("git_diff", json!({})).await);
    assert!(diff.model_text.contains("+two"), "{}", diff.model_text);
    let one = completed(h.begin("git_diff", json!({"path": "a.txt"})).await);
    assert!(one.model_text.contains("a.txt"));
    let staged = completed(h.begin("git_diff", json!({"staged": true})).await);
    assert!(staged.model_text.contains("(no changes)"));
    let both = completed(
        h.begin("git_diff", json!({"staged": true, "rev": "HEAD"}))
            .await,
    );
    assert_eq!(both.error_code.as_deref(), Some("tool.invalid_arguments"));

    let commit = completed(
        h.begin(
            "git_commit",
            json!({"message": "add two\n\nbody", "all": true}),
        )
        .await,
    );
    assert_eq!(
        commit.status,
        ToolOutcomeStatus::Succeeded,
        "{}",
        commit.model_text
    );
    assert!(commit.model_text.contains("add two"));

    let log = completed(h.begin("git_log", json!({"max_count": 5})).await);
    assert!(log.model_text.contains("add two"), "{}", log.model_text);
    assert!(log.model_text.contains("initial commit"));
    assert!(
        log.model_text.contains("craft"),
        "commit identity: {}",
        log.model_text
    );

    let nothing = completed(h.begin("git_commit", json!({"message": "again"})).await);
    assert_eq!(nothing.status, ToolOutcomeStatus::Failed);
    assert!(
        nothing.model_text.contains("nothing to commit"),
        "{}",
        nothing.model_text
    );
}

#[tokio::test]
async fn commit_paths_commits_only_the_named_files() {
    let h = repo();
    std::fs::write(h.root().join("x.txt"), "x\n").unwrap();
    std::fs::write(h.root().join("y.txt"), "y\n").unwrap();
    let c = completed(
        h.begin(
            "git_commit",
            json!({"message": "only x", "paths": ["x.txt"]}),
        )
        .await,
    );
    assert_eq!(c.status, ToolOutcomeStatus::Succeeded, "{}", c.model_text);
    let st = completed(h.begin("git_status", json!({})).await);
    assert!(st.model_text.contains("y.txt") && !st.model_text.contains("x.txt"));
    let both = completed(
        h.begin(
            "git_commit",
            json!({"message": "m", "paths": ["y.txt"], "all": true}),
        )
        .await,
    );
    assert_eq!(both.error_code.as_deref(), Some("tool.invalid_arguments"));
    // Paths outside the workspace are refused before git sees them.
    let esc = completed(
        h.begin("git_commit", json!({"message": "m", "paths": ["../x"]}))
            .await,
    );
    assert_eq!(esc.error_code.as_deref(), Some("tool.invalid_arguments"));
}

#[tokio::test]
async fn hooks_and_executable_repository_config_do_not_run() {
    let h = repo();
    let root = h.root();
    let hook_marker = root.join("hook-ran");
    let fsmonitor_marker = root.join("fsmonitor-ran");
    let hook = root.join(".git/hooks/pre-commit");
    std::fs::write(
        &hook,
        format!("#!/bin/sh\ntouch {}\n", hook_marker.display()),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    git(
        &root,
        &[
            "config",
            "core.fsmonitor",
            &format!("touch {}; true", fsmonitor_marker.display()),
        ],
    );
    std::fs::write(root.join("b.txt"), "b\n").unwrap();
    let st = completed(h.begin("git_status", json!({})).await);
    assert_eq!(st.status, ToolOutcomeStatus::Succeeded, "{}", st.model_text);
    let c = completed(
        h.begin("git_commit", json!({"message": "b", "all": true}))
            .await,
    );
    assert_eq!(c.status, ToolOutcomeStatus::Succeeded, "{}", c.model_text);
    assert!(!hook_marker.exists(), "repository hooks must not run");
    assert!(
        !fsmonitor_marker.exists(),
        "core.fsmonitor must be neutralised"
    );
}

#[tokio::test]
async fn revisions_cannot_inject_flags() {
    let h = repo();
    let out = completed(
        h.begin("git_diff", json!({"rev": "--output=/tmp/craft-pwned"}))
            .await,
    );
    assert_eq!(out.status, ToolOutcomeStatus::Failed, "{}", out.model_text);
    assert!(!std::path::Path::new("/tmp/craft-pwned").exists());
    let out = completed(h.begin("git_log", json!({"rev": "--all"})).await);
    assert_eq!(out.status, ToolOutcomeStatus::Failed, "{}", out.model_text);
}

#[tokio::test]
async fn not_a_repository_is_a_clean_failure() {
    let h = tools_harness();
    let out = completed(h.begin("git_status", json!({})).await);
    assert_eq!(out.status, ToolOutcomeStatus::Failed);
    assert!(
        out.model_text.to_lowercase().contains("repository"),
        "{}",
        out.model_text
    );
}
