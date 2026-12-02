//! Plain data types returned by and passed to [`crate::GitRepo`].

use std::path::PathBuf;

use crate::status::ChangeKind;

/// Proof that the caller has obtained explicit authorisation for a
/// destructive operation (data loss is possible).
///
/// craft never mints this token on its own. The runtime creates one only
/// after a `GitMutation`/destructive approval was granted through the
/// permission broker, passing a reference to that approval. Every operation
/// that discards user data (`reset --hard`, force-removing a dirty worktree,
/// deleting a branch, in-place snapshot restore, deleting a managed
/// directory) takes `&DestructiveOk`, so such calls are visible in review and
/// impossible to reach by accident. Each use is logged at `warn` level.
///
/// ```
/// use craft_git::DestructiveOk;
/// let token = DestructiveOk::new("approval apr_123: discard session worktree");
/// assert!(token.reason().contains("apr_123"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestructiveOk {
    reason: String,
}

impl DestructiveOk {
    /// Create a token. `reason` should reference the approval that granted it.
    #[must_use]
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }

    /// The recorded justification.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }

    pub(crate) fn log_use(&self, operation: &str) {
        tracing::warn!(operation, reason = %self.reason, "destructive git operation authorised");
    }
}

/// What kind of repository a [`crate::GitRepo`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoKind {
    /// An ordinary repository with its own `.git` directory.
    Normal,
    /// A bare repository (no working tree).
    Bare,
    /// A linked worktree created by `git worktree add`.
    LinkedWorktree,
    /// A submodule; `superproject` is the parent working tree.
    Submodule {
        /// Working tree of the superproject.
        superproject: PathBuf,
    },
}

/// Facts about a repository found by discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoInfo {
    /// Working tree root (the git dir itself for bare repositories).
    pub root: PathBuf,
    /// The repository's private git directory (`.git` or `.git/worktrees/<n>`).
    pub git_dir: PathBuf,
    /// The shared git directory (same as `git_dir` except for linked worktrees).
    pub common_dir: PathBuf,
    /// Repository kind.
    pub kind: RepoKind,
}

impl RepoInfo {
    /// Whether the repository is bare.
    #[must_use]
    pub fn is_bare(&self) -> bool {
        self.kind == RepoKind::Bare
    }
}

/// Options for [`crate::GitRepo::status`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UntrackedMode {
    /// Do not list untracked files.
    No,
    /// List untracked directories as one entry.
    Normal,
    /// List every untracked file (default).
    #[default]
    All,
}

/// Status query options.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatusOptions {
    /// Untracked file reporting.
    pub untracked: UntrackedMode,
    /// Also list ignored files.
    pub include_ignored: bool,
}

/// What a diff compares.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DiffTarget {
    /// Working tree against the index (unstaged changes). Default.
    #[default]
    Unstaged,
    /// Index against `HEAD` (staged changes).
    Staged,
    /// Working tree against a revision (tracked files).
    AgainstRev(String),
    /// Two revisions.
    Between {
        /// Older side.
        from: String,
        /// Newer side.
        to: String,
    },
}

/// Diff query.
#[derive(Debug, Clone)]
pub struct DiffRequest {
    /// What to compare.
    pub target: DiffTarget,
    /// Restrict to these paths (repository-relative or absolute inside the repo).
    pub paths: Vec<PathBuf>,
    /// Unified-diff context lines.
    pub context_lines: u32,
    /// Maximum bytes of unified diff text returned (the rest is cut and
    /// [`DiffResult::truncated`] is set).
    pub max_bytes: usize,
    /// Detect renames.
    pub find_renames: bool,
}

impl Default for DiffRequest {
    fn default() -> Self {
        Self {
            target: DiffTarget::Unstaged,
            paths: Vec::new(),
            context_lines: 3,
            max_bytes: 1024 * 1024,
            find_renames: true,
        }
    }
}

impl DiffRequest {
    /// Request for a target with default limits.
    #[must_use]
    pub fn new(target: DiffTarget) -> Self {
        Self {
            target,
            ..Self::default()
        }
    }

    /// Restrict to a single file.
    #[must_use]
    pub fn path(mut self, path: impl Into<PathBuf>) -> Self {
        self.paths.push(path.into());
        self
    }
}

/// Output of [`GitRepo::list_files`](crate::GitRepo::list_files).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileList {
    /// Repository-relative paths in git's order (not globally sorted:
    /// untracked and tracked paths are emitted as separate runs), each once.
    pub paths: Vec<PathBuf>,
    /// The listing hit its output limit; later paths are missing.
    pub truncated: bool,
}

/// Per-file line statistics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStat {
    /// New path.
    pub path: PathBuf,
    /// Old path for renames.
    pub orig_path: Option<PathBuf>,
    /// Lines added (`None` for binary files).
    pub additions: Option<u64>,
    /// Lines deleted (`None` for binary files).
    pub deletions: Option<u64>,
}

impl FileStat {
    /// Binary file (no line counts).
    #[must_use]
    pub fn is_binary(&self) -> bool {
        self.additions.is_none()
    }
}

/// Result of a diff query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffResult {
    /// Per-file statistics.
    pub stats: Vec<FileStat>,
    /// Unified diff text (lossy UTF-8, bounded by `max_bytes`).
    pub text: String,
    /// The text was cut at `max_bytes`.
    pub truncated: bool,
}

impl DiffResult {
    /// Total added lines (binary files excluded).
    #[must_use]
    pub fn total_additions(&self) -> u64 {
        self.stats.iter().filter_map(|s| s.additions).sum()
    }

    /// Total deleted lines (binary files excluded).
    #[must_use]
    pub fn total_deletions(&self) -> u64 {
        self.stats.iter().filter_map(|s| s.deletions).sum()
    }
}

/// Baseline for [`crate::GitRepo::changed_files`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ChangeBase {
    /// `HEAD` (or the empty tree when unborn).
    #[default]
    Head,
    /// An arbitrary base commit (for example the commit a session started from).
    Commit(String),
}

/// A file that differs from the baseline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    /// Current path.
    pub path: PathBuf,
    /// Previous path for renames/copies.
    pub orig_path: Option<PathBuf>,
    /// Kind of change relative to the baseline.
    pub change: ChangeKind,
    /// The file is untracked (not in the index, not ignored).
    pub untracked: bool,
}

/// Author or committer line of a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    /// Name.
    pub name: String,
    /// Email.
    pub email: String,
    /// Unix timestamp (seconds).
    pub time: i64,
}

/// Structured commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    /// Full object id.
    pub id: String,
    /// Parent ids.
    pub parents: Vec<String>,
    /// Author.
    pub author: Signature,
    /// Committer.
    pub committer: Signature,
    /// First line of the message.
    pub subject: String,
    /// Rest of the message.
    pub body: String,
}

/// A commit with its patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitDetail {
    /// Commit metadata.
    pub info: CommitInfo,
    /// Per-file statistics against the first parent.
    pub stats: Vec<FileStat>,
    /// Unified diff text against the first parent.
    pub patch: String,
    /// The patch was truncated.
    pub truncated: bool,
}

/// `git log` query.
#[derive(Debug, Clone)]
pub struct LogRequest {
    /// Starting revision (default `HEAD`).
    pub rev: String,
    /// Maximum number of commits.
    pub max_count: usize,
    /// Commits to skip.
    pub skip: usize,
    /// Restrict to commits touching these paths.
    pub paths: Vec<PathBuf>,
}

impl Default for LogRequest {
    fn default() -> Self {
        Self {
            rev: "HEAD".to_owned(),
            max_count: 50,
            skip: 0,
            paths: Vec::new(),
        }
    }
}

/// Which branches to list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BranchScope {
    /// `refs/heads`.
    #[default]
    Local,
    /// `refs/remotes`.
    Remote,
    /// Both.
    All,
}

/// A branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchInfo {
    /// Short name (`feature/x`, or `origin/main` for remote branches).
    pub name: String,
    /// Remote-tracking branch.
    pub is_remote: bool,
    /// Tip commit.
    pub oid: String,
    /// Configured upstream.
    pub upstream: Option<String>,
    /// Checked out in the worktree this repo handle points at.
    pub is_current: bool,
}

/// What a commit includes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CommitScope {
    /// Whatever is already staged. Default.
    #[default]
    Staged,
    /// Stage everything (`git add -A`) and commit.
    All,
    /// Stage these paths and commit only them (other staged changes stay staged).
    Paths(Vec<PathBuf>),
}

/// Request for [`crate::GitRepo::commit`].
#[derive(Debug, Clone)]
pub struct CommitRequest {
    /// Commit message (non-empty).
    pub message: String,
    /// What to include.
    pub scope: CommitScope,
    /// Override the author (committer stays the configured identity).
    pub author: Option<crate::GitIdentity>,
    /// Pass `--no-verify`. Only meaningful when hooks are enabled via
    /// [`crate::HookPolicy::Repository`]; never set implicitly.
    pub no_verify: bool,
}

impl CommitRequest {
    /// Commit the staged changes with `message`.
    #[must_use]
    pub fn staged(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            scope: CommitScope::Staged,
            author: None,
            no_verify: false,
        }
    }

    /// Stage everything and commit with `message`.
    #[must_use]
    pub fn all(message: impl Into<String>) -> Self {
        Self {
            scope: CommitScope::All,
            ..Self::staged(message)
        }
    }
}
