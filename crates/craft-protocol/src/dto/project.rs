use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{JsonObject, default_schema_version, is_empty_object};
use crate::ids::{ExecutorId, ProjectId, SessionId, UserId, WorkspaceId, WorkspaceSnapshotId};

/// A logical software project; may have many workspaces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Project id (`prj_...`).
    pub id: ProjectId,
    /// Display name.
    pub name: String,
    /// Optional description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Remote repository URL (credentials are never included).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_url: Option<String>,
    /// Default branch name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    /// Project configuration overrides (schema owned by the configuration docs).
    #[serde(default, skip_serializing_if = "is_empty_object")]
    pub configuration: JsonObject,
    /// Owning user.
    pub owner_id: UserId,
    /// Monotonic revision for optimistic concurrency.
    #[serde(default)]
    pub revision: u64,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Last modification time.
    pub updated_at: DateTime<Utc>,
}

wire_enum!(
    /// The kind of working environment a workspace represents.
    WorkspaceKind {
        /// A plain local directory.
        LocalDirectory => "local_directory",
        /// A Git worktree.
        GitWorktree => "git_worktree",
        /// A container-mounted directory.
        Container => "container",
        /// A remote filesystem.
        Remote => "remote",
        /// A cloud execution workspace.
        Cloud => "cloud",
    }
);

/// A working environment for a project. Not necessarily local.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Workspace id (`wks_...`).
    pub id: WorkspaceId,
    /// Owning project.
    pub project_id: ProjectId,
    /// Display name.
    pub name: String,
    /// What kind of environment this is.
    pub kind: WorkspaceKind,
    /// Working directory *as seen by the executor* (may be remote or in a container).
    pub working_directory: String,
    /// Repository root, when inside a repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_root: Option<String>,
    /// Checked-out branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_branch: Option<String>,
    /// Opaque Git worktree identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_worktree_id: Option<String>,
    /// Executor that serves this workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<ExecutorId>,
    /// Environment configuration; secret values are never included, only references.
    #[serde(default, skip_serializing_if = "is_empty_object")]
    pub environment: JsonObject,
    /// Monotonic revision for optimistic concurrency.
    #[serde(default)]
    pub revision: u64,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Last modification time.
    pub updated_at: DateTime<Utc>,
}

/// A restorable snapshot of workspace state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSnapshot {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Snapshot id (`wsn_...`).
    pub id: WorkspaceSnapshotId,
    /// Snapshotted workspace.
    pub workspace_id: WorkspaceId,
    /// Session that triggered the snapshot, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Human-readable label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Backend-specific summary (for example commit hash, changed file count).
    #[serde(default, skip_serializing_if = "is_empty_object")]
    pub summary: JsonObject,
    /// Creation time.
    pub created_at: DateTime<Utc>,
}
