//! File snapshots for checkpoints and rewind (ADR 0021).
//!
//! Three ports, all owned by the control plane:
//!
//! | Port | What it stores or touches |
//! |---|---|
//! | [`FileSnapshotRepo`] | One row per (tool execution, path): the pre-image's metadata, its blob hash, the post-image hash; shell caveats; rewind operations. |
//! | [`SnapshotBlobStore`] | Pre-image bytes, content-addressed by SHA-256. Never in a relational row. |
//! | [`WorkspaceFiles`] | Reads pre-images and current states from a workspace and writes restored files back, without following symlinks and never outside the workspace root. |
//!
//! The execution path reaches the snapshot service only through
//! [`FileMutationHook`]: the tool runtime announces the paths a tool is about
//! to change (or that it may change files it cannot name, as a shell does),
//! and announces again when the tool has finished.
//!
//! Paths in every record are **workspace-relative** and `/`-separated; a path
//! is only ever resolved against the workspace root it was recorded with.

use std::fmt;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::events::payloads::{RewindBoundary, RewindMode};
use craft_domain::ids::{SessionId, ToolExecutionId, TurnId};
use serde::{Deserialize, Serialize};

use super::error::PortResult;

/// The observed state of one workspace path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileState {
    /// Nothing at the path.
    Missing,
    /// A regular file with this content hash (lowercase hex SHA-256).
    File {
        /// Content hash.
        sha256: String,
    },
    /// Something that is not a regular file (a symlink, a directory, a
    /// device). Never restored over.
    Other {
        /// What it is, for messages.
        what: String,
    },
}

impl FileState {
    /// The content hash of a regular file.
    #[must_use]
    pub fn sha256(&self) -> Option<&str> {
        match self {
            Self::File { sha256 } => Some(sha256),
            _ => None,
        }
    }
}

/// A pre-image read from the workspace before a tool changes the path.
#[derive(Clone, PartialEq, Eq)]
pub enum PreImage {
    /// The path did not exist (the tool creates it).
    Missing,
    /// A regular file at most `max_bytes` long.
    File {
        /// Its bytes.
        bytes: Vec<u8>,
        /// Unix permission bits, when the platform has them.
        mode: Option<u32>,
    },
    /// A regular file over the size cap: recorded, but not restorable.
    TooLarge {
        /// Its size.
        size: u64,
        /// Unix permission bits.
        mode: Option<u32>,
    },
    /// Not a regular file (symlink, directory, device): not restorable.
    Other {
        /// What it is.
        what: String,
    },
}

impl fmt::Debug for PreImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print file content.
        match self {
            Self::Missing => f.write_str("Missing"),
            Self::File { bytes, mode } => f
                .debug_struct("File")
                .field("len", &bytes.len())
                .field("mode", mode)
                .finish(),
            Self::TooLarge { size, mode } => f
                .debug_struct("TooLarge")
                .field("size", size)
                .field("mode", mode)
                .finish(),
            Self::Other { what } => f.debug_struct("Other").field("what", what).finish(),
        }
    }
}

/// A snapshot row to insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFileSnapshot {
    /// Session.
    pub session_id: SessionId,
    /// Turn the tool ran in.
    pub turn_id: TurnId,
    /// The tool execution about to change the path.
    pub tool_execution_id: ToolExecutionId,
    /// Tool name (display only).
    pub tool_name: String,
    /// Workspace root the path is relative to (absolute).
    pub workspace_root: String,
    /// Workspace-relative, `/`-separated path.
    pub path: String,
    /// Whether a file existed before the tool ran.
    pub existed_before: bool,
    /// Unix permission bits of the pre-image.
    pub mode: Option<u32>,
    /// Size of the pre-image in bytes (0 when it did not exist).
    pub size: u64,
    /// Blob holding the pre-image bytes, when the pre-image is restorable and
    /// existed.
    pub blob_sha256: Option<String>,
    /// Why the pre-image cannot be restored, when it cannot.
    pub not_restorable: Option<String>,
    /// When it was recorded.
    pub created_at: DateTime<Utc>,
}

/// A stored snapshot row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSnapshot {
    /// Store-assigned, strictly increasing order of recording.
    pub seq: i64,
    /// The inserted fields.
    pub snapshot: NewFileSnapshot,
    /// The state the tool left the path in (`None` until the tool finished).
    pub post: Option<FileState>,
    /// Retention dropped the pre-image blob.
    pub pruned: bool,
}

impl FileSnapshot {
    /// Why this pre-image cannot be restored, if it cannot.
    #[must_use]
    pub fn not_restorable_reason(&self) -> Option<&str> {
        if self.pruned {
            return Some("pruned by snapshot retention");
        }
        self.snapshot.not_restorable.as_deref()
    }

    /// The state to restore the path to.
    #[must_use]
    pub fn pre_state(&self) -> Option<FileState> {
        if self.not_restorable_reason().is_some() {
            return None;
        }
        if !self.snapshot.existed_before {
            return Some(FileState::Missing);
        }
        self.snapshot
            .blob_sha256
            .as_ref()
            .map(|sha256| FileState::File {
                sha256: sha256.clone(),
            })
    }
}

/// A turn ran a tool whose file changes cannot be snapshotted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellCaveat {
    /// Session.
    pub session_id: SessionId,
    /// Turn.
    pub turn_id: TurnId,
    /// The tool execution.
    pub tool_execution_id: ToolExecutionId,
    /// Tool name.
    pub tool_name: String,
    /// Human-readable reason.
    pub reason: String,
    /// When it was recorded.
    pub created_at: DateTime<Utc>,
}

/// Lifecycle of a rewind operation record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RewindStatus {
    /// Started; files may be partly restored. Left in this state by a crash.
    InProgress,
    /// Finished.
    Completed,
    /// Refused or failed before or while touching files.
    Failed,
}

impl RewindStatus {
    /// Stable lowercase name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    /// Parse [`Self::as_str`].
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// The durable record of one rewind.
#[derive(Debug, Clone, PartialEq)]
pub struct RewindRecord {
    /// Opaque id (`rwd_...`).
    pub rewind_id: String,
    /// Session rewound.
    pub session_id: SessionId,
    /// Target turn.
    pub to_turn_id: TurnId,
    /// Side of the target turn.
    pub boundary: RewindBoundary,
    /// What is rewound.
    pub mode: RewindMode,
    /// Conflicts are overwritten.
    pub forced: bool,
    /// Status.
    pub status: RewindStatus,
    /// Start time.
    pub started_at: DateTime<Utc>,
    /// End time.
    pub finished_at: Option<DateTime<Utc>>,
    /// Outcome summary (counts, fork id, error), JSON.
    pub summary: Option<serde_json::Value>,
}

/// Durable snapshot metadata. See the module docs.
#[async_trait]
pub trait FileSnapshotRepo: Send + Sync {
    /// Record a pre-image. The first pre-image of a (tool execution, path)
    /// wins: a repeat (a resumed tool) returns `None` and changes nothing.
    async fn record_snapshot(&self, snapshot: NewFileSnapshot) -> PortResult<Option<FileSnapshot>>;

    /// Record the state a tool left a path in. Unknown rows are ignored.
    async fn record_post_image(
        &self,
        tool_execution: &ToolExecutionId,
        path: &str,
        state: &FileState,
    ) -> PortResult<()>;

    /// Record that a turn ran a tool whose changes cannot be snapshotted.
    /// Idempotent per tool execution.
    async fn record_caveat(&self, caveat: ShellCaveat) -> PortResult<()>;

    /// Every snapshot of the session in recording order.
    async fn list_snapshots(&self, session: &SessionId) -> PortResult<Vec<FileSnapshot>>;

    /// Every caveat of the session in recording order.
    async fn list_caveats(&self, session: &SessionId) -> PortResult<Vec<ShellCaveat>>;

    /// Mark rows pruned (their blobs may be deleted afterwards). Idempotent.
    async fn mark_pruned(&self, seqs: &[i64]) -> PortResult<()>;

    /// Whether any row that is not pruned still references `sha256`.
    async fn blob_in_use(&self, sha256: &str) -> PortResult<bool>;

    /// Store a new rewind record (status `InProgress`).
    async fn begin_rewind(&self, record: RewindRecord) -> PortResult<()>;

    /// Finish a rewind record.
    async fn finish_rewind(
        &self,
        rewind_id: &str,
        status: RewindStatus,
        summary: serde_json::Value,
        at: DateTime<Utc>,
    ) -> PortResult<()>;

    /// Rewinds of the session, oldest first.
    async fn list_rewinds(&self, session: &SessionId) -> PortResult<Vec<RewindRecord>>;
}

/// Content-addressed pre-image bytes.
#[async_trait]
pub trait SnapshotBlobStore: Send + Sync {
    /// Store `bytes`; returns their lowercase hex SHA-256. Idempotent.
    async fn put(&self, bytes: &[u8]) -> PortResult<String>;

    /// Read a blob. Fails with `Corrupt` when the stored bytes no longer hash
    /// to `sha256`, `NotFound` when it is gone.
    async fn get(&self, sha256: &str) -> PortResult<Vec<u8>>;

    /// Delete a blob. Idempotent.
    async fn delete(&self, sha256: &str) -> PortResult<()>;
}

/// Workspace file access for snapshots and restores.
///
/// Every method takes the workspace root and a workspace-relative path.
/// Implementations MUST reject a relative path that is absolute or contains
/// `..`, MUST NOT follow a symlink in any component, and MUST NOT write
/// outside `root`. Rejections are [`PortError::Constraint`](super::PortError::Constraint).
#[async_trait]
pub trait WorkspaceFiles: Send + Sync {
    /// Read the pre-image of `rel`, up to `max_bytes`.
    async fn read_pre_image(&self, root: &Path, rel: &str, max_bytes: u64) -> PortResult<PreImage>;

    /// The current state of `rel` (hashes the content).
    async fn current_state(&self, root: &Path, rel: &str) -> PortResult<FileState>;

    /// Write `bytes` to `rel` atomically, creating missing parent directories,
    /// and set `mode` when given.
    async fn write_file(
        &self,
        root: &Path,
        rel: &str,
        bytes: &[u8],
        mode: Option<u32>,
    ) -> PortResult<()>;

    /// Remove the regular file at `rel`. A missing file is not an error.
    async fn remove_file(&self, root: &Path, rel: &str) -> PortResult<()>;
}

/// What a tool call is about to do to workspace files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileEffect {
    /// It changes exactly these paths (absolute, already resolved against the
    /// workspace root).
    Paths(Vec<PathBuf>),
    /// It may change files it cannot name (a shell command). Its turn is
    /// flagged: changes made by it are not restorable.
    Unrestorable {
        /// Why.
        reason: String,
    },
}

/// One announced file mutation. Serializable: a worker process announces
/// it to the control plane over the worker channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMutation {
    /// Session.
    pub session_id: SessionId,
    /// Turn.
    pub turn_id: TurnId,
    /// Tool execution.
    pub tool_execution_id: ToolExecutionId,
    /// Tool name.
    pub tool_name: String,
    /// Workspace root (absolute).
    pub workspace_root: PathBuf,
    /// The effect.
    pub effect: FileEffect,
}

/// The single hook the tool runtime calls around a file-mutating tool body.
///
/// Both calls are **fail-open**: an implementation records what it can and
/// logs the rest; it never fails or blocks the tool call. A pre-image that
/// could not be recorded simply makes that change not restorable.
#[async_trait]
pub trait FileMutationHook: Send + Sync {
    /// Before the body runs: record pre-images (or the caveat).
    async fn before_mutation(&self, mutation: &FileMutation);

    /// After the body ended (successfully or not): record post-images and
    /// apply retention.
    async fn after_mutation(&self, mutation: &FileMutation);
}
