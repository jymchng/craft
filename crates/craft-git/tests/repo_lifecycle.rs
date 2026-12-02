//! Integration tests for `GitRepo` against real git (tempdir repositories only).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::{Path, PathBuf};

use common::{client, repo_with_commit, write};
use craft_git::{
    BranchScope, ChangeBase, ChangeKind, CommitRequest, CommitScope, DestructiveOk, DiffRequest,
    DiffTarget, EntryKind, GitError, GitIdentity, GitRepo, LogRequest, RepoKind, StatusOptions,
};

#[tokio::test]
async fn init_commit_status_roundtrip() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let c = client();
    let repo = GitRepo::init(&c, &tmp.path().join("r"), false, Some("main"))
        .await
        .unwrap();
    assert_eq!(repo.info().kind, RepoKind::Normal);

    // Unborn branch.
    assert_eq!(repo.head().await.unwrap(), None);
    assert_eq!(
        repo.current_branch().await.unwrap().as_deref(),
        Some("main")
    );
    assert!(repo.log(&LogRequest::default()).await.unwrap().is_empty());
    assert!(!repo.is_dirty().await.unwrap());

    write(&repo.root().join("a.txt"), "one\n").await;
    let st = repo.status(StatusOptions::default()).await.unwrap();
    assert_eq!(st.untracked().count(), 1);
    assert!(st.branch.oid.is_none());
    assert_eq!(st.branch.head.as_deref(), Some("main"));

    let commit = repo
        .commit(&CommitRequest::all("first\n\nbody line"))
        .await
        .unwrap();
    assert_eq!(commit.subject, "first");
    assert_eq!(commit.body, "body line");
    assert_eq!(commit.author.name, "Test User");
    assert!(commit.parents.is_empty());
    assert_eq!(
        repo.head().await.unwrap().as_deref(),
        Some(commit.id.as_str())
    );
    assert!(!repo.is_dirty().await.unwrap());
    assert_eq!(repo.log(&LogRequest::default()).await.unwrap().len(), 1);
}

#[tokio::test]
async fn nothing_to_commit_and_invalid_messages_are_refused() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(&client(), &tmp.path().join("r")).await;
    assert!(matches!(
        repo.commit(&CommitRequest::staged("x")).await,
        Err(GitError::NothingToCommit)
    ));
    assert!(matches!(
        repo.commit(&CommitRequest::all("x")).await,
        Err(GitError::NothingToCommit)
    ));
    write(&repo.root().join("new.txt"), "x").await;
    assert!(matches!(
        repo.commit(&CommitRequest::all("   \n")).await,
        Err(GitError::InvalidCommit(_))
    ));
    assert!(matches!(
        repo.commit(&CommitRequest::all("a\0b")).await,
        Err(GitError::InvalidCommit(_))
    ));
    // The refused commits did not consume the change.
    assert!(repo.is_dirty().await.unwrap());
}

#[tokio::test]
async fn staged_unstaged_and_diff_views() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(&client(), &tmp.path().join("r")).await;
    write(&repo.root().join("README.md"), "# demo\nstaged line\n").await;
    repo.add(&[PathBuf::from("README.md")]).await.unwrap();
    write(
        &repo.root().join("src/lib.rs"),
        "pub fn a() {}\npub fn b() {}\n",
    )
    .await;
    write(&repo.root().join("untracked.txt"), "u\n").await;

    let st = repo.status(StatusOptions::default()).await.unwrap();
    assert_eq!(
        st.staged().map(|e| e.path.clone()).collect::<Vec<_>>(),
        vec![PathBuf::from("README.md")]
    );
    assert_eq!(
        st.unstaged().map(|e| e.path.clone()).collect::<Vec<_>>(),
        vec![PathBuf::from("src/lib.rs")]
    );
    assert_eq!(st.untracked().count(), 1);

    let staged = repo
        .diff(&DiffRequest::new(DiffTarget::Staged))
        .await
        .unwrap();
    assert_eq!(staged.stats.len(), 1);
    assert_eq!(staged.stats[0].additions, Some(1));
    assert!(staged.text.contains("+staged line"));
    assert!(!staged.truncated);

    let unstaged = repo
        .diff(&DiffRequest::new(DiffTarget::Unstaged))
        .await
        .unwrap();
    assert_eq!(unstaged.stats.len(), 1);
    assert!(unstaged.text.contains("+pub fn b() {}"));
    assert!(!unstaged.text.contains("staged line"));

    let against_head = repo
        .diff(&DiffRequest::new(DiffTarget::AgainstRev("HEAD".into())))
        .await
        .unwrap();
    assert_eq!(against_head.stats.len(), 2);
    assert_eq!(against_head.total_additions(), 2);

    // Per-file diff.
    let one = repo
        .diff(&DiffRequest::new(DiffTarget::AgainstRev("HEAD".into())).path("src/lib.rs"))
        .await
        .unwrap();
    assert_eq!(one.stats.len(), 1);
    assert_eq!(one.stats[0].path, PathBuf::from("src/lib.rs"));
    // Absolute path inside the repo is accepted; outside is not.
    let abs = repo.root().join("src/lib.rs");
    assert_eq!(
        repo.diff(&DiffRequest::new(DiffTarget::Unstaged).path(abs))
            .await
            .unwrap()
            .stats
            .len(),
        1
    );
    assert!(matches!(
        repo.diff(&DiffRequest::new(DiffTarget::Unstaged).path("../outside"))
            .await,
        Err(GitError::PathEscape { .. })
    ));
}

#[tokio::test]
async fn diff_text_is_capped() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(&client(), &tmp.path().join("r")).await;
    let big: String = (0..5000).map(|i| format!("line number {i}\n")).collect();
    write(&repo.root().join("big.txt"), &big).await;
    repo.add(&[PathBuf::from("big.txt")]).await.unwrap();
    let mut req = DiffRequest::new(DiffTarget::Staged);
    req.max_bytes = 2048;
    let d = repo.diff(&req).await.unwrap();
    assert!(d.truncated);
    assert!(d.text.len() <= 2048);
    // Stats are still complete.
    assert_eq!(d.stats[0].additions, Some(5000));
}

#[tokio::test]
async fn changed_files_vs_head_and_base_commit() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(&client(), &tmp.path().join("r")).await;
    let base = repo.head().await.unwrap().unwrap();

    write(&repo.root().join("src/lib.rs"), "pub fn changed() {}\n").await;
    write(&repo.root().join("fresh.txt"), "x\n").await;
    tokio::fs::remove_file(repo.root().join("README.md"))
        .await
        .unwrap();

    let files = repo.changed_files(&ChangeBase::Head).await.unwrap();
    let find = |name: &str| files.iter().find(|f| f.path == Path::new(name)).cloned();
    assert_eq!(find("src/lib.rs").unwrap().change, ChangeKind::Modified);
    assert_eq!(find("README.md").unwrap().change, ChangeKind::Deleted);
    let fresh = find("fresh.txt").unwrap();
    assert!(fresh.untracked);

    // After committing, a base commit still reports the session's changes.
    repo.commit(&CommitRequest::all("session work"))
        .await
        .unwrap();
    assert!(
        repo.changed_files(&ChangeBase::Head)
            .await
            .unwrap()
            .is_empty()
    );
    let since_base = repo.changed_files(&ChangeBase::Commit(base)).await.unwrap();
    assert_eq!(since_base.len(), 3);
    assert!(since_base.iter().all(|f| !f.untracked));

    // Unborn repository: everything is untracked/added relative to the empty tree.
    let fresh_repo = GitRepo::init(&client(), &tmp.path().join("fresh"), false, Some("main"))
        .await
        .unwrap();
    write(&fresh_repo.root().join("a"), "a").await;
    let files = fresh_repo.changed_files(&ChangeBase::Head).await.unwrap();
    assert_eq!(files.len(), 1);
    assert!(files[0].untracked);
}

#[tokio::test]
async fn list_files_applies_ignore_rules_and_limits() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(&client(), &tmp.path().join("r")).await;
    write(&repo.root().join(".gitignore"), "*.log\ntarget/\n").await;
    write(&repo.root().join("debug.log"), "noise\n").await;
    write(&repo.root().join("target/out.bin"), "build\n").await;
    write(&repo.root().join("notes with space.txt"), "x\n").await;
    write(&repo.root().join("src/new.rs"), "fn n() {}\n").await;
    write(&repo.root().join(".git/info/exclude"), "secret-local.txt\n").await;
    write(&repo.root().join("secret-local.txt"), "x\n").await;

    let all = repo.list_files(&[], 1 << 20).await.unwrap();
    assert!(!all.truncated);
    let mut names: Vec<&str> = all.paths.iter().map(|p| p.to_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            ".gitignore",
            "README.md",
            "notes with space.txt",
            "src/lib.rs",
            "src/new.rs"
        ]
    );

    // Literal pathspecs restrict the listing.
    let src = repo
        .list_files(&[PathBuf::from("src")], 1 << 20)
        .await
        .unwrap();
    let mut src = src.paths;
    src.sort();
    assert_eq!(
        src,
        [PathBuf::from("src/lib.rs"), PathBuf::from("src/new.rs")]
    );
    assert!(
        repo.list_files(&[PathBuf::from("../outside")], 1 << 20)
            .await
            .is_err()
    );

    // A small output budget cuts at a complete path.
    let cut = repo.list_files(&[], 16).await.unwrap();
    assert!(cut.truncated);
    assert_eq!(cut.paths.len(), 1);
    assert!(all.paths.contains(&cut.paths[0]));
}

#[tokio::test]
async fn odd_file_names_survive_status_add_commit_and_diff() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(&client(), &tmp.path().join("r")).await;
    let names = [
        "with space.txt",
        "new\nline.txt",
        "-leading-dash.txt",
        "ünï-日本語.txt",
        "quote\"s'.txt",
        "*.glob",
        ":(top)magic",
        "[brackets].txt",
    ];
    for n in names {
        write(&repo.root().join(n), "content\n").await;
    }
    let st = repo.status(StatusOptions::default()).await.unwrap();
    for n in names {
        assert!(
            st.untracked().any(|e| e.path == Path::new(n)),
            "status lost {n:?}"
        );
    }
    // Pathspecs are literal: adding "*.glob" must not stage anything else.
    repo.add(&[PathBuf::from("*.glob")]).await.unwrap();
    let st = repo.status(StatusOptions::default()).await.unwrap();
    assert_eq!(st.staged().count(), 1);
    // Commit exactly one path.
    let c = repo
        .commit(&CommitRequest {
            scope: CommitScope::Paths(vec![PathBuf::from("-leading-dash.txt")]),
            ..CommitRequest::staged("dash only")
        })
        .await
        .unwrap();
    assert_eq!(c.subject, "dash only");
    let detail = repo.show(&c.id, 64 * 1024).await.unwrap();
    assert_eq!(detail.stats.len(), 1);
    assert_eq!(detail.stats[0].path, PathBuf::from("-leading-dash.txt"));
    // The previously staged "*.glob" stayed staged (only-semantics).
    let st = repo.status(StatusOptions::default()).await.unwrap();
    assert!(st.staged().any(|e| e.path == Path::new("*.glob")));
    repo.commit(&CommitRequest::all("rest")).await.unwrap();
    assert!(!repo.is_dirty().await.unwrap());
}

#[tokio::test]
async fn rename_is_reported_with_original_path() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(&client(), &tmp.path().join("r")).await;
    tokio::fs::rename(
        repo.root().join("README.md"),
        repo.root().join("READ ME.md"),
    )
    .await
    .unwrap();
    repo.add_all().await.unwrap();
    let st = repo.status(StatusOptions::default()).await.unwrap();
    let e = st
        .entries
        .iter()
        .find(|e| e.kind == EntryKind::Renamed)
        .expect("rename entry");
    assert_eq!(e.path, PathBuf::from("READ ME.md"));
    assert_eq!(e.orig_path, Some(PathBuf::from("README.md")));
}

#[tokio::test]
async fn log_show_and_author_override() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(&client(), &tmp.path().join("r")).await;
    write(&repo.root().join("x.txt"), "x\n").await;
    let author = GitIdentity::new("Other Person", "other@example.com").unwrap();
    let c = repo
        .commit(&CommitRequest {
            author: Some(author),
            ..CommitRequest::all("by other")
        })
        .await
        .unwrap();
    assert_eq!(c.author.name, "Other Person");
    assert_eq!(c.committer.name, "Test User");
    assert_eq!(c.parents.len(), 1);

    let log = repo.log(&LogRequest::default()).await.unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].id, c.id);
    let limited = repo
        .log(&LogRequest {
            max_count: 1,
            ..LogRequest::default()
        })
        .await
        .unwrap();
    assert_eq!(limited.len(), 1);
    let skipped = repo
        .log(&LogRequest {
            skip: 1,
            ..LogRequest::default()
        })
        .await
        .unwrap();
    assert_eq!(skipped[0].subject, "initial commit");

    let detail = repo.show("HEAD", 64 * 1024).await.unwrap();
    assert_eq!(detail.stats.len(), 1);
    assert!(detail.patch.contains("+x"));
    let root_detail = repo.show(&log[1].id, 64 * 1024).await.unwrap();
    assert_eq!(root_detail.stats.len(), 2);
}

#[tokio::test]
async fn branches_and_branch_creation() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(&client(), &tmp.path().join("r")).await;
    let head = repo.head().await.unwrap().unwrap();

    let b = repo.create_branch("feature/x", None).await.unwrap();
    assert_eq!(b.oid, head);
    assert!(repo.branch_exists("feature/x").await.unwrap());
    assert!(matches!(
        repo.create_branch("feature/x", None).await,
        Err(GitError::BranchExists(_))
    ));
    repo.create_branch("from-head-1", Some("HEAD"))
        .await
        .unwrap();

    let all = repo.branches(BranchScope::Local).await.unwrap();
    let names: Vec<&str> = all.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, vec!["feature/x", "from-head-1", "main"]);
    assert!(all.iter().find(|b| b.name == "main").unwrap().is_current);
    assert!(repo.branches(BranchScope::Remote).await.unwrap().is_empty());

    // Creating a branch did not switch to it.
    assert_eq!(
        repo.current_branch().await.unwrap().as_deref(),
        Some("main")
    );
}

#[tokio::test]
async fn hostile_ref_arguments_are_rejected_before_git_runs() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(&client(), &tmp.path().join("r")).await;
    let marker = tmp.path().join("pwned");
    for bad in [
        "--upload-pack=touch pwned",
        "-b",
        "--output=/tmp/x",
        "a..b",
        "a b",
        "x;touch pwned",
        "$(touch pwned)",
        "refs/heads/..",
        "",
    ] {
        let r = repo.create_branch(bad, None).await;
        // `x;touch pwned` and `$(...)` are legal ref characters; they must be
        // inert (created as literal names) rather than executed.
        if let Ok(b) = r {
            assert_eq!(b.name, bad);
        }
    }
    assert!(!marker.exists());
    for bad in ["--output=/tmp/x", "-1", "", "a b"] {
        assert!(
            matches!(repo.rev_parse(bad).await, Err(GitError::InvalidRef { .. })),
            "{bad}"
        );
        assert!(
            repo.diff(&DiffRequest::new(DiffTarget::AgainstRev(bad.into())))
                .await
                .is_err()
        );
        assert!(
            repo.log(&LogRequest {
                rev: bad.into(),
                ..LogRequest::default()
            })
            .await
            .is_err()
        );
    }
    assert!(matches!(
        repo.rev_parse("does-not-exist").await,
        Err(GitError::RevisionNotFound(_))
    ));
}

#[tokio::test]
async fn destructive_operations_need_a_token() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(&client(), &tmp.path().join("r")).await;
    repo.create_branch("old", None).await.unwrap();
    let token = DestructiveOk::new("test approval");
    repo.delete_branch("old", &token).await.unwrap();
    assert!(!repo.branch_exists("old").await.unwrap());

    write(&repo.root().join("README.md"), "changed\n").await;
    repo.reset_hard("HEAD", &token).await.unwrap();
    assert_eq!(
        common::read(&repo.root().join("README.md")).await,
        "# demo\n"
    );
}

#[tokio::test]
async fn discovery_handles_not_a_repo_bare_and_subdirectories() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let c = client();
    let plain = tmp.path().join("plain");
    tokio::fs::create_dir_all(&plain).await.unwrap();
    assert!(matches!(
        GitRepo::discover(&c, &plain).await,
        Err(GitError::NotARepo { .. })
    ));
    assert!(
        GitRepo::discover(&c, &tmp.path().join("missing"))
            .await
            .is_err()
    );

    let repo = repo_with_commit(&c, &tmp.path().join("r")).await;
    let sub = repo.root().join("src");
    let found = GitRepo::discover(&c, &sub).await.unwrap();
    assert_eq!(found.root(), repo.root());
    // `open` insists on the root itself.
    assert!(matches!(
        GitRepo::open(&c, &sub).await,
        Err(GitError::NotARepo { .. })
    ));

    let bare = GitRepo::init(&c, &tmp.path().join("b.git"), true, Some("main"))
        .await
        .unwrap();
    assert!(bare.info().is_bare());
    assert!(matches!(
        bare.status(StatusOptions::default()).await,
        Err(GitError::Unsupported(_))
    ));
    assert!(bare.branches(BranchScope::Local).await.unwrap().is_empty());
}

#[tokio::test]
async fn invalid_initial_branch_is_rejected() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    assert!(matches!(
        GitRepo::init(&client(), &tmp.path().join("r"), false, Some("--bad")).await,
        Err(GitError::InvalidRef { .. })
    ));
}

#[test]
fn command_failed_errors_do_not_leak_credentials() {
    let err = GitError::command_failed(
        "clone",
        Some(128),
        b"fatal: unable to access 'https://user:hunter2@example.com/x.git/': Could not resolve host",
    );
    let msg = err.to_string();
    assert!(!msg.contains("hunter2"), "{msg}");
    assert!(msg.contains("example.com"));
}
