//! File operations, path confinement, workspaces and snapshots.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;

use common::{fixture, fixture_with};
use craft_execution::{
    AuditAction, AuditOutcome, Capability, DestroyOptions, ExecContext, ExecutionError, Executor,
    FileKind, ListOptions, PathDenial, SensitivePaths, SnapshotRequest, WorkspaceSpec,
    WriteOptions,
};

fn files(f: &common::Fixture) -> &dyn craft_execution::FileSystem {
    f.executor.files().expect("files")
}

fn denied_with(err: &ExecutionError, reason: PathDenial) -> bool {
    matches!(err, ExecutionError::PathDenied { reason: r, .. } if *r == reason)
}

#[tokio::test]
async fn write_read_roundtrip_and_relative_paths() {
    let f = fixture();
    let ctx = ExecContext::new();
    let out = files(&f)
        .write_file(
            Path::new("a/b/c.txt"),
            b"hello",
            WriteOptions {
                create_parents: true,
                overwrite: true,
            },
            &ctx,
        )
        .await
        .unwrap();
    assert!(out.created);
    assert_eq!(out.bytes_written, 5);
    let data = files(&f)
        .read_file(Path::new("a/b/c.txt"), None, &ctx)
        .await
        .unwrap();
    assert_eq!(data, b"hello");

    // Absolute path inside the root works too.
    let abs = f.root.join("a/b/c.txt");
    assert_eq!(
        files(&f).read_file(&abs, None, &ctx).await.unwrap(),
        b"hello"
    );

    let again = files(&f)
        .write_file(Path::new("a/b/c.txt"), b"x", WriteOptions::default(), &ctx)
        .await
        .unwrap();
    assert!(!again.created);

    let err = files(&f)
        .write_file(
            Path::new("a/b/c.txt"),
            b"y",
            WriteOptions {
                create_parents: false,
                overwrite: false,
            },
            &ctx,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::AlreadyExists { .. }), "{err}");
    assert_eq!(
        files(&f)
            .read_file(Path::new("a/b/c.txt"), None, &ctx)
            .await
            .unwrap(),
        b"x"
    );

    let err = files(&f)
        .write_file(
            Path::new("missing/dir/x"),
            b"y",
            WriteOptions::default(),
            &ctx,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::NotFound { .. }), "{err}");
}

#[tokio::test]
async fn dotdot_and_absolute_escapes_are_denied_for_every_operation() {
    let f = fixture();
    let ctx = ExecContext::new();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "top secret").unwrap();
    let escape = format!(
        "../{}/secret.txt",
        outside.path().file_name().unwrap().to_string_lossy()
    );
    for p in [escape.as_str(), "../x", "/etc/passwd", "a/../../x"] {
        let p = Path::new(p);
        let e = files(&f).read_file(p, None, &ctx).await.unwrap_err();
        assert!(denied_with(&e, PathDenial::OutsideRoots), "read {p:?}: {e}");
        let e = files(&f)
            .write_file(p, b"x", WriteOptions::default(), &ctx)
            .await
            .unwrap_err();
        assert!(
            denied_with(&e, PathDenial::OutsideRoots),
            "write {p:?}: {e}"
        );
        let e = files(&f)
            .list_files(p, ListOptions::default(), &ctx)
            .await
            .unwrap_err();
        assert!(e.is_denied(), "list {p:?}: {e}");
        assert!(files(&f).stat(p, &ctx).await.unwrap_err().is_denied());
        assert!(
            files(&f)
                .remove(p, true, &ctx)
                .await
                .unwrap_err()
                .is_denied()
        );
        assert!(
            files(&f)
                .create_dir(p, true, &ctx)
                .await
                .unwrap_err()
                .is_denied()
        );
    }
    assert!(!outside.path().join("x").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_escape_is_denied_for_read_write_list_stat_remove() {
    let f = fixture();
    let ctx = ExecContext::new();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "top secret").unwrap();
    // Directory symlink and file symlink pointing outside, plus a dangling one.
    std::os::unix::fs::symlink(outside.path(), f.root.join("dirlink")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret.txt"), f.root.join("filelink")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("new.txt"), f.root.join("dangling")).unwrap();

    for p in ["dirlink/secret.txt", "filelink"] {
        let e = files(&f)
            .read_file(Path::new(p), None, &ctx)
            .await
            .unwrap_err();
        assert!(denied_with(&e, PathDenial::OutsideRoots), "{p}: {e}");
    }
    for p in ["dirlink/new.txt", "dangling", "dirlink/../new.txt"] {
        let e = files(&f)
            .write_file(Path::new(p), b"pwned", WriteOptions::default(), &ctx)
            .await
            .unwrap_err();
        assert!(e.is_denied(), "write {p}: {e}");
    }
    assert!(
        !outside.path().join("new.txt").exists(),
        "nothing written outside"
    );
    assert!(
        files(&f)
            .list_files(Path::new("dirlink"), ListOptions::default(), &ctx)
            .await
            .unwrap_err()
            .is_denied()
    );
    assert!(
        files(&f)
            .stat(Path::new("filelink"), &ctx)
            .await
            .unwrap_err()
            .is_denied()
    );
    assert!(
        files(&f)
            .create_dir(Path::new("dirlink/sub"), true, &ctx)
            .await
            .unwrap_err()
            .is_denied()
    );

    // Remove deletes the *link*, never the target.
    files(&f)
        .remove(Path::new("filelink"), false, &ctx)
        .await
        .unwrap();
    assert!(!f.root.join("filelink").exists());
    assert!(outside.path().join("secret.txt").exists());
    files(&f)
        .remove(Path::new("dirlink"), true, &ctx)
        .await
        .unwrap();
    assert!(outside.path().join("secret.txt").exists());

    // Denials are audited.
    assert!(
        f.audit
            .records()
            .iter()
            .any(|r| matches!(r.outcome, AuditOutcome::Denied { .. })
                && r.action == AuditAction::FileWrite)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_inside_root_is_followed() {
    let f = fixture();
    let ctx = ExecContext::new();
    std::fs::create_dir(f.root.join("real")).unwrap();
    std::fs::write(f.root.join("real/a.txt"), "inside").unwrap();
    std::os::unix::fs::symlink(f.root.join("real"), f.root.join("alias")).unwrap();
    assert_eq!(
        files(&f)
            .read_file(Path::new("alias/a.txt"), None, &ctx)
            .await
            .unwrap(),
        b"inside"
    );
}

#[tokio::test]
async fn read_size_cap_is_enforced_not_truncated() {
    let f = fixture();
    let ctx = ExecContext::new();
    std::fs::write(f.root.join("big.bin"), vec![b'x'; 2048]).unwrap();
    let e = files(&f)
        .read_file(Path::new("big.bin"), Some(1024), &ctx)
        .await
        .unwrap_err();
    assert!(
        matches!(
            e,
            ExecutionError::TooLarge {
                size: 2048,
                limit: 1024,
                ..
            }
        ),
        "{e}"
    );
    assert_eq!(
        files(&f)
            .read_file(Path::new("big.bin"), Some(2048), &ctx)
            .await
            .unwrap()
            .len(),
        2048
    );

    // The policy cap bounds a caller-supplied cap.
    let small = fixture_with(|b| {
        b.limits(craft_execution::ProcessLimits {
            max_file_bytes: 100,
            ..common::fast_limits()
        })
    });
    std::fs::write(small.root.join("f"), vec![b'x'; 500]).unwrap();
    assert!(matches!(
        files(&small)
            .read_file(Path::new("f"), Some(1 << 30), &ctx)
            .await,
        Err(ExecutionError::TooLarge { limit: 100, .. })
    ));
}

#[tokio::test]
async fn sensitive_paths_are_denied_with_explicit_allow_override() {
    let f = fixture();
    let ctx = ExecContext::new();
    std::fs::create_dir(f.root.join(".ssh")).unwrap();
    std::fs::write(f.root.join(".ssh/config"), "Host *").unwrap();
    std::fs::write(f.root.join(".env"), "A=1").unwrap();
    std::fs::write(f.root.join(".env.example"), "A=").unwrap();
    for p in [".ssh/config", ".env"] {
        let e = files(&f)
            .read_file(Path::new(p), None, &ctx)
            .await
            .unwrap_err();
        assert!(denied_with(&e, PathDenial::Sensitive), "{p}: {e}");
        let e = files(&f)
            .write_file(Path::new(p), b"x", WriteOptions::default(), &ctx)
            .await
            .unwrap_err();
        assert!(denied_with(&e, PathDenial::Sensitive), "{p}: {e}");
    }
    assert_eq!(
        files(&f)
            .read_file(Path::new(".env.example"), None, &ctx)
            .await
            .unwrap(),
        b"A="
    );
    // Listings hide sensitive entries.
    let listing = files(&f)
        .list_files(Path::new("."), ListOptions::default(), &ctx)
        .await
        .unwrap();
    let names: Vec<_> = listing.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(names, vec![".env.example"]);
}

#[tokio::test]
async fn allow_override_applies_to_the_allowed_path_only() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    std::fs::write(root.join(".env"), "A=1").unwrap();
    std::fs::write(root.join(".env.local"), "B=2").unwrap();
    let policy = std::sync::Arc::new(
        craft_execution::ExecutionPolicy::builder([root.clone()])
            .sensitive_paths(SensitivePaths::defaults().allow_path(root.join(".env")))
            .build()
            .unwrap(),
    );
    let exec = craft_execution::LocalExecutor::new(policy);
    let ctx = ExecContext::new();
    let fs = exec.files().unwrap();
    assert_eq!(
        fs.read_file(Path::new(".env"), None, &ctx).await.unwrap(),
        b"A=1"
    );
    assert!(
        fs.read_file(Path::new(".env.local"), None, &ctx)
            .await
            .unwrap_err()
            .is_denied()
    );
}

#[tokio::test]
async fn atomic_write_leaves_no_temp_files_and_never_exposes_partial_content() {
    let f = fixture();
    let ctx = ExecContext::new();
    let old = vec![b'o'; 256 * 1024];
    let new = vec![b'n'; 256 * 1024];
    files(&f)
        .write_file(Path::new("doc.txt"), &old, WriteOptions::default(), &ctx)
        .await
        .unwrap();
    let path = f.root.join("doc.txt");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = {
        let path = path.clone();
        let stop = stop.clone();
        let (old, new) = (old.clone(), new.clone());
        std::thread::spawn(move || {
            let mut reads = 0u32;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let data = std::fs::read(&path).unwrap();
                assert!(
                    data == old || data == new,
                    "partial content observed ({} bytes)",
                    data.len()
                );
                reads += 1;
            }
            reads
        })
    };
    for i in 0..20 {
        let data = if i % 2 == 0 { &new } else { &old };
        files(&f)
            .write_file(Path::new("doc.txt"), data, WriteOptions::default(), &ctx)
            .await
            .unwrap();
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(reader.join().unwrap() > 0);
    let leftovers: Vec<_> = std::fs::read_dir(&f.root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(leftovers, vec!["doc.txt".to_owned()]);
}

#[cfg(unix)]
#[tokio::test]
async fn write_preserves_permissions_of_replaced_file() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    let ctx = ExecContext::new();
    std::fs::write(f.root.join("run.sh"), "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(
        f.root.join("run.sh"),
        std::fs::Permissions::from_mode(0o750),
    )
    .unwrap();
    files(&f)
        .write_file(
            Path::new("run.sh"),
            b"#!/bin/sh\necho hi\n",
            WriteOptions::default(),
            &ctx,
        )
        .await
        .unwrap();
    let mode = std::fs::metadata(f.root.join("run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o750);
}

#[tokio::test]
async fn list_stat_mkdir_remove() {
    let f = fixture();
    let ctx = ExecContext::new();
    files(&f)
        .create_dir(Path::new("x/y"), true, &ctx)
        .await
        .unwrap();
    files(&f)
        .write_file(Path::new("x/y/z.txt"), b"zz", WriteOptions::default(), &ctx)
        .await
        .unwrap();
    files(&f)
        .write_file(Path::new("top.txt"), b"t", WriteOptions::default(), &ctx)
        .await
        .unwrap();

    let flat = files(&f)
        .list_files(Path::new("."), ListOptions::default(), &ctx)
        .await
        .unwrap();
    let flat: Vec<_> = flat
        .entries
        .iter()
        .map(|e| (e.path.as_str(), e.kind))
        .collect();
    assert_eq!(
        flat,
        vec![("top.txt", FileKind::File), ("x", FileKind::Directory)]
    );

    let deep = files(&f)
        .list_files(
            Path::new("."),
            ListOptions {
                recursive: true,
                max_entries: 100,
            },
            &ctx,
        )
        .await
        .unwrap();
    let paths: Vec<_> = deep.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, vec!["top.txt", "x", "x/y", "x/y/z.txt"]);
    assert!(!deep.truncated);

    let capped = files(&f)
        .list_files(
            Path::new("."),
            ListOptions {
                recursive: true,
                max_entries: 2,
            },
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(capped.entries.len(), 2);
    assert!(capped.truncated);

    let st = files(&f).stat(Path::new("x/y/z.txt"), &ctx).await.unwrap();
    assert_eq!((st.kind, st.size), (FileKind::File, 2));
    assert!(st.modified.is_some());
    assert!(matches!(
        files(&f).stat(Path::new("nope"), &ctx).await,
        Err(ExecutionError::NotFound { .. })
    ));

    // Non-empty directory needs `recursive`.
    assert!(files(&f).remove(Path::new("x"), false, &ctx).await.is_err());
    files(&f).remove(Path::new("x"), true, &ctx).await.unwrap();
    assert!(!f.root.join("x").exists());

    // The workspace root itself can never be removed.
    for p in [".", ""] {
        if p.is_empty() {
            continue;
        }
        let e = files(&f)
            .remove(Path::new(p), true, &ctx)
            .await
            .unwrap_err();
        assert!(denied_with(&e, PathDenial::WorkspaceRoot), "{e}");
    }
    assert!(f.root.exists());
}

#[tokio::test]
async fn cancelled_context_short_circuits_file_operations() {
    let f = fixture();
    let ctx = ExecContext::new();
    ctx.cancel.cancel();
    assert!(matches!(
        files(&f).read_file(Path::new("a"), None, &ctx).await,
        Err(ExecutionError::Cancelled)
    ));
}

#[tokio::test]
async fn mutations_are_audited_without_contents() {
    let f = fixture();
    let ctx = ExecContext::new();
    files(&f)
        .write_file(
            Path::new("n.txt"),
            b"private payload",
            WriteOptions::default(),
            &ctx,
        )
        .await
        .unwrap();
    files(&f)
        .remove(Path::new("n.txt"), false, &ctx)
        .await
        .unwrap();
    let recs = f.audit.records();
    let actions: Vec<_> = recs.iter().map(|r| r.action).collect();
    assert_eq!(
        actions,
        vec![AuditAction::FileWrite, AuditAction::FileRemove]
    );
    let json = serde_json::to_string(&recs).unwrap();
    assert!(!json.contains("private payload"));
}

#[tokio::test]
async fn workspace_provisioning_requires_force_for_content() {
    let f = fixture();
    let ctx = ExecContext::new();
    let ws = f.executor.workspaces().unwrap();
    let info = ws
        .create_workspace(WorkspaceSpec::at("proj"), &ctx)
        .await
        .unwrap();
    assert!(info.exists && !info.has_content && !info.is_git_repository);
    std::fs::create_dir(f.root.join("proj/.git")).unwrap();
    std::fs::write(f.root.join("proj/a"), "1").unwrap();
    let info = ws.inspect_workspace(Path::new("proj"), &ctx).await.unwrap();
    assert!(info.is_git_repository && info.has_content);

    let e = ws
        .destroy_workspace(Path::new("proj"), DestroyOptions::default(), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(e, ExecutionError::InvalidState(_)), "{e}");
    assert!(f.root.join("proj/a").exists());
    ws.destroy_workspace(Path::new("proj"), DestroyOptions { force: true }, &ctx)
        .await
        .unwrap();
    assert!(!f.root.join("proj").exists());

    // Outside the roots and the root itself are denied.
    assert!(
        ws.create_workspace(WorkspaceSpec::at("/tmp/definitely-elsewhere"), &ctx)
            .await
            .unwrap_err()
            .is_denied()
    );
    assert!(
        ws.destroy_workspace(Path::new("."), DestroyOptions { force: true }, &ctx)
            .await
            .unwrap_err()
            .is_denied()
    );
}

#[tokio::test]
async fn snapshot_capability_is_declared_only_when_configured() {
    let f = fixture();
    let ctx = ExecContext::new();
    assert!(!f.executor.capabilities().snapshots);
    assert!(f.executor.snapshots().is_none());
    let e = craft_execution::ExecutorExt::require_snapshots(&*f.executor)
        .err()
        .unwrap();
    assert!(matches!(
        e,
        ExecutionError::Unsupported {
            capability: Capability::Snapshots
        }
    ));
    let _ = ctx;
}

#[tokio::test]
async fn snapshot_and_restore_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let snaps = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let policy = std::sync::Arc::new(
        craft_execution::ExecutionPolicy::builder([root.clone()])
            .build()
            .unwrap(),
    );
    let exec = craft_execution::LocalExecutor::new(policy).with_snapshot_dir(snaps.path());
    exec.check_consistency().unwrap();
    assert!(exec.capabilities().snapshots);
    let ctx = ExecContext::new();

    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
    std::fs::write(root.join("README"), "v1").unwrap();
    std::fs::create_dir_all(root.join("target/debug")).unwrap();
    std::fs::write(root.join("target/debug/big"), "artifact").unwrap();

    let snap = exec
        .snapshots()
        .unwrap()
        .snapshot(
            SnapshotRequest {
                workspace: root.clone(),
                exclude: vec!["target".into()],
            },
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(snap.file_count, 2);

    // Mutate: change, delete, add, replace a directory by a file.
    std::fs::write(root.join("README"), "v2").unwrap();
    std::fs::remove_file(root.join("src/main.rs")).unwrap();
    std::fs::write(root.join("extra.txt"), "new").unwrap();
    std::fs::write(root.join("target/debug/big"), "changed artifact").unwrap();

    exec.snapshots()
        .unwrap()
        .restore(&snap, &ctx)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(root.join("README")).unwrap(), "v1");
    assert_eq!(
        std::fs::read_to_string(root.join("src/main.rs")).unwrap(),
        "fn main() {}"
    );
    assert!(
        !root.join("extra.txt").exists(),
        "files absent from the snapshot are removed"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("target/debug/big")).unwrap(),
        "changed artifact",
        "excluded names are preserved"
    );

    // Hostile snapshot ids cannot traverse.
    let mut bad = snap.clone();
    bad.id = "../../etc".into();
    assert!(matches!(
        exec.snapshots().unwrap().restore(&bad, &ctx).await,
        Err(ExecutionError::InvalidInput(_))
    ));
    bad.id = "deadbeef".into();
    assert!(matches!(
        exec.snapshots().unwrap().restore(&bad, &ctx).await,
        Err(ExecutionError::NotFound { .. })
    ));
}
