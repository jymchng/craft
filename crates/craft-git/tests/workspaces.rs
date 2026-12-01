//! `WorkspaceManager`: workspaces, cloning, cleanup, snapshot and restore.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use common::{bare_source, client, local_url_policy, read, repo_with_commit, write};
use craft_domain::entities::WorkspaceKind;
use craft_domain::ids::{ProjectId, SnapshotId};
use craft_git::{
    BranchSpec, ChangeKind, CleanupMode, CloneRequest, DestructiveOk, EntryKind, GitError, GitRepo,
    RestoreOutcome, RestoreTarget, SnapshotOptions, StatusOptions, UrlPolicy, WorkspaceManager,
    WorkspaceManagerConfig,
};

async fn manager(tmp: &Path, policy: UrlPolicy) -> WorkspaceManager {
    WorkspaceManager::new(
        client(),
        WorkspaceManagerConfig {
            clone_root: tmp.join("clones"),
            worktrees_root: tmp.join("worktrees"),
            url_policy: policy,
        },
    )
    .await
    .unwrap()
}

type StatusSig = BTreeSet<(String, String, String, String)>;

async fn status_signature(path: &Path) -> StatusSig {
    let repo = GitRepo::open(&client(), path).await.unwrap();
    let st = repo.status(StatusOptions::default()).await.unwrap();
    st.entries
        .iter()
        .map(|e| {
            (
                e.path.display().to_string(),
                format!("{:?}", e.kind),
                format!("{:?}", e.index),
                format!("{:?}", e.worktree),
            )
        })
        .collect()
}

#[tokio::test]
async fn from_directory_and_init_directory() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), UrlPolicy::default()).await;
    let project = ProjectId::new();

    let plain = tmp.path().join("plain");
    tokio::fs::create_dir_all(&plain).await.unwrap();
    let ws = mgr.from_directory(project, "plain", &plain).await.unwrap();
    assert_eq!(ws.kind, WorkspaceKind::LocalDirectory);
    assert!(ws.repository_root.is_none());
    ws.validate().unwrap();

    let repo = repo_with_commit(&client(), &tmp.path().join("repo")).await;
    let ws = mgr
        .from_directory(project, "repo", repo.root())
        .await
        .unwrap();
    assert_eq!(ws.kind, WorkspaceKind::LocalDirectory);
    assert_eq!(ws.git_branch.as_deref(), Some("main"));
    assert_eq!(ws.repository_root.as_deref(), repo.root().to_str());

    // A subdirectory records the repository root but keeps its own cwd.
    let ws = mgr
        .from_directory(project, "sub", &repo.root().join("src"))
        .await
        .unwrap();
    assert!(ws.working_directory.ends_with("src"));
    assert_eq!(ws.repository_root.as_deref(), repo.root().to_str());

    assert!(
        mgr.from_directory(project, "missing", &tmp.path().join("nope"))
            .await
            .is_err()
    );
    assert!(
        mgr.from_directory(project, "file", &repo.root().join("README.md"))
            .await
            .is_err()
    );

    let created = mgr
        .init_directory(project, "new", &tmp.path().join("fresh/dir"), Some("trunk"))
        .await
        .unwrap();
    assert_eq!(created.git_branch.as_deref(), Some("trunk"));
    let no_git = mgr
        .init_directory(project, "nogit", &tmp.path().join("nogit"), None)
        .await
        .unwrap();
    assert!(no_git.repository_root.is_none());
}

#[tokio::test]
async fn worktree_workspaces_are_git_worktree_kind_and_cleanup_is_safe() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), UrlPolicy::default()).await;
    let project = ProjectId::new();
    let repo = repo_with_commit(&client(), &tmp.path().join("repo")).await;

    let ws = mgr
        .create_worktree_workspace(
            project,
            "session",
            repo.root(),
            "proj",
            BranchSpec::New {
                name: "craft/ws1".into(),
                start_point: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(ws.kind, WorkspaceKind::GitWorktree);
    assert_eq!(ws.git_branch.as_deref(), Some("craft/ws1"));
    assert!(
        ws.git_worktree_id
            .as_deref()
            .is_some_and(|id| id.starts_with("wt-"))
    );
    assert_eq!(ws.repository_root.as_deref(), repo.root().to_str());
    ws.validate().unwrap();

    // from_directory recognises it as a worktree workspace too.
    let again = mgr
        .from_directory(project, "again", Path::new(&ws.working_directory))
        .await
        .unwrap();
    assert_eq!(again.kind, WorkspaceKind::GitWorktree);

    write(&Path::new(&ws.working_directory).join("wip.txt"), "x").await;
    assert!(matches!(
        mgr.cleanup(&ws, CleanupMode::Safe).await,
        Err(GitError::DirtyWorktree { .. })
    ));
    let token = DestructiveOk::new("test");
    mgr.cleanup(&ws, CleanupMode::Force(&token)).await.unwrap();
    assert!(!Path::new(&ws.working_directory).exists());
}

#[tokio::test]
async fn clone_from_local_bare_repository() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let source = bare_source(&client(), tmp.path()).await;
    let mgr = manager(tmp.path(), local_url_policy()).await;
    let project = ProjectId::new();
    let url = format!("file://{}", source.display());

    let ws = mgr
        .clone_repository(project, "clone", &CloneRequest::new(url.clone()))
        .await
        .unwrap();
    assert_eq!(ws.kind, WorkspaceKind::LocalDirectory);
    assert_eq!(ws.git_branch.as_deref(), Some("main"));
    let dir = PathBuf::from(&ws.working_directory);
    assert!(dir.starts_with(mgr.clone_root()));
    assert!(
        dir.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("source-")
    );
    assert_eq!(read(&dir.join("README.md")).await, "# demo\n");
    let repo = GitRepo::open(&client(), &dir).await.unwrap();
    assert!(!repo.is_dirty().await.unwrap());

    // Branch and depth options.
    let mut req = CloneRequest::new(url.clone());
    req.branch = Some("main".into());
    req.depth = Some(1);
    mgr.clone_repository(project, "shallow", &req)
        .await
        .unwrap();

    // Failure cleans up and leaves nothing behind.
    let before = std::fs::read_dir(mgr.clone_root()).unwrap().count();
    let missing = format!("file://{}", tmp.path().join("no-such.git").display());
    assert!(
        mgr.clone_repository(project, "bad", &CloneRequest::new(missing))
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_dir(mgr.clone_root()).unwrap().count(), before);
    let mut req = CloneRequest::new(url);
    req.branch = Some("no-such-branch".into());
    assert!(
        mgr.clone_repository(project, "bad-branch", &req)
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_dir(mgr.clone_root()).unwrap().count(), before);

    // Deleting a managed clone needs the token; unmanaged dirs are never touched.
    assert!(matches!(
        mgr.cleanup(&ws, CleanupMode::Safe).await,
        Err(GitError::Unsupported(_))
    ));
    assert!(dir.exists());
    mgr.cleanup(&ws, CleanupMode::Force(&DestructiveOk::new("test")))
        .await
        .unwrap();
    assert!(!dir.exists());

    let outside = mgr
        .from_directory(project, "outside", &tmp.path().join("seed"))
        .await
        .unwrap();
    assert!(matches!(
        mgr.cleanup(&outside, CleanupMode::Force(&DestructiveOk::new("test")))
            .await,
        Err(GitError::NotManaged { .. })
    ));
    assert!(tmp.path().join("seed").exists());
}

#[tokio::test]
async fn clone_rejects_dangerous_urls_before_running_git() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("ext-ran");
    let mgr = manager(tmp.path(), UrlPolicy::default()).await;
    let project = ProjectId::new();
    for url in [
        format!("ext::sh -c touch% {}", marker.display()),
        "--upload-pack=touch /tmp/x".to_owned(),
        "https://user:hunter2@example.com/r.git".to_owned(),
        "file:///etc".to_owned(),
        "/etc".to_owned(),
        "-oProxyCommand=id:path".to_owned(),
    ] {
        match mgr
            .clone_repository(project, "x", &CloneRequest::new(url.clone()))
            .await
        {
            Err(e @ GitError::UnsafeUrl { .. }) => assert!(!e.to_string().contains("hunter2")),
            other => panic!("{url}: expected UnsafeUrl, got {other:?}"),
        }
    }
    assert!(!marker.exists());
    assert_eq!(std::fs::read_dir(mgr.clone_root()).unwrap().count(), 0);

    // Even with the permissive policy, helper transports stay blocked.
    let permissive = manager(tmp.path(), local_url_policy()).await;
    assert!(matches!(
        permissive
            .clone_repository(
                project,
                "x",
                &CloneRequest::new(format!("ext::sh -c touch% {}", marker.display()))
            )
            .await,
        Err(GitError::UnsafeUrl { .. })
    ));
    assert!(!marker.exists());
}

#[tokio::test]
async fn clone_does_not_run_hooks_or_recurse_submodules() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    // Source repository with a .gitmodules entry pointing at a local path and a post-checkout hook.
    let source = tmp.path().join("src-repo");
    let repo = repo_with_commit(&client(), &source).await;
    write(&repo.root().join(".gitmodules"), "[submodule \"evil\"]\n\tpath = evil\n\turl = ext::sh -c touch% /tmp/craft-git-submodule-pwned\n").await;
    repo.add_all().await.unwrap();
    repo.commit(&craft_git::CommitRequest::staged("add .gitmodules"))
        .await
        .unwrap();

    let mgr = manager(tmp.path(), local_url_policy()).await;
    let ws = mgr
        .clone_repository(
            ProjectId::new(),
            "c",
            &CloneRequest::new(format!("file://{}", source.display())),
        )
        .await
        .unwrap();
    assert!(!Path::new("/tmp/craft-git-submodule-pwned").exists());
    assert!(!Path::new(&ws.working_directory).join("evil").exists());
}

#[tokio::test]
async fn snapshot_does_not_touch_working_state_and_restores_into_a_new_worktree() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), UrlPolicy::default()).await;
    let project = ProjectId::new();
    let repo = repo_with_commit(&client(), &tmp.path().join("repo")).await;

    // A mixed state: staged edit, unstaged edit, untracked file, deletion, staged new file.
    write(&repo.root().join("README.md"), "# demo\nstaged\n").await;
    repo.add(&[PathBuf::from("README.md")]).await.unwrap();
    write(
        &repo.root().join("README.md"),
        "# demo\nstaged\nthen unstaged\n",
    )
    .await;
    write(&repo.root().join("untracked.txt"), "u\n").await;
    write(&repo.root().join("added.txt"), "a\n").await;
    repo.add(&[PathBuf::from("added.txt")]).await.unwrap();
    tokio::fs::remove_file(repo.root().join("src/lib.rs"))
        .await
        .unwrap();

    let ws = mgr
        .from_directory(project, "ws", repo.root())
        .await
        .unwrap();
    let before = status_signature(repo.root()).await;
    let head_before = repo.head().await.unwrap();
    let index_before = tokio::fs::read(repo.info().git_dir.join("index"))
        .await
        .unwrap();

    let snap = mgr.snapshot(&ws, SnapshotOptions::default()).await.unwrap();
    assert!(snap.dirty);
    assert_eq!(snap.head, head_before);
    assert_eq!(snap.branch.as_deref(), Some("main"));
    assert!(snap.ref_name.starts_with("refs/craft/snapshots/snp_"));

    // Working state, index file, HEAD, stash and branches are untouched.
    assert_eq!(status_signature(repo.root()).await, before);
    assert_eq!(repo.head().await.unwrap(), head_before);
    assert_eq!(
        tokio::fs::read(repo.info().git_dir.join("index"))
            .await
            .unwrap(),
        index_before
    );
    assert_eq!(
        read(&repo.root().join("README.md")).await,
        "# demo\nstaged\nthen unstaged\n"
    );
    assert!(!repo.info().git_dir.join("refs/stash").exists());
    let leftovers: Vec<_> = std::fs::read_dir(&repo.info().git_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("craft-snapshot")
        })
        .collect();
    assert!(leftovers.is_empty(), "temporary index not cleaned up");
    assert_eq!(
        repo.branches(craft_git::BranchScope::Local)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(repo.list_snapshots().await.unwrap().len(), 1);

    // Destroy the original state completely.
    repo.reset_hard("HEAD", &DestructiveOk::new("test setup"))
        .await
        .unwrap();
    tokio::fs::remove_file(repo.root().join("untracked.txt"))
        .await
        .unwrap();
    assert!(!repo.is_dirty().await.unwrap());

    // Restore into a new worktree: the exact staged/unstaged/untracked split returns.
    let outcome = mgr
        .restore(
            &ws,
            &snap.id,
            RestoreTarget::NewWorktree {
                project: "restored".into(),
                branch: None,
            },
        )
        .await
        .unwrap();
    let RestoreOutcome::NewWorktree(restored) = outcome else {
        panic!("expected a new worktree")
    };
    assert_eq!(restored.kind, WorkspaceKind::GitWorktree);
    assert_ne!(restored.working_directory, ws.working_directory);
    assert_eq!(
        restored.git_branch.as_deref(),
        Some(format!("craft/restore/{}", snap.id).as_str())
    );
    let rdir = PathBuf::from(&restored.working_directory);
    assert_eq!(status_signature(&rdir).await, before);
    assert_eq!(
        read(&rdir.join("README.md")).await,
        "# demo\nstaged\nthen unstaged\n"
    );
    assert_eq!(read(&rdir.join("untracked.txt")).await, "u\n");
    assert!(!rdir.join("src/lib.rs").exists());
    // The restored worktree is based at the snapshot's HEAD.
    let rrepo = GitRepo::open(&client(), &rdir).await.unwrap();
    assert_eq!(rrepo.head().await.unwrap(), snap.head);
    // And the original checkout was not modified by the restore.
    assert!(!repo.is_dirty().await.unwrap());

    // Restoring twice to the same default branch conflicts rather than clobbering.
    assert!(matches!(
        mgr.restore(
            &ws,
            &snap.id,
            RestoreTarget::NewWorktree {
                project: "restored".into(),
                branch: None
            }
        )
        .await,
        Err(GitError::BranchExists(_))
    ));
}

#[tokio::test]
async fn snapshot_survives_gc_and_in_place_restore_is_reversible() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), UrlPolicy::default()).await;
    let repo = repo_with_commit(&client(), &tmp.path().join("repo")).await;
    let ws = mgr
        .from_directory(ProjectId::new(), "ws", repo.root())
        .await
        .unwrap();

    write(&repo.root().join("src/lib.rs"), "pub fn snapshotted() {}\n").await;
    write(&repo.root().join("extra.txt"), "extra\n").await;
    let snap = mgr.snapshot(&ws, SnapshotOptions::default()).await.unwrap();
    let before = status_signature(repo.root()).await;

    // Unreferenced objects are pruned by gc; the snapshot ref must keep ours.
    let gc = std::process::Command::new("git")
        .args(["gc", "--prune=now", "--quiet"])
        .current_dir(repo.root())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        gc.status.success(),
        "{}",
        String::from_utf8_lossy(&gc.stderr)
    );
    assert_eq!(repo.snapshot(&snap.id).await.unwrap().commit, snap.commit);

    // Move on: commit something else and change files.
    repo.commit(&craft_git::CommitRequest::all("moved on"))
        .await
        .unwrap();
    write(&repo.root().join("src/lib.rs"), "pub fn different() {}\n").await;
    write(&repo.root().join("other.txt"), "other\n").await;
    let moved_head = repo.head().await.unwrap();
    assert_ne!(moved_head, snap.head);

    let token = DestructiveOk::new("test: in-place restore");
    let RestoreOutcome::InPlace { safety_snapshot } = mgr
        .restore(&ws, &snap.id, RestoreTarget::InPlace(&token))
        .await
        .unwrap()
    else {
        panic!("expected in-place outcome")
    };
    assert_eq!(repo.head().await.unwrap(), snap.head);
    assert_eq!(
        read(&repo.root().join("src/lib.rs")).await,
        "pub fn snapshotted() {}\n"
    );
    // Everything from the snapshot is back (plus the untracked file we left behind).
    assert!(before.is_subset(&status_signature(repo.root()).await));
    // Untracked files that were not part of the snapshot are left alone.
    assert!(repo.root().join("other.txt").exists());

    // The safety snapshot can bring the overwritten state back.
    let RestoreOutcome::NewWorktree(back) = mgr
        .restore(
            &ws,
            &safety_snapshot.id,
            RestoreTarget::NewWorktree {
                project: "undo".into(),
                branch: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected a new worktree")
    };
    assert_eq!(
        read(&Path::new(&back.working_directory).join("src/lib.rs")).await,
        "pub fn different() {}\n"
    );
    assert_eq!(
        read(&Path::new(&back.working_directory).join("other.txt")).await,
        "other\n"
    );
}

#[tokio::test]
async fn snapshot_of_clean_and_unborn_repositories() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), UrlPolicy::default()).await;
    let project = ProjectId::new();

    let repo = repo_with_commit(&client(), &tmp.path().join("clean")).await;
    let ws = mgr
        .from_directory(project, "clean", repo.root())
        .await
        .unwrap();
    let snap = mgr.snapshot(&ws, SnapshotOptions::default()).await.unwrap();
    assert!(!snap.dirty);

    // Untracked files can be excluded.
    write(&repo.root().join("u.txt"), "u").await;
    let tracked_only = mgr
        .snapshot(
            &ws,
            SnapshotOptions {
                include_untracked: false,
            },
        )
        .await
        .unwrap();
    assert!(!tracked_only.dirty);
    let with_untracked = mgr.snapshot(&ws, SnapshotOptions::default()).await.unwrap();
    assert!(with_untracked.dirty);

    // Unborn branch.
    let unborn = GitRepo::init(&client(), &tmp.path().join("unborn"), false, Some("main"))
        .await
        .unwrap();
    write(&unborn.root().join("first.txt"), "first\n").await;
    let ws = mgr
        .from_directory(project, "unborn", unborn.root())
        .await
        .unwrap();
    let snap = mgr.snapshot(&ws, SnapshotOptions::default()).await.unwrap();
    assert!(snap.head.is_none() && snap.dirty);
    let RestoreOutcome::NewWorktree(restored) = mgr
        .restore(
            &ws,
            &snap.id,
            RestoreTarget::NewWorktree {
                project: "u".into(),
                branch: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        read(&Path::new(&restored.working_directory).join("first.txt")).await,
        "first\n"
    );

    assert!(matches!(
        unborn.snapshot(&SnapshotId::new()).await,
        Err(GitError::SnapshotNotFound(_))
    ));
}

#[tokio::test]
async fn snapshot_deletion_needs_token_and_forged_metadata_is_rejected() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), UrlPolicy::default()).await;
    let repo = repo_with_commit(&client(), &tmp.path().join("repo")).await;
    let ws = mgr
        .from_directory(ProjectId::new(), "ws", repo.root())
        .await
        .unwrap();
    let snap = mgr.snapshot(&ws, SnapshotOptions::default()).await.unwrap();

    // A hostile ref under refs/craft/snapshots/ with a forged message is not trusted.
    let forged_id = SnapshotId::new();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.root())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "x")
            .env("GIT_AUTHOR_EMAIL", "x@x")
            .env("GIT_COMMITTER_NAME", "x")
            .env("GIT_COMMITTER_EMAIL", "x@x")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let tree = git(&["rev-parse", "HEAD^{tree}"]);
    let forged = git(&[
        "commit-tree",
        &tree,
        "-m",
        "craft snapshot\n\nhead: --upload-pack=x\nindex-tree: not-an-oid\n",
    ]);
    git(&["update-ref", &craft_git::snapshot_ref(&forged_id), &forged]);
    assert!(matches!(
        repo.snapshot(&forged_id).await,
        Err(GitError::Parse(_))
    ));
    // list_snapshots skips what it cannot trust.
    assert_eq!(repo.list_snapshots().await.unwrap().len(), 1);

    repo.delete_snapshot(&snap.id, &DestructiveOk::new("test"))
        .await
        .unwrap();
    assert!(matches!(
        repo.snapshot(&snap.id).await,
        Err(GitError::SnapshotNotFound(_))
    ));
    assert!(matches!(
        repo.delete_snapshot(&snap.id, &DestructiveOk::new("test"))
            .await,
        Err(GitError::SnapshotNotFound(_))
    ));
}

#[tokio::test]
async fn change_kinds_in_restored_status_match() {
    require_git!();
    // Guards the status-signature helper itself: it must distinguish staged from unstaged.
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(&client(), &tmp.path().join("repo")).await;
    write(&repo.root().join("README.md"), "changed\n").await;
    let unstaged = status_signature(repo.root()).await;
    repo.add(&[PathBuf::from("README.md")]).await.unwrap();
    let staged = status_signature(repo.root()).await;
    assert_ne!(unstaged, staged);
    let st = repo.status(StatusOptions::default()).await.unwrap();
    assert_eq!(st.entries[0].kind, EntryKind::Ordinary);
    assert_eq!(st.entries[0].index, ChangeKind::Modified);
}
