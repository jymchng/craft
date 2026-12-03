//! `workspace.*` methods.

use serde::{Deserialize, Serialize};

use super::double_option;
use crate::dto::{JsonObject, Workspace, WorkspaceKind, WorkspaceSnapshot};
use crate::ids::{ExecutorId, ProjectId, SessionId, WorkspaceId, WorkspaceSnapshotId};
use crate::pagination::{PageInfo, PageRequest};

/// Params of `workspace.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCreateParams {
    /// Owning project.
    pub project_id: ProjectId,
    /// Display name.
    pub name: String,
    /// Kind of environment (default: `local_directory`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<WorkspaceKind>,
    /// Working directory as seen by the executor.
    pub working_directory: String,
    /// Repository root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_root: Option<String>,
    /// Branch to check out; for `git_worktree` kinds a new branch may be created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_branch: Option<String>,
    /// Executor that serves the workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<ExecutorId>,
    /// Environment configuration (references to secrets, never secret values).
    #[serde(default, skip_serializing_if = "JsonObject::is_empty")]
    pub environment: JsonObject,
}

/// Params of `workspace.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceGetParams {
    /// Workspace.
    pub workspace_id: WorkspaceId,
}

/// Result of workspace methods returning one workspace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceResult {
    /// The workspace.
    pub workspace: Workspace,
}

/// Params of `workspace.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceListParams {
    /// Restrict to a project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `workspace.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceListResult {
    /// Workspaces.
    pub items: Vec<Workspace>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `workspace.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceUpdateParams {
    /// Workspace.
    pub workspace_id: WorkspaceId,
    /// Optimistic concurrency guard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    /// New name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// New executor (`null` clears).
    #[serde(
        default,
        deserialize_with = "double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub executor_id: Option<Option<ExecutorId>>,
    /// Environment keys to merge (a `null` value removes the key).
    #[serde(default, skip_serializing_if = "JsonObject::is_empty")]
    pub environment: JsonObject,
}

/// Params of `workspace.delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceDeleteParams {
    /// Workspace.
    pub workspace_id: WorkspaceId,
    /// Must be `true`.
    pub confirm: bool,
    /// Also remove files created by craft for this workspace (for example a
    /// Git worktree). Defaults to `false`; never implied.
    #[serde(default)]
    pub remove_files: bool,
}

/// Params of `workspace.snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSnapshotParams {
    /// Workspace.
    pub workspace_id: WorkspaceId,
    /// Session on whose behalf the snapshot is taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Result of `workspace.snapshot`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSnapshotResult {
    /// The snapshot.
    pub snapshot: WorkspaceSnapshot,
}

/// Params of `workspace.restore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRestoreParams {
    /// Workspace.
    pub workspace_id: WorkspaceId,
    /// Snapshot to restore.
    pub snapshot_id: WorkspaceSnapshotId,
    /// Must be `true`; restoring overwrites uncommitted changes.
    pub confirm: bool,
}

/// Result of `workspace.restore`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceRestoreResult {
    /// The workspace after restoration.
    pub workspace: Workspace,
    /// The snapshot that was applied.
    pub snapshot: WorkspaceSnapshot,
}
