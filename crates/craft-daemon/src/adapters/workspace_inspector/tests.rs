//! Tests of [`ExecutorWorkspaceInspector`] against real directories, a real
//! [`WorkspaceExecutor`] and the system `git`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use chrono::Utc;
use craft_application::ports::PortError;
use craft_application::services::workspace_view::{
    ChangeKind, DiffQuery, EntryKind, FileDiff, FileStatus, ScanRequest, ScanSource,
    WorkspaceInspector,
};
use craft_config::ExecutionConfig;
use craft_domain::entities::{Workspace, WorkspaceKind};
use craft_domain::ids::{ExecutorId, ProjectId};
use craft_observability::Redactor;

use super::*;

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    inspector: ExecutorWorkspaceInspector,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let root = dir.path().join("ws");
        std::fs::create_dir(&managed).unwrap();
        std::fs::create_dir(&root).unwrap();
        let redactor = Arc::new(Redactor::new().unwrap());
        let executor = Arc::new(
            WorkspaceExecutor::new(
                ExecutorId::new(),
                ExecutionConfig::default(),
                Arc::clone(&redactor),
                &managed,
            )
            .unwrap(),
        );
        executor.add_root(&root).unwrap();
        Self {
            _dir: dir,
            root,
            inspector: ExecutorWorkspaceInspector::new(executor, redactor),
        }
    }

    fn workspace(&self) -> Workspace {
        self.workspace_at(&self.root)
    }

    fn workspace_at(&self, dir: &Path) -> Workspace {
        Workspace::new(
            ProjectId::new(),
            "ws",
            WorkspaceKind::LocalDirectory,
            dir.to_str().unwrap(),
            Utc::now(),
        )
        .unwrap()
    }

    fn write(&self, relative: &str, content: impl AsRef<[u8]>) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(&self.root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn init_repo(&self) {
        self.git(&["init", "--quiet", "--initial-branch=main"]);
        self.git(&["config", "user.name", "Test User"]);
        self.git(&["config", "user.email", "test@example.invalid"]);
        self.git(&["config", "commit.gpgSign", "false"]);
    }

    fn commit_all(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "--quiet", "-m", message]);
    }

    async fn scan(&self, prefix: Option<&str>, max_entries: usize) -> FileScan {
        self.inspector
            .list_files(
                &self.workspace(),
                &ScanRequest {
                    prefix: prefix.map(str::to_owned),
                    max_entries,
                },
            )
            .await
            .unwrap()
    }
}

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

macro_rules! require_git {
    () => {
        if !git_available() {
            eprintln!("SKIPPED: `git` executable not found");
            return;
        }
    };
}

fn paths(scan: &FileScan) -> Vec<&str> {
    scan.entries.iter().map(|e| e.path.as_str()).collect()
}

fn query() -> DiffQuery {
    DiffQuery {
        paths: Vec::new(),
        include_untracked: true,
        max_bytes_per_file: 64 * 1024,
        max_total_bytes: 2 * 1024 * 1024,
    }
}

fn file<'a>(files: &'a [FileDiff], path: &str) -> &'a FileDiff {
    files
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("{path} missing from {files:?}"))
}

fn status_of<'a>(files: &'a [FileStatus], path: &str) -> &'a FileStatus {
    files
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("{path} missing from {files:?}"))
}

#[tokio::test]
async fn git_listing_applies_ignore_rules_and_hides_sensitive_paths() {
    require_git!();
    let fx = Fixture::new();
    fx.init_repo();
    fx.write(".gitignore", "*.log\ntarget/\n");
    fx.write("src/main.rs", "fn main() {}\n");
    fx.write(".env", "TOKEN=placeholder\n");
    fx.write(".env.example", "TOKEN=\n");
    fx.commit_all("initial");
    fx.write("debug.log", "noise\n");
    fx.write("target/debug/app", "binary\n");
    fx.write("notes.txt", "untracked\n");
    fx.write("config/.env.local", "untracked secret file\n");

    let scan = fx.scan(None, 1_000).await;
    assert_eq!(scan.source, ScanSource::Git);
    assert!(!scan.truncated);
    let mut listed = paths(&scan);
    listed.sort_unstable();
    assert_eq!(
        listed,
        [".env.example", ".gitignore", "notes.txt", "src/main.rs"]
    );
    assert!(scan.entries.iter().all(|e| e.kind == EntryKind::File));

    // The prefix hint narrows the git listing to its directory.
    let src = fx.scan(Some("src/ma"), 1_000).await;
    assert_eq!(paths(&src), ["src/main.rs"]);

    // The entry limit is honoured.
    let cut = fx.scan(None, 2).await;
    assert!(cut.truncated);
    assert_eq!(cut.entries.len(), 2);
}

#[tokio::test]
async fn a_subdirectory_workspace_sees_only_its_own_files() {
    require_git!();
    let fx = Fixture::new();
    fx.init_repo();
    fx.write("top.txt", "top\n");
    fx.write("app/lib.rs", "old\n");
    fx.commit_all("initial");
    fx.write("app/lib.rs", "new\n");
    fx.write("top.txt", "changed\n");

    let workspace = fx.workspace_at(&fx.root.join("app"));
    let scan = fx
        .inspector
        .list_files(
            &workspace,
            &ScanRequest {
                prefix: None,
                max_entries: 100,
            },
        )
        .await
        .unwrap();
    assert_eq!(paths(&scan), ["lib.rs"]);

    let status = fx.inspector.status(&workspace).await.unwrap();
    assert_eq!(status.files.len(), 1);
    assert_eq!(status.files[0].path, "lib.rs");

    let diff = fx.inspector.diff(&workspace, &query()).await.unwrap();
    assert_eq!(diff.files.len(), 1);
    assert_eq!(diff.files[0].path, "lib.rs");
    assert!(diff.files[0].diff.as_deref().unwrap().contains("+new"));
}

#[tokio::test]
async fn a_repository_outside_the_recorded_roots_is_not_used() {
    require_git!();
    let fx = Fixture::new();
    // The repository root is the temporary directory above the workspace,
    // which is not a recorded root.
    let parent = fx.root.parent().unwrap().to_path_buf();
    let out = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&parent)
        .output()
        .unwrap();
    assert!(out.status.success());
    fx.write("a.txt", "a\n");

    let scan = fx.scan(None, 100).await;
    assert_eq!(scan.source, ScanSource::Walk);
    assert_eq!(paths(&scan), ["a.txt"]);
    let err = fx.inspector.status(&fx.workspace()).await.unwrap_err();
    assert!(matches!(err, PortError::Unsupported(_)), "{err:?}");
}

#[tokio::test]
async fn walk_listing_skips_git_metadata_and_sensitive_files() {
    let fx = Fixture::new();
    fx.write("a.txt", "a\n");
    fx.write("sub/b.txt", "bb\n");
    fx.write(".env", "TOKEN=placeholder\n");
    fx.write("keys/id_ed25519", "not a real key\n");
    // A `.git` directory that is not a repository.
    fx.write(".git/description", "stray\n");

    let scan = fx.scan(None, 1_000).await;
    assert_eq!(scan.source, ScanSource::Walk);
    assert!(!scan.truncated);
    let mut listed = paths(&scan);
    listed.sort_unstable();
    assert_eq!(listed, ["a.txt", "sub/b.txt"]);
    let a = scan.entries.iter().find(|e| e.path == "a.txt").unwrap();
    assert_eq!((a.kind, a.size), (EntryKind::File, Some(2)));

    for i in 0..10 {
        fx.write(&format!("many/f{i}.txt"), "x");
    }
    let cut = fx.scan(None, 5).await;
    assert!(cut.truncated);
    assert!(cut.entries.len() <= 5);

    // Git views of a plain directory are unsupported.
    let err = fx.inspector.status(&fx.workspace()).await.unwrap_err();
    assert!(matches!(err, PortError::Unsupported(ref m) if m.contains("not a git repository")));
    let err = fx
        .inspector
        .diff(&fx.workspace(), &query())
        .await
        .unwrap_err();
    assert!(matches!(err, PortError::Unsupported(_)));
}

#[tokio::test]
async fn status_maps_index_and_worktree_changes() {
    require_git!();
    let fx = Fixture::new();
    fx.init_repo();
    fx.write("modified.txt", "one\n");
    fx.write("staged.txt", "one\n");
    fx.write("old_name.txt", "rename me\n");
    fx.write(".env", "TOKEN=placeholder\n");
    fx.commit_all("initial");

    fx.write("modified.txt", "two\n");
    fx.write("staged.txt", "two\n");
    fx.git(&["add", "staged.txt"]);
    fx.write("added.txt", "new\n");
    fx.git(&["add", "added.txt"]);
    fx.git(&["mv", "old_name.txt", "new_name.txt"]);
    fx.write("untracked.txt", "u\n");
    fx.write(".env", "TOKEN=changed\n");
    fx.write("nested/.env.production", "x\n");

    let view = fx.inspector.status(&fx.workspace()).await.unwrap();
    assert_eq!(view.branch.as_deref(), Some("main"));
    assert_eq!(view.head.as_ref().map(String::len), Some(40));
    assert_eq!(view.upstream, None);

    let modified = status_of(&view.files, "modified.txt");
    assert_eq!(modified.change, ChangeKind::Modified);
    assert!(!modified.staged && modified.unstaged);

    let staged = status_of(&view.files, "staged.txt");
    assert_eq!(staged.change, ChangeKind::Modified);
    assert!(staged.staged && !staged.unstaged);

    let added = status_of(&view.files, "added.txt");
    assert_eq!(added.change, ChangeKind::Added);
    assert!(added.staged);

    let renamed = status_of(&view.files, "new_name.txt");
    assert_eq!(renamed.change, ChangeKind::Renamed);
    assert_eq!(renamed.original_path.as_deref(), Some("old_name.txt"));

    let untracked = status_of(&view.files, "untracked.txt");
    assert_eq!(untracked.change, ChangeKind::Untracked);
    assert!(!untracked.staged && !untracked.unstaged);

    assert!(
        view.files.iter().all(|f| !f.path.contains(".env")),
        "{:?}",
        view.files
    );
    assert_eq!(view.files.len(), 5);
}

#[tokio::test]
async fn diff_reports_tracked_and_untracked_changes_without_sensitive_files() {
    require_git!();
    let fx = Fixture::new();
    fx.init_repo();
    fx.write("a.txt", "keep\nold\n");
    fx.write("gone.txt", "bye\n");
    let big: String = (0..2_000).map(|i| format!("line {i}\n")).collect();
    fx.write("big.txt", &big);
    fx.write(".env", "TOKEN=placeholder\n");
    fx.commit_all("initial");
    let head = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&fx.root)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();

    fx.write("a.txt", "keep\nnew\nmore\n");
    std::fs::remove_file(fx.root.join("gone.txt")).unwrap();
    fx.write("big.txt", big.replace("line ", "row "));
    fx.write(".env", "TOKEN=changed\n");
    fx.write("fresh.txt", "first\nsecond");
    fx.write("blob.bin", b"\x00\x01\x02");
    fx.write("secrets/.env.local", "untracked\n");

    let mut q = query();
    q.max_bytes_per_file = 1024;
    let view = fx.inspector.diff(&fx.workspace(), &q).await.unwrap();
    assert_eq!(view.base, head);
    assert!(view.truncated, "big.txt is cut");
    assert!(
        view.files.iter().all(|f| !f.path.contains(".env")),
        "{:?}",
        view.files
    );

    let a = file(&view.files, "a.txt");
    assert_eq!(a.change, ChangeKind::Modified);
    assert_eq!((a.additions, a.deletions), (Some(2), Some(1)));
    let text = a.diff.as_deref().unwrap();
    assert!(text.starts_with("diff --git a/a.txt b/a.txt"), "{text}");
    assert!(text.contains("-old\n") && text.contains("+new\n") && text.contains("+more\n"));
    assert!(!a.truncated && !a.binary);

    let gone = file(&view.files, "gone.txt");
    assert_eq!(gone.change, ChangeKind::Deleted);
    assert_eq!(gone.deletions, Some(1));

    let big = file(&view.files, "big.txt");
    assert!(big.truncated);
    assert!(big.diff.as_deref().unwrap().len() <= 1024);
    assert_eq!(big.additions, Some(2_000));

    let fresh = file(&view.files, "fresh.txt");
    assert_eq!(fresh.change, ChangeKind::Untracked);
    assert_eq!((fresh.additions, fresh.deletions), (Some(2), Some(0)));
    let text = fresh.diff.as_deref().unwrap();
    assert!(text.contains("--- /dev/null\n+++ b/fresh.txt\n@@ -0,0 +1,2 @@\n+first\n+second\n"));
    assert!(text.ends_with("\\ No newline at end of file\n"));

    let blob = file(&view.files, "blob.bin");
    assert!(blob.binary && blob.diff.is_none() && blob.additions.is_none());

    // A path restriction applies to tracked and untracked files.
    let mut only = query();
    only.paths = vec!["fresh.txt".to_owned(), "a.txt".to_owned()];
    let view = fx.inspector.diff(&fx.workspace(), &only).await.unwrap();
    let mut listed: Vec<&str> = view.files.iter().map(|f| f.path.as_str()).collect();
    listed.sort_unstable();
    assert_eq!(listed, ["a.txt", "fresh.txt"]);

    // Untracked files can be left out; an explicit sensitive path is not shown.
    let mut tracked_only = query();
    tracked_only.include_untracked = false;
    tracked_only.paths = vec![".env".to_owned(), "a.txt".to_owned()];
    let view = fx
        .inspector
        .diff(&fx.workspace(), &tracked_only)
        .await
        .unwrap();
    assert_eq!(view.files.len(), 1);
    assert_eq!(view.files[0].path, "a.txt");
}

#[tokio::test]
async fn diff_total_budget_omits_later_files() {
    require_git!();
    let fx = Fixture::new();
    fx.init_repo();
    let body: String = (0..200).map(|i| format!("line {i}\n")).collect();
    for name in ["a.txt", "b.txt", "c.txt"] {
        fx.write(name, &body);
    }
    fx.commit_all("initial");
    for name in ["a.txt", "b.txt", "c.txt"] {
        fx.write(name, body.replace("line", "row"));
    }
    let q = DiffQuery {
        paths: Vec::new(),
        include_untracked: false,
        max_bytes_per_file: 4 * 1024,
        max_total_bytes: 6 * 1024,
    };
    let view = fx.inspector.diff(&fx.workspace(), &q).await.unwrap();
    assert!(view.truncated);
    let a = file(&view.files, "a.txt");
    assert!(a.diff.is_some());
    let c = file(&view.files, "c.txt");
    assert!(c.diff.is_none() && c.truncated);
    assert_eq!(c.additions, Some(200));
    let total: usize = view
        .files
        .iter()
        .filter_map(|f| f.diff.as_ref().map(String::len))
        .sum();
    assert!(total <= 6 * 1024);
}

#[tokio::test]
async fn diff_of_an_unborn_branch_compares_against_the_empty_tree() {
    require_git!();
    let fx = Fixture::new();
    fx.init_repo();
    fx.write("staged.txt", "one\ntwo\n");
    fx.git(&["add", "staged.txt"]);
    fx.write("loose.txt", "x\n");

    let view = fx.inspector.diff(&fx.workspace(), &query()).await.unwrap();
    assert_eq!(view.base, "empty");
    let staged = file(&view.files, "staged.txt");
    assert_eq!(staged.change, ChangeKind::Added);
    assert_eq!(staged.additions, Some(2));
    assert!(staged.diff.as_deref().unwrap().contains("+two\n"));
    let loose = file(&view.files, "loose.txt");
    assert_eq!(loose.change, ChangeKind::Untracked);

    let status = fx.inspector.status(&fx.workspace()).await.unwrap();
    assert_eq!(status.head, None);
    assert_eq!(status.branch.as_deref(), Some("main"));
}

#[test]
fn chunks_attach_by_header_and_fall_back_to_position() {
    let stats = vec![
        FileStat {
            path: PathBuf::from("a.txt"),
            orig_path: None,
            additions: Some(1),
            deletions: Some(0),
        },
        FileStat {
            path: PathBuf::from("new.txt"),
            orig_path: Some(PathBuf::from("old.txt")),
            additions: Some(0),
            deletions: Some(0),
        },
    ];
    let text = "diff --git a/a.txt b/a.txt\n+diff --git a/x b/x\n\
                diff --git a/old.txt b/new.txt\nsimilarity index 100%\n";
    let chunks = assign_chunks(&stats, text);
    assert_eq!(
        chunks[0],
        ["diff --git a/a.txt b/a.txt\n+diff --git a/x b/x\n"]
    );
    assert_eq!(
        chunks[1],
        ["diff --git a/old.txt b/new.txt\nsimilarity index 100%\n"]
    );

    // Quoted headers fall back to position when the counts agree.
    let quoted = "diff --git \"a/\\303\\251\" \"b/\\303\\251\"\n+x\n\
                  diff --git a/old.txt b/new.txt\n";
    let chunks = assign_chunks(&stats, quoted);
    assert_eq!(chunks[0].len(), 1);
    assert!(chunks[0][0].starts_with("diff --git \"a/"));
}

#[test]
fn utf8_caps_and_synthesized_diffs() {
    assert_eq!(cap_utf8("héllo", 2), ("h", true));
    assert_eq!(cap_utf8("héllo", 3), ("hé", true));
    assert_eq!(cap_utf8("abc", 3), ("abc", false));

    let (text, lines) = synthesize_addition("x.txt", "a\n");
    assert_eq!(lines, 1);
    assert_eq!(
        text,
        "diff --git a/x.txt b/x.txt\nnew file mode 100644\n--- /dev/null\n+++ b/x.txt\n@@ -0,0 +1 @@\n+a\n"
    );
    let (text, lines) = synthesize_addition("empty", "");
    assert_eq!(lines, 0);
    assert!(!text.contains("@@"));

    assert!(path_matches("src/a.rs", "src"));
    assert!(path_matches("src/a.rs", "src/"));
    assert!(path_matches("src/a.rs", "src/a.rs"));
    assert!(!path_matches("srcs/a.rs", "src"));
    assert_eq!(prefix_directory("src/ma"), Some(PathBuf::from("src")));
    assert_eq!(prefix_directory("src/"), Some(PathBuf::from("src")));
    assert_eq!(prefix_directory("src"), None);
    assert_eq!(prefix_directory("a/../b/c"), None);
}
