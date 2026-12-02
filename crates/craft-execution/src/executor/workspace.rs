//! Workspace provisioning and snapshot types.

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Request to create a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSpec {
    /// Directory of the workspace as seen by the executor. Must be inside an
    /// allowed root for the local executor.
    pub path: PathBuf,
    /// Backend-specific image or template (container image for the container
    /// executor, ignored by the local executor).
    #[serde(default)]
    pub image: Option<String>,
}

impl WorkspaceSpec {
    /// A workspace at `path`.
    #[must_use]
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            image: None,
        }
    }
}

/// Description of a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    /// Path as seen by the executor.
    pub path: PathBuf,
    /// Whether it exists.
    pub exists: bool,
    /// Whether it contains a `.git` entry.
    pub is_git_repository: bool,
    /// Whether it has any entries. "Dirty" in the git sense is `craft-git`'s
    /// concern; this is a conservative non-empty check.
    pub has_content: bool,
    /// Backend-specific identifier (container id/name), if any.
    #[serde(default)]
    pub backend_id: Option<String>,
}

/// Options for destroying a workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DestroyOptions {
    /// Allow destroying a workspace that has content. Without this flag a
    /// non-empty workspace is refused.
    pub force: bool,
}

/// Request to snapshot a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRequest {
    /// Workspace directory to capture.
    pub workspace: PathBuf,
    /// Top-level and nested entry names excluded from the snapshot (matched
    /// against each path component), for example `target`.
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// A captured snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotInfo {
    /// Backend-specific identifier.
    pub id: String,
    /// Workspace it was taken from.
    pub workspace: PathBuf,
    /// Time of capture.
    pub created_at: DateTime<Utc>,
    /// Number of files captured.
    pub file_count: u64,
    /// Total bytes captured.
    pub total_bytes: u64,
    /// Excluded names recorded at capture time (kept by restore).
    pub exclude: Vec<String>,
}
