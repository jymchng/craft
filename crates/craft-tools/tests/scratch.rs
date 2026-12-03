//! The tool runtime and the session scratch directory (ADR 0030): real
//! built-in tools, a real broker and a real local executor.
//!
//! The harness has no allow rule, so everything asks by default; only what
//! the `scratch` policy source covers runs without an approval.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::PathBuf;

use craft_application::ports::ToolOutcomeStatus;
use craft_domain::entities::{PermissionCategory, PolicyEffect};
use craft_domain::ids::SessionId;
use craft_permissions::ScratchPolicy;
use serde_json::json;

use common::{Harness, HarnessOptions, awaiting, completed, rejected, rule};

fn harness(policy: ScratchPolicy, rules: Vec<craft_permissions::PolicyRule>) -> Harness {
    let h = Harness::with(HarnessOptions {
        rules,
        scratch: Some(policy),
        ..HarnessOptions::default()
    });
    craft_tools::register_builtins(&h.registry, &craft_tools::BuiltinConfig::default()).unwrap();
    h
}

/// The scratch directory of `session`, created the way the daemon does.
fn scratch_of(h: &Harness, session: SessionId) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let root = h.scratch.as_ref().unwrap().path().canonicalize().unwrap();
    let dir = root.join(session.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

fn text(path: &std::path::Path) -> String {
    path.to_str().unwrap().to_owned()
}

#[tokio::test]
async fn files_and_commands_in_the_own_scratch_directory_need_no_approval() {
    let h = harness(ScratchPolicy::FilesAndShell, Vec::new());
    let dir = scratch_of(&h, h.session_id);
    let script = dir.join("run.sh");

    let wrote = completed(
        h.begin(
            "fs_write",
            json!({"path": text(&script), "content": "echo made > out.txt\n"}),
        )
        .await,
    );
    assert_eq!(wrote.status, ToolOutcomeStatus::Succeeded, "{wrote:?}");
    assert!(script.is_file());

    let ran = completed(
        h.begin(
            "shell_run",
            json!({"argv": ["sh", "run.sh"], "cwd": text(&dir)}),
        )
        .await,
    );
    assert_eq!(ran.status, ToolOutcomeStatus::Succeeded, "{ran:?}");
    assert_eq!(
        std::fs::read_to_string(dir.join("out.txt")).unwrap().trim(),
        "made"
    );

    let read = completed(
        h.begin("fs_read", json!({"path": text(&dir.join("out.txt"))}))
            .await,
    );
    assert!(read.model_text.contains("made"), "{}", read.model_text);

    // No approval was ever created.
    assert!(!h.event_kinds().iter().any(|k| k == "permission.requested"));
    // Nothing landed in the workspace.
    assert!(!h.root().join("out.txt").exists());
}

#[tokio::test]
async fn the_workspace_and_everything_else_still_ask() {
    let h = harness(ScratchPolicy::FilesAndShell, Vec::new());
    let dir = scratch_of(&h, h.session_id);

    // A project file.
    awaiting(
        h.begin("fs_write", json!({"path": "project.txt", "content": "x"}))
            .await,
    );
    assert!(!h.root().join("project.txt").exists());
    // A command in the workspace (no cwd).
    awaiting(h.begin("shell_run", json!({"argv": ["true"]})).await);
    // A command in scratch that names a path outside it.
    awaiting(
        h.begin(
            "shell_run",
            json!({"argv": ["cat", "/etc/hostname"], "cwd": text(&dir)}),
        )
        .await,
    );
    // ... or climbs out of it.
    awaiting(
        h.begin(
            "shell_run",
            json!({"argv": ["ls", "../.."], "cwd": text(&dir)}),
        )
        .await,
    );
    // ... or uses a shell construct the tokenizer cannot see through.
    awaiting(
        h.begin(
            "shell_run",
            json!({"command": "echo $(cat /etc/hostname)", "cwd": text(&dir)}),
        )
        .await,
    );
}

#[tokio::test]
async fn another_sessions_scratch_directory_is_not_covered() {
    let h = harness(ScratchPolicy::FilesAndShell, Vec::new());
    scratch_of(&h, h.session_id);
    let theirs = scratch_of(&h, SessionId::new());
    std::fs::write(theirs.join("secret.txt"), "theirs").unwrap();

    awaiting(
        h.begin("fs_read", json!({"path": text(&theirs.join("secret.txt"))}))
            .await,
    );
    awaiting(
        h.begin(
            "fs_write",
            json!({"path": text(&theirs.join("mine.txt")), "content": "x"}),
        )
        .await,
    );
    awaiting(
        h.begin(
            "shell_run",
            json!({"argv": ["ls"], "cwd": text(&theirs)}),
        )
        .await,
    );
    assert!(!theirs.join("mine.txt").exists());
}

#[tokio::test]
async fn traversal_and_symlinks_out_of_scratch_lose_the_pre_approval() {
    let h = harness(ScratchPolicy::FilesAndShell, Vec::new());
    let dir = scratch_of(&h, h.session_id);
    let project_file = h.root().join("project.txt");
    std::fs::write(&project_file, "original").unwrap();

    // `..` out of the directory, back into the workspace.
    let climbing = format!("{}/../../escape.txt", text(&dir));
    let d = h
        .begin("fs_write", json!({"path": climbing, "content": "x"}))
        .await;
    assert!(
        !matches!(&d, craft_application::ports::ToolDisposition::Completed(o)
            if o.status == ToolOutcomeStatus::Succeeded),
        "a path that leaves scratch must not be written without approval: {d:?}"
    );

    // A link inside scratch that points at a project file.
    std::os::unix::fs::symlink(&project_file, dir.join("link.txt")).unwrap();
    let d = h
        .begin(
            "fs_write",
            json!({"path": text(&dir.join("link.txt")), "content": "overwritten"}),
        )
        .await;
    assert!(
        !matches!(&d, craft_application::ports::ToolDisposition::Completed(o)
            if o.status == ToolOutcomeStatus::Succeeded),
        "{d:?}"
    );
    assert_eq!(std::fs::read_to_string(&project_file).unwrap(), "original");

    // A linked directory.
    std::os::unix::fs::symlink(h.root(), dir.join("proj")).unwrap();
    let d = h
        .begin(
            "fs_write",
            json!({"path": text(&dir.join("proj/new.txt")), "content": "x"}),
        )
        .await;
    assert!(
        !matches!(&d, craft_application::ports::ToolDisposition::Completed(o)
            if o.status == ToolOutcomeStatus::Succeeded),
        "{d:?}"
    );
    assert!(!h.root().join("new.txt").exists());
    // ... and a command whose working directory is that link.
    awaiting(
        h.begin(
            "shell_run",
            json!({"argv": ["ls"], "cwd": text(&dir.join("proj"))}),
        )
        .await,
    );
}

#[tokio::test]
async fn a_scratch_directory_replaced_by_a_symlink_is_not_trusted() {
    let h = harness(ScratchPolicy::FilesAndShell, Vec::new());
    let root = h.scratch.as_ref().unwrap().path().canonicalize().unwrap();
    // Somebody planted a link where the session's directory should be.
    let dir = root.join(h.session_id.to_string());
    std::os::unix::fs::symlink(h.root(), &dir).unwrap();
    let d = h
        .begin(
            "fs_write",
            json!({"path": text(&dir.join("planted.txt")), "content": "x"}),
        )
        .await;
    assert!(
        !matches!(&d, craft_application::ports::ToolDisposition::Completed(o)
            if o.status == ToolOutcomeStatus::Succeeded),
        "{d:?}"
    );
    assert!(!h.root().join("planted.txt").exists());
}

#[tokio::test]
async fn deny_rules_win_and_files_mode_keeps_commands_asking() {
    // A deny rule on writes applies inside scratch too.
    let h = harness(
        ScratchPolicy::FilesAndShell,
        vec![rule(PolicyEffect::Deny, PermissionCategory::FilesystemWrite)],
    );
    let dir = scratch_of(&h, h.session_id);
    let out = rejected(
        h.begin(
            "fs_write",
            json!({"path": text(&dir.join("a.txt")), "content": "x"}),
        )
        .await,
    );
    assert_eq!(out.status, ToolOutcomeStatus::Denied, "{out:?}");
    assert!(!dir.join("a.txt").exists());

    // `files`: files yes, commands no.
    let h = harness(ScratchPolicy::Files, Vec::new());
    let dir = scratch_of(&h, h.session_id);
    completed(
        h.begin(
            "fs_write",
            json!({"path": text(&dir.join("a.txt")), "content": "x"}),
        )
        .await,
    );
    awaiting(
        h.begin(
            "shell_run",
            json!({"argv": ["ls"], "cwd": text(&dir)}),
        )
        .await,
    );

    // `off`: nothing is pre-approved.
    let h = harness(ScratchPolicy::Off, Vec::new());
    let dir = scratch_of(&h, h.session_id);
    awaiting(
        h.begin(
            "fs_write",
            json!({"path": text(&dir.join("a.txt")), "content": "x"}),
        )
        .await,
    );
}
