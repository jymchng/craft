//! File and search tools against a real `LocalExecutor` in a temp workspace.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod common;

use craft_application::ports::{ToolHost, ToolOutcomeStatus};
use serde_json::json;

use common::{Harness, completed, rejected, tools_harness};

fn write(h: &Harness, rel: &str, content: &str) {
    let p = h.root().join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

#[tokio::test]
async fn write_read_round_trip() {
    let h = tools_harness();
    let w = completed(
        h.begin(
            "fs_write",
            json!({"path": "notes/a.txt", "content": "one\ntwo\nthree\n"}),
        )
        .await,
    );
    assert_eq!(w.status, ToolOutcomeStatus::Succeeded);
    assert!(w.model_text.starts_with("created"), "{}", w.model_text);
    let w2 = completed(
        h.begin(
            "fs_write",
            json!({"path": "notes/a.txt", "content": "uno\n"}),
        )
        .await,
    );
    assert!(w2.model_text.starts_with("overwrote"));
    let r = completed(h.begin("fs_read", json!({"path": "notes/a.txt"})).await);
    assert_eq!(r.model_text, "uno\n");
    assert!(!h.root().join("notes").join(".a.txt.tmp").exists());
}

#[tokio::test]
async fn write_without_overwrite_refuses_existing_file() {
    let h = tools_harness();
    write(&h, "x.txt", "keep");
    let out = completed(
        h.begin(
            "fs_write",
            json!({"path": "x.txt", "content": "new", "overwrite": false}),
        )
        .await,
    );
    assert_eq!(out.status, ToolOutcomeStatus::Failed);
    assert_eq!(out.error_code.as_deref(), Some("execution.already_exists"));
    assert_eq!(
        std::fs::read_to_string(h.root().join("x.txt")).unwrap(),
        "keep"
    );
}

#[tokio::test]
async fn read_offset_limit_and_trailer() {
    let h = tools_harness();
    let body: String = (1..=10).map(|i| format!("line {i}\n")).collect();
    write(&h, "f.txt", &body);
    let r = completed(
        h.begin("fs_read", json!({"path": "f.txt", "offset": 3, "limit": 2}))
            .await,
    );
    assert!(
        r.model_text.starts_with("line 3\nline 4\n"),
        "{}",
        r.model_text
    );
    assert!(r.model_text.contains("[showing lines 3-4 of 10]"));
    let past = completed(
        h.begin("fs_read", json!({"path": "f.txt", "offset": 50}))
            .await,
    );
    assert!(past.model_text.contains("no lines at offset 50"));
}

#[tokio::test]
async fn read_detects_binary_and_enforces_the_size_cap() {
    let h = tools_harness();
    std::fs::write(h.root().join("b.bin"), [0u8, 1, 2, 3, 0, 255]).unwrap();
    let r = completed(h.begin("fs_read", json!({"path": "b.bin"})).await);
    assert!(r.model_text.contains("binary file"), "{}", r.model_text);
    std::fs::write(h.root().join("huge.txt"), vec![b'a'; 3 * 1024 * 1024]).unwrap();
    let r = completed(h.begin("fs_read", json!({"path": "huge.txt"})).await);
    assert_eq!(r.status, ToolOutcomeStatus::Failed);
    assert_eq!(r.error_code.as_deref(), Some("execution.too_large"));
}

#[tokio::test]
async fn paths_outside_the_workspace_are_refused() {
    let h = tools_harness();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("pwned.txt");
    // Lexical escape: rejected before any permission request.
    for rel in ["../escape.txt", "a/../../escape.txt"] {
        let out = rejected(
            h.begin("fs_write", json!({"path": rel, "content": "x"}))
                .await,
        );
        assert_eq!(
            out.error_code.as_deref(),
            Some("tool.invalid_arguments"),
            "{rel}"
        );
    }
    // Absolute path outside the workspace: the policy engine does not honour a
    // category-wide allow there, so it needs approval; even when approved the
    // executor policy refuses it.
    let id = craft_domain::ids::ToolExecutionId::new();
    let d = h
        .runtime
        .begin(
            h.call_with_id(
                "fs_write",
                json!({"path": target.to_string_lossy(), "content": "x"}),
                id,
            ),
            h.ctx(),
        )
        .await
        .unwrap();
    let (_, approval) = common::awaiting(d);
    assert!(!target.exists());
    h.approve(approval).await;
    let out = completed(h.runtime.resume(id, h.ctx()).await.unwrap());
    assert_eq!(out.status, ToolOutcomeStatus::Failed);
    assert_eq!(out.error_code.as_deref(), Some("execution.path_denied"));
    assert!(!target.exists());
    // NUL and empty paths.
    for bad in ["", "a\u{0}b"] {
        let out = rejected(h.begin("fs_read", json!({"path": bad})).await);
        assert_eq!(out.status, ToolOutcomeStatus::Failed, "{bad:?}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn symlinks_cannot_escape_the_workspace() {
    let h = tools_harness();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "TOPSECRET").unwrap();
    std::os::unix::fs::symlink(outside.path(), h.root().join("link")).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("secret.txt"),
        h.root().join("file_link"),
    )
    .unwrap();

    let r = completed(h.begin("fs_read", json!({"path": "link/secret.txt"})).await);
    assert_eq!(r.error_code.as_deref(), Some("execution.path_denied"));
    assert!(!r.model_text.contains("TOPSECRET"));
    let r = completed(h.begin("fs_read", json!({"path": "file_link"})).await);
    assert_eq!(r.error_code.as_deref(), Some("execution.path_denied"));
    let w = completed(
        h.begin("fs_write", json!({"path": "link/new.txt", "content": "x"}))
            .await,
    );
    assert_eq!(w.error_code.as_deref(), Some("execution.path_denied"));
    assert!(!outside.path().join("new.txt").exists());
    let g = completed(h.begin("fs_grep", json!({"pattern": "TOPSECRET"})).await);
    assert!(!g.model_text.contains("TOPSECRET"), "{}", g.model_text);
}

#[tokio::test]
async fn edit_replaces_a_unique_string_and_shows_a_diff() {
    let h = tools_harness();
    write(&h, "src/lib.rs", "fn main() {\n    println!(\"hi\");\n}\n");
    let out = completed(
        h.begin(
            "fs_edit",
            json!({"path": "src/lib.rs", "old_string": "\"hi\"", "new_string": "\"hello\""}),
        )
        .await,
    );
    assert_eq!(
        out.status,
        ToolOutcomeStatus::Succeeded,
        "{}",
        out.model_text
    );
    assert!(
        out.model_text.contains("-    println!(\"hi\");"),
        "{}",
        out.model_text
    );
    assert!(out.model_text.contains("+    println!(\"hello\");"));
    assert!(out.model_text.contains("--- a/"), "{}", out.model_text);
    assert_eq!(
        std::fs::read_to_string(h.root().join("src/lib.rs")).unwrap(),
        "fn main() {\n    println!(\"hello\");\n}\n"
    );
}

#[tokio::test]
async fn edit_enforces_uniqueness_unless_replace_all() {
    let h = tools_harness();
    write(&h, "a.txt", "foo bar foo\n");
    let amb = completed(
        h.begin(
            "fs_edit",
            json!({"path": "a.txt", "old_string": "foo", "new_string": "baz"}),
        )
        .await,
    );
    assert_eq!(amb.error_code.as_deref(), Some("fs_edit.ambiguous"));
    assert_eq!(
        std::fs::read_to_string(h.root().join("a.txt")).unwrap(),
        "foo bar foo\n"
    );
    let none = completed(
        h.begin(
            "fs_edit",
            json!({"path": "a.txt", "old_string": "nope", "new_string": "x"}),
        )
        .await,
    );
    assert_eq!(none.error_code.as_deref(), Some("fs_edit.not_found"));
    let same = completed(
        h.begin(
            "fs_edit",
            json!({"path": "a.txt", "old_string": "foo", "new_string": "foo"}),
        )
        .await,
    );
    assert_eq!(same.error_code.as_deref(), Some("tool.invalid_arguments"));
    let all = completed(
        h.begin(
            "fs_edit",
            json!({"path": "a.txt", "old_string": "foo", "new_string": "baz", "replace_all": true}),
        )
        .await,
    );
    assert_eq!(all.status, ToolOutcomeStatus::Succeeded);
    assert_eq!(
        std::fs::read_to_string(h.root().join("a.txt")).unwrap(),
        "baz bar baz\n"
    );
    // Empty old_string is rejected by the schema.
    let empty = rejected(
        h.begin(
            "fs_edit",
            json!({"path": "a.txt", "old_string": "", "new_string": "x"}),
        )
        .await,
    );
    assert_eq!(empty.error_code.as_deref(), Some("tool.invalid_arguments"));
}

#[tokio::test]
async fn list_hides_dot_git_and_supports_recursion() {
    let h = tools_harness();
    write(&h, "a.txt", "1");
    write(&h, "d/b.txt", "22");
    write(&h, ".git/config", "x");
    let flat = completed(h.begin("fs_list", json!({})).await);
    assert!(
        flat.model_text.contains("f a.txt (1 bytes)"),
        "{}",
        flat.model_text
    );
    assert!(flat.model_text.contains("d d/"));
    assert!(!flat.model_text.contains(".git"));
    let deep = completed(h.begin("fs_list", json!({"recursive": true})).await);
    assert!(deep.model_text.contains("d/b.txt"));
    assert!(!deep.model_text.contains(".git"));
    let empty_dir = h.root().join("empty");
    std::fs::create_dir(&empty_dir).unwrap();
    let e = completed(h.begin("fs_list", json!({"path": "empty"})).await);
    assert!(e.model_text.contains("(empty)"));
}

#[tokio::test]
async fn glob_matches_at_any_depth_and_is_sorted() {
    let h = tools_harness();
    write(&h, "src/b.rs", "");
    write(&h, "src/a.rs", "");
    write(&h, "src/deep/c.rs", "");
    write(&h, "README.md", "");
    write(&h, ".git/x.rs", "");
    let r = completed(h.begin("fs_glob", json!({"pattern": "*.rs"})).await);
    assert_eq!(r.model_text, "src/a.rs\nsrc/b.rs\nsrc/deep/c.rs");
    let r = completed(h.begin("fs_glob", json!({"pattern": "src/*.rs"})).await);
    assert_eq!(r.model_text, "src/a.rs\nsrc/b.rs");
    let r = completed(
        h.begin("fs_glob", json!({"pattern": "**/*.md", "path": "."}))
            .await,
    );
    assert_eq!(r.model_text, "README.md");
    let none = completed(h.begin("fs_glob", json!({"pattern": "*.zzz"})).await);
    assert!(none.model_text.contains("(no matches)"));
    // `..` in patterns and bad globs are rejected.
    let bad = completed(h.begin("fs_glob", json!({"pattern": "../*"})).await);
    assert_eq!(bad.error_code.as_deref(), Some("tool.invalid_arguments"));
    let bad = completed(h.begin("fs_glob", json!({"pattern": "[abc"})).await);
    assert_eq!(bad.error_code.as_deref(), Some("tool.invalid_arguments"));
}

#[tokio::test]
async fn grep_finds_matches_with_filters_and_bounds() {
    let h = tools_harness();
    write(&h, "a.rs", "fn alpha() {}\nfn Beta() {}\n");
    write(&h, "b.txt", "alpha in text\n");
    std::fs::write(h.root().join("bin.dat"), b"alpha\0binary").unwrap();
    write(&h, ".git/HEAD", "alpha");
    let r = completed(h.begin("fs_grep", json!({"pattern": "alpha"})).await);
    assert!(
        r.model_text.contains("a.rs:1: fn alpha() {}"),
        "{}",
        r.model_text
    );
    assert!(r.model_text.contains("b.txt:1: alpha in text"));
    assert!(!r.model_text.contains("HEAD"), "{}", r.model_text);
    assert!(
        r.model_text.contains("skipped"),
        "binary file is skipped: {}",
        r.model_text
    );
    let r = completed(
        h.begin("fs_grep", json!({"pattern": "alpha", "glob": "*.rs"}))
            .await,
    );
    assert!(r.model_text.contains("a.rs") && !r.model_text.contains("b.txt"));
    let r = completed(
        h.begin(
            "fs_grep",
            json!({"pattern": "beta", "case_insensitive": true}),
        )
        .await,
    );
    assert!(r.model_text.contains("a.rs:2"));
    let r = completed(
        h.begin("fs_grep", json!({"pattern": "a.b", "fixed_string": true}))
            .await,
    );
    assert!(r.model_text.contains("(no matches)"));
    let bad = completed(h.begin("fs_grep", json!({"pattern": "("})).await);
    assert_eq!(bad.error_code.as_deref(), Some("tool.invalid_arguments"));
    // A single file path works.
    let r = completed(
        h.begin("fs_grep", json!({"pattern": "alpha", "path": "b.txt"}))
            .await,
    );
    assert!(r.model_text.contains("b.txt:1"), "{}", r.model_text);
}

#[tokio::test]
async fn grep_result_cap_is_enforced() {
    let h = tools_harness();
    let body: String = (0..300).map(|i| format!("hit {i}\n")).collect();
    write(&h, "many.txt", &body);
    let r = completed(
        h.begin("fs_grep", json!({"pattern": "hit", "max_results": 10}))
            .await,
    );
    assert_eq!(
        r.model_text.matches("many.txt:").count(),
        10,
        "{}",
        r.model_text
    );
    assert!(r.truncated);
}

#[tokio::test]
async fn catastrophic_regex_is_bounded() {
    let h = tools_harness();
    write(&h, "a.txt", &"a".repeat(10_000));
    // Linear-time engine: this returns promptly instead of hanging.
    let r = completed(h.begin("fs_grep", json!({"pattern": "(a+)+$"})).await);
    assert_eq!(r.status, ToolOutcomeStatus::Succeeded);
    // An oversized compiled program is refused.
    let r = completed(
        h.begin(
            "fs_grep",
            json!({"pattern": "(((a{1000}){1000}){1000}){1000}"}),
        )
        .await,
    );
    assert_eq!(r.error_code.as_deref(), Some("tool.invalid_arguments"));
}
