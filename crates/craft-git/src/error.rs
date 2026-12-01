//! Typed errors for the git integration.

use std::path::PathBuf;
use std::time::Duration;

use crate::redact::sanitize_output;

/// Maximum number of bytes of stderr kept in [`GitError::CommandFailed`].
pub const MAX_ERROR_STDERR_BYTES: usize = 4096;

/// Result alias for this crate.
pub type GitResult<T> = Result<T, GitError>;

/// Errors produced by `craft-git`.
///
/// Messages never contain credentials: stderr and URLs are redacted before an
/// error is constructed.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    /// The `git` executable could not be started.
    #[error("git executable unavailable: {0}")]
    GitUnavailable(String),
    /// The path is not inside a git repository.
    #[error("not a git repository: {}", path.display())]
    NotARepo {
        /// The path that was inspected.
        path: PathBuf,
    },
    /// git refused to operate on a repository owned by another user.
    #[error("repository is not trusted by git (dubious ownership): {}", path.display())]
    UnsafeRepository {
        /// The repository path.
        path: PathBuf,
    },
    /// A worktree has uncommitted changes and removal was not forced.
    #[error("worktree {} has uncommitted changes ({entries} entries)", path.display())]
    DirtyWorktree {
        /// Worktree path.
        path: PathBuf,
        /// Number of changed entries observed.
        entries: usize,
    },
    /// A branch of this name already exists.
    #[error("branch already exists: {0}")]
    BranchExists(String),
    /// The branch is already checked out in another worktree.
    #[error("branch {0} is already checked out in another worktree")]
    BranchCheckedOut(String),
    /// A reference name or revision failed validation.
    #[error("invalid ref `{name}`: {reason}")]
    InvalidRef {
        /// Offending name (truncated).
        name: String,
        /// Why it was rejected.
        reason: String,
    },
    /// A revision or branch could not be resolved.
    #[error("revision not found: {0}")]
    RevisionNotFound(String),
    /// git exited with a non-zero status.
    #[error("git {command} failed with exit code {code:?}: {stderr}")]
    CommandFailed {
        /// Subcommand (never includes arguments, which may contain URLs).
        command: String,
        /// Exit code, `None` if terminated by a signal.
        code: Option<i32>,
        /// Redacted, truncated stderr.
        stderr: String,
    },
    /// The invocation exceeded its timeout and was killed.
    #[error("git invocation timed out after {0:?}")]
    Timeout(Duration),
    /// The invocation was cancelled.
    #[error("git invocation cancelled")]
    Cancelled,
    /// A path escaped its permitted root or was otherwise unacceptable.
    #[error("path escapes permitted root or is invalid: {}", path.display())]
    PathEscape {
        /// The offending path.
        path: PathBuf,
    },
    /// A path argument cannot be passed to git (non UTF-8, NUL, ...).
    #[error("invalid path argument: {0}")]
    InvalidPath(String),
    /// A remote URL was rejected by policy. The URL is redacted.
    #[error("unsafe or disallowed URL: {reason}")]
    UnsafeUrl {
        /// Why the URL was rejected.
        reason: String,
    },
    /// An environment override was rejected.
    #[error("environment variable not permitted: {0}")]
    UnsafeEnv(String),
    /// There is nothing staged to commit.
    #[error("nothing to commit")]
    NothingToCommit,
    /// The commit request was invalid.
    #[error("invalid commit request: {0}")]
    InvalidCommit(String),
    /// A worktree already exists at the target path.
    #[error("worktree path already exists: {}", path.display())]
    WorktreeExists {
        /// Target path.
        path: PathBuf,
    },
    /// The path is not a worktree registered with this repository.
    #[error("not a registered worktree: {}", path.display())]
    UnknownWorktree {
        /// Path.
        path: PathBuf,
    },
    /// The operation targets something craft does not manage.
    #[error("not managed by craft: {}", path.display())]
    NotManaged {
        /// Path.
        path: PathBuf,
    },
    /// A snapshot could not be found.
    #[error("snapshot not found: {0}")]
    SnapshotNotFound(String),
    /// Output from git could not be parsed.
    #[error("could not parse git output: {0}")]
    Parse(String),
    /// A filesystem operation failed.
    #[error("{context}: {source}")]
    Io {
        /// What was being attempted.
        context: String,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
    /// The requested operation is not supported by this git version/repo.
    #[error("unsupported: {0}")]
    Unsupported(String),
}

impl GitError {
    /// Build a [`GitError::CommandFailed`] with redacted, truncated stderr.
    #[must_use]
    pub fn command_failed(command: &str, code: Option<i32>, stderr: &[u8]) -> Self {
        Self::CommandFailed {
            command: command.to_owned(),
            code,
            stderr: sanitize_output(stderr, MAX_ERROR_STDERR_BYTES),
        }
    }

    /// Build an [`GitError::Io`].
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    /// Build an [`GitError::InvalidRef`], truncating the name for display.
    pub fn invalid_ref(name: &str, reason: impl Into<String>) -> Self {
        let mut shown: String = name.chars().take(64).collect();
        if name.chars().count() > 64 {
            shown.push_str("...");
        }
        Self::InvalidRef {
            name: shown.escape_debug().to_string(),
            reason: reason.into(),
        }
    }

    /// Whether stderr of a failed command indicates a transient lock conflict.
    #[must_use]
    pub fn is_lock_contention(&self) -> bool {
        match self {
            Self::CommandFailed { stderr, .. } => {
                stderr.contains(".lock': File exists")
                    || stderr.contains("Unable to create") && stderr.contains(".lock")
            }
            _ => false,
        }
    }
}
