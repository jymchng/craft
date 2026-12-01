//! Error taxonomy for execution backends.

use std::fmt;
use std::io;

use serde::{Deserialize, Serialize};

/// A capability an executor may or may not provide.
///
/// Used in [`ExecutionError::Unsupported`] so callers can distinguish "this
/// backend cannot do that" from "that failed".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Bounded command execution.
    Commands,
    /// File operations.
    Files,
    /// Managed long-running processes.
    Processes,
    /// Workspace provisioning.
    Workspaces,
    /// Workspace snapshots.
    Snapshots,
    /// Pseudo-terminals (a distinct capability from pipes).
    Pty,
}

impl Capability {
    /// Stable snake_case name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Commands => "commands",
            Self::Files => "files",
            Self::Processes => "processes",
            Self::Workspaces => "workspaces",
            Self::Snapshots => "snapshots",
            Self::Pty => "pty",
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a path was refused by the execution policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathDenial {
    /// The resolved path is not inside any allowed workspace root.
    OutsideRoots,
    /// The resolved path matches the sensitive-path denylist.
    Sensitive,
    /// Too many symlink hops while resolving (possible loop).
    SymlinkLoop,
    /// Malformed path (NUL byte, empty, bad component).
    Invalid,
    /// The operation would act on a workspace root itself.
    WorkspaceRoot,
}

impl fmt::Display for PathDenial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OutsideRoots => "outside allowed workspace roots",
            Self::Sensitive => "matches the sensitive-path denylist",
            Self::SymlinkLoop => "too many symbolic links",
            Self::Invalid => "invalid path",
            Self::WorkspaceRoot => "refusing to operate on a workspace root",
        })
    }
}

/// Errors returned by executors, the policy layer and the process manager.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ExecutionError {
    /// The executor does not provide the capability. Never silently emulated.
    #[error("capability `{capability}` is not supported by this executor")]
    Unsupported {
        /// The missing capability.
        capability: Capability,
    },

    /// A path was refused by policy.
    #[error("path `{path}` denied: {reason}")]
    PathDenied {
        /// The path as supplied by the caller (not resolved).
        path: String,
        /// Reason.
        reason: PathDenial,
    },

    /// A command or process specification was refused by policy or is invalid.
    #[error("command rejected: {0}")]
    CommandRejected(String),

    /// A path does not exist.
    #[error("not found: {path}")]
    NotFound {
        /// Path as supplied.
        path: String,
    },

    /// The path already exists.
    #[error("already exists: {path}")]
    AlreadyExists {
        /// Path as supplied.
        path: String,
    },

    /// A file exceeded the size cap.
    #[error("`{path}` is too large: {size} bytes exceeds limit of {limit}")]
    TooLarge {
        /// Path as supplied.
        path: String,
        /// Actual size, when known.
        size: u64,
        /// Configured cap.
        limit: u64,
    },

    /// A resource limit was hit (for example concurrent processes).
    #[error("resource limit exceeded: {limit} (max {max})")]
    LimitExceeded {
        /// Which limit.
        limit: &'static str,
        /// Configured maximum.
        max: u64,
    },

    /// The program could not be spawned.
    #[error("failed to spawn `{program}`: {source}")]
    Spawn {
        /// Program (not its arguments; those may be sensitive).
        program: String,
        /// Underlying error.
        #[source]
        source: io::Error,
    },

    /// An I/O error.
    #[error("{operation} failed{}: {source}", .path.as_deref().map(|p| format!(" for `{p}`")).unwrap_or_default())]
    Io {
        /// Operation name.
        operation: &'static str,
        /// Path, when relevant.
        path: Option<String>,
        /// Underlying error.
        #[source]
        source: io::Error,
    },

    /// The operation was cancelled through its cancellation token.
    #[error("operation cancelled")]
    Cancelled,

    /// The operation timed out (for operations where timeout is an error;
    /// command execution reports timeouts in its output instead).
    #[error("operation timed out")]
    TimedOut,

    /// The operation is not valid in the current state.
    #[error("invalid state: {0}")]
    InvalidState(String),

    /// Invalid caller input.
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// A managed process is unknown to the manager.
    #[error("unknown process: {0}")]
    ProcessNotFound(String),

    /// The backend (docker, ssh, ...) reported a failure. The message has been
    /// redacted.
    #[error("backend error: {0}")]
    Backend(String),

    /// A domain invariant (for example an illegal state transition) failed.
    #[error(transparent)]
    Domain(#[from] craft_domain::DomainError),
}

impl ExecutionError {
    /// Shorthand for [`ExecutionError::Unsupported`].
    #[must_use]
    pub const fn unsupported(capability: Capability) -> Self {
        Self::Unsupported { capability }
    }

    /// Build an I/O error, mapping `NotFound` and `AlreadyExists` to their
    /// dedicated variants.
    #[must_use]
    pub fn io(operation: &'static str, path: impl Into<String>, source: io::Error) -> Self {
        let path = path.into();
        match source.kind() {
            io::ErrorKind::NotFound => Self::NotFound { path },
            io::ErrorKind::AlreadyExists => Self::AlreadyExists { path },
            _ => Self::Io {
                operation,
                path: Some(path),
                source,
            },
        }
    }

    /// An I/O error with no associated path.
    #[must_use]
    pub const fn io_bare(operation: &'static str, source: io::Error) -> Self {
        Self::Io {
            operation,
            path: None,
            source,
        }
    }

    /// Whether this is an `Unsupported` error.
    #[must_use]
    pub const fn is_unsupported(&self) -> bool {
        matches!(self, Self::Unsupported { .. })
    }

    /// Whether this is a policy denial (path or command).
    #[must_use]
    pub const fn is_denied(&self) -> bool {
        matches!(self, Self::PathDenied { .. } | Self::CommandRejected(_))
    }
}

/// Result alias for this crate.
pub type Result<T> = std::result::Result<T, ExecutionError>;
