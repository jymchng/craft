//! Worktree lifecycle and workspace isolation (PRD AC-020).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::{Path, PathBuf};

use common::{client, read, repo_with_commit, write};
use craft_git::{
    BranchSpec, DestructiveOk, DiffRequest, DiffTarget, GitError, GitRepo, RemoveMode,
    StatusOptions, WorktreeManager, WorktreeRequest,
};

fn new_branch(name: &str) -> BranchSpec {
    BranchSpec::New {
        name: name.to_owned(),
        start_point: None,
    }
}

fn req(project: &str, branch: BranchSpec) -> WorktreeRequest {
    WorktreeRequest {
        project: project.to_owned(),
        id: None,
        branch,
    }
}

async fn setup(tmp: &Path) -> (GitRepo, WorktreeManager) {
    let c = client();
    let repo = repo_with_commit(&c, &tmp.join("main-repo")).await;
    let mgr = WorktreeManager::new(c, tmp.join("worktrees"))
        .await
        .unwrap();
    (repo, mgr)
}

#[tokio::test]
async fn create_list_inspect_remove_lifecycle() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let (repo, mgr) = setup(tmp.path()).await;

    let wt = mgr
        .create(&repo, &req("proj", new_branch("craft/s1")))
        .await
        .unwrap();
    assert!(wt.path.starts_with(mgr.root().join("proj")));
    assert_eq!(wt.path.parent().unwrap(), mgr.root().join("proj"));
    assert_eq!(wt.branch, "craft/s1");
    assert!(wt.head.is_some());
    assert!(wt.path.join("README.md").exists());

    let list = mgr.list(&repo).await.unwrap();
    assert_eq!(list.len(), 2);
    assert!(list[0].is_main);
    let listed = list
        .iter()
        .find(|w| w.branch.as_deref() == Some("craft/s1"))
        .unwrap();
    assert_eq!(std::fs::canonicalize(&listed.path).unwrap(), wt.path);

    let detail = mgr.inspect(&repo, &wt.path).await.unwrap();
    assert_eq!(detail.dirty_entries, 0);

    // The handle on the worktree knows it is linked.
    let wt_repo = GitRepo::open(repo.client(), &wt.path).await.unwrap();
    assert_eq!(wt_repo.info().kind, craft_git::RepoKind::LinkedWorktree);
    assert_eq!(
        wt_repo.current_branch().await.unwrap().as_deref(),
        Some("craft/s1")
    );

    mgr.remove(&repo, &wt.path, RemoveMode::Safe).await.unwrap();
    assert!(!wt.path.exists());
    assert_eq!(mgr.list(&repo).await.unwrap().len(), 1);
    // The branch is kept.
    assert!(repo.branch_exists("craft/s1").await.unwrap());
}

#[tokio::test]
async fn existing_branch_worktree_and_checked_out_conflict() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let (repo, mgr) = setup(tmp.path()).await;
    repo.create_branch("topic", None).await.unwrap();

    let wt = mgr
        .create(&repo, &req("p", BranchSpec::Existing("topic".into())))
        .await
        .unwrap();
    assert_eq!(wt.branch, "topic");
    assert!(matches!(
        mgr.create(&repo, &req("p", BranchSpec::Existing("topic".into())))
            .await,
        Err(GitError::BranchCheckedOut(_))
    ));
    // The main worktree's branch cannot be reused either.
    assert!(matches!(
        mgr.create(&repo, &req("p", BranchSpec::Existing("main".into())))
            .await,
        Err(GitError::BranchCheckedOut(_))
    ));
    assert!(matches!(
        mgr.create(&repo, &req("p", BranchSpec::Existing("nope".into())))
            .await,
        Err(GitError::RevisionNotFound(_))
    ));
}

#[tokio::test]
async fn new_branch_conflicts_and_start_point() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let (repo, mgr) = setup(tmp.path()).await;
    let first = repo.head().await.unwrap().unwrap();
    write(&repo.root().join("later.txt"), "x").await;
    repo.commit(&craft_git::CommitRequest::all("later"))
        .await
        .unwrap();

    let wt = mgr
        .create(
            &repo,
            &req(
                "p",
                BranchSpec::New {
                    name: "from-first".into(),
                    start_point: Some(first.clone()),
                },
            ),
        )
        .await
        .unwrap();
    assert_eq!(wt.head.as_deref(), Some(first.as_str()));
    assert!(!wt.path.join("later.txt").exists());
    assert!(matches!(
        mgr.create(&repo, &req("p", new_branch("from-first"))).await,
        Err(GitError::BranchExists(_))
    ));
    assert!(matches!(
        mgr.create(
            &repo,
            &req(
                "p",
                BranchSpec::New {
                    name: "x".into(),
                    start_point: Some("--bad".into())
                }
            )
        )
        .await,
        Err(GitError::InvalidRef { .. })
    ));
}

#[tokio::test]
async fn dirty_worktree_removal_is_refused_unless_forced() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let (repo, mgr) = setup(tmp.path()).await;
    let wt = mgr
        .create(&repo, &req("p", new_branch("dirty-test")))
        .await
        .unwrap();

    // Untracked file counts as dirty.
    write(&wt.path.join("scratch.txt"), "work in progress\n").await;
    match mgr.remove(&repo, &wt.path, RemoveMode::Safe).await {
        Err(GitError::DirtyWorktree { entries, .. }) => assert_eq!(entries, 1),
        other => panic!("expected DirtyWorktree, got {other:?}"),
    }
    assert!(wt.path.join("scratch.txt").exists());
    assert_eq!(mgr.inspect(&repo, &wt.path).await.unwrap().dirty_entries, 1);

    // Modified tracked file counts too.
    tokio::fs::remove_file(wt.path.join("scratch.txt"))
        .await
        .unwrap();
    write(&wt.path.join("README.md"), "edited\n").await;
    assert!(matches!(
        mgr.remove(&repo, &wt.path, RemoveMode::Safe).await,
        Err(GitError::DirtyWorktree { .. })
    ));

    let token = DestructiveOk::new("test: discard");
    mgr.remove(&repo, &wt.path, RemoveMode::Force(&token))
        .await
        .unwrap();
    assert!(!wt.path.exists());
}

#[tokio::test]
async fn remove_refuses_main_worktree_unknown_and_outside_paths() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let (repo, mgr) = setup(tmp.path()).await;
    // The main checkout is outside the managed root.
    assert!(matches!(
        mgr.remove(&repo, repo.root(), RemoveMode::Safe).await,
        Err(GitError::PathEscape { .. })
    ));
    // The root itself.
    assert!(matches!(
        mgr.remove(&repo, mgr.root(), RemoveMode::Safe).await,
        Err(GitError::PathEscape { .. })
    ));
    // A directory inside the root that is not a registered worktree.
    let stray = mgr.root().join("stray");
    tokio::fs::create_dir_all(&stray).await.unwrap();
    assert!(matches!(
        mgr.remove(&repo, &stray, RemoveMode::Safe).await,
        Err(GitError::UnknownWorktree { .. })
    ));
    assert!(stray.exists());
}

#[tokio::test]
async fn path_validation_rejects_traversal_and_symlinks() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let (repo, mgr) = setup(tmp.path()).await;
    for bad in [
        "..",
        "../escape",
        "a/b",
        ".hidden",
        "-flag",
        "with space",
        "",
    ] {
        assert!(
            matches!(
                mgr.create(&repo, &req(bad, new_branch("b1"))).await,
                Err(GitError::PathEscape { .. })
            ),
            "project {bad:?}"
        );
        let r = WorktreeRequest {
            project: "ok".into(),
            id: Some(bad.into()),
            branch: new_branch("b2"),
        };
        assert!(
            matches!(
                mgr.create(&repo, &r).await,
                Err(GitError::PathEscape { .. })
            ),
            "id {bad:?}"
        );
    }
    assert!(!tmp.path().join("escape").exists());

    #[cfg(unix)]
    {
        // A project directory that is a symlink out of the root is refused.
        let outside = tmp.path().join("outside");
        tokio::fs::create_dir_all(&outside).await.unwrap();
        std::os::unix::fs::symlink(&outside, mgr.root().join("linked")).unwrap();
        assert!(matches!(
            mgr.create(&repo, &req("linked", new_branch("b3"))).await,
            Err(GitError::PathEscape { .. })
        ));
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn hostile_branch_names_cannot_inject_flags() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let (repo, mgr) = setup(tmp.path()).await;
    for bad in [
        "--upload-pack=touch /tmp/craft-git-pwned",
        "-b",
        "--detach",
        "a..b",
        "x y",
    ] {
        assert!(matches!(
            mgr.create(&repo, &req("p", new_branch(bad))).await,
            Err(GitError::InvalidRef { .. })
        ));
        assert!(matches!(
            mgr.create(&repo, &req("p", BranchSpec::Existing(bad.into())))
                .await,
            Err(GitError::InvalidRef { .. })
        ));
    }
    assert!(!Path::new("/tmp/craft-git-pwned").exists());
}

#[tokio::test]
async fn explicit_id_must_be_unique() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let (repo, mgr) = setup(tmp.path()).await;
    let r = WorktreeRequest {
        project: "p".into(),
        id: Some("fixed".into()),
        branch: new_branch("one"),
    };
    let wt = mgr.create(&repo, &r).await.unwrap();
    assert_eq!(wt.id, "fixed");
    let again = WorktreeRequest {
        branch: new_branch("two"),
        ..r
    };
    assert!(matches!(
        mgr.create(&repo, &again).await,
        Err(GitError::WorktreeExists { .. })
    ));
    // The failed attempt must not have left a branch behind.
    assert!(!repo.branch_exists("two").await.unwrap());
}

#[tokio::test]
async fn prune_removes_stale_registrations() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let (repo, mgr) = setup(tmp.path()).await;
    let wt = mgr
        .create(&repo, &req("p", new_branch("gone")))
        .await
        .unwrap();
    tokio::fs::remove_dir_all(&wt.path).await.unwrap();
    assert_eq!(mgr.list(&repo).await.unwrap().len(), 2);
    mgr.prune(&repo).await.unwrap();
    assert_eq!(mgr.list(&repo).await.unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_creation_of_distinct_worktrees_all_succeed() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let (repo, mgr) = setup(tmp.path()).await;
    let mut tasks = Vec::new();
    for i in 0..8 {
        let (repo, mgr) = (repo.clone(), mgr.clone());
        tasks.push(tokio::spawn(async move {
            mgr.create(&repo, &req("p", new_branch(&format!("session/{i}"))))
                .await
        }));
    }
    let mut paths = Vec::new();
    for t in tasks {
        paths.push(t.await.unwrap().unwrap().path);
    }
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), 8);
    assert_eq!(mgr.list(&repo).await.unwrap().len(), 9);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_creation_of_same_name_has_exactly_one_winner() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let (repo, mgr) = setup(tmp.path()).await;

    // Same branch name, distinct ids.
    let mut tasks = Vec::new();
    for _ in 0..6 {
        let (repo, mgr) = (repo.clone(), mgr.clone());
        tasks.push(tokio::spawn(async move {
            mgr.create(&repo, &req("p", new_branch("contended"))).await
        }));
    }
    let results: Vec<_> = futures_join(tasks).await;
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert!(
        results
            .iter()
            .filter(|r| r.is_err())
            .all(|r| matches!(r, Err(GitError::BranchExists(_))))
    );

    // Same explicit id, distinct branches.
    let mut tasks = Vec::new();
    for i in 0..6 {
        let (repo, mgr) = (repo.clone(), mgr.clone());
        tasks.push(tokio::spawn(async move {
            let r = WorktreeRequest {
                project: "q".into(),
                id: Some("same-id".into()),
                branch: new_branch(&format!("b{i}")),
            };
            mgr.create(&repo, &r).await
        }));
    }
    let results: Vec<_> = futures_join(tasks).await;
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert!(
        results
            .iter()
            .filter(|r| r.is_err())
            .all(|r| matches!(r, Err(GitError::WorktreeExists { .. })))
    );
}

async fn futures_join<T>(tasks: Vec<tokio::task::JoinHandle<T>>) -> Vec<T> {
    let mut out = Vec::new();
    for t in tasks {
        out.push(t.await.unwrap());
    }
    out
}

/// PRD AC-020: two sessions with separate worktrees keep their uncommitted
/// changes isolated, concurrently, and removing one leaves the other intact.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ac020_worktree_isolation() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let (repo, mgr) = setup(tmp.path()).await;
    let a = mgr
        .create(&repo, &req("p", new_branch("session/a")))
        .await
        .unwrap();
    let b = mgr
        .create(&repo, &req("p", new_branch("session/b")))
        .await
        .unwrap();
    assert_ne!(a.path, b.path);

    // Both "sessions" modify files concurrently, without committing.
    let work = |path: PathBuf, tag: &'static str| async move {
        for i in 0..5 {
            write(
                &path.join(format!("{tag}-new-{i}.txt")),
                &format!("{tag} {i}\n"),
            )
            .await;
            write(
                &path.join("README.md"),
                &format!("# demo edited by {tag} {i}\n"),
            )
            .await;
            tokio::task::yield_now().await;
        }
        tokio::fs::remove_file(path.join("src/lib.rs"))
            .await
            .unwrap();
        let r = GitRepo::open(&common::client(), &path).await.unwrap();
        (
            r.status(StatusOptions::default()).await.unwrap(),
            r.diff(&DiffRequest::new(DiffTarget::AgainstRev("HEAD".into())))
                .await
                .unwrap(),
        )
    };
    let (ta, tb) = tokio::join!(
        tokio::spawn(work(a.path.clone(), "alpha")),
        tokio::spawn(work(b.path.clone(), "beta"))
    );
    let ((sa, da), (sb, db)) = (ta.unwrap(), tb.unwrap());

    for (st, diff, mine, other) in [(&sa, &da, "alpha", "beta"), (&sb, &db, "beta", "alpha")] {
        assert_eq!(st.untracked().count(), 5);
        assert!(
            st.untracked()
                .all(|e| e.path.to_string_lossy().starts_with(mine))
        );
        assert!(
            !diff.text.contains(&format!("edited by {other}")),
            "{other} leaked into {mine}"
        );
        assert!(diff.text.contains(&format!("edited by {mine} 4")));
        assert!(diff.stats.iter().any(|s| s.path == Path::new("src/lib.rs")));
    }

    // The main checkout sees none of it.
    assert!(!repo.is_dirty().await.unwrap());
    assert_eq!(read(&repo.root().join("README.md")).await, "# demo\n");
    assert!(repo.root().join("src/lib.rs").exists());

    // Removing one leaves the other intact.
    let token = DestructiveOk::new("test: discard session a");
    mgr.remove(&repo, &a.path, RemoveMode::Force(&token))
        .await
        .unwrap();
    assert!(!a.path.exists());
    assert!(b.path.join("beta-new-4.txt").exists());
    assert_eq!(
        read(&b.path.join("README.md")).await,
        "# demo edited by beta 4\n"
    );
    let rb = GitRepo::open(repo.client(), &b.path).await.unwrap();
    assert_eq!(
        rb.status(StatusOptions::default())
            .await
            .unwrap()
            .untracked()
            .count(),
        5
    );
    assert_eq!(
        rb.current_branch().await.unwrap().as_deref(),
        Some("session/b")
    );
}
