//! `session.*` methods.
//!
//! Semantics (PRD §6.2):
//!
//! | Method | Effect |
//! |---|---|
//! | `interrupt` | Stop the **current turn** only; the session and runtime stay alive. |
//! | `cancel` | Cancel **queued or active work** (turns, pending approvals). |
//! | `terminate` | Stop the associated **runtime** (and optionally its processes). History is kept. |
//! | `archive` | Remove from active listings; **history is kept**. Reversible with `unarchive`. |
//! | `delete` | **Destructive**, requires `confirm: true` and owner access. |
//! | `detach` | End this client's attachment; **never** stops the session. |

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::double_option;
use crate::dto::{
    AccessLevel, Attachment, ExecutionMode, JsonObject, PermissionMode, Runtime, Session,
    SessionConfig, SessionStatus, SessionTreeNode,
};
use crate::ids::{
    AttachmentId, CheckpointId, ItemId, ProjectId, SessionId, SubscriptionId, TurnId, UserId,
    WorkspaceId,
};
use crate::pagination::{PageInfo, PageRequest, SortDirection};

/// Params of `session.create`. A session is persisted before its first turn.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionCreateParams {
    /// Project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    /// Workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    /// Parent session (creates a child session; prefer `agent.spawn`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
    /// Title; generated when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Execution policy (default `foreground`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<ExecutionMode>,
    /// Configuration overrides (model, provider, agent, backend, budgets, permissions).
    #[serde(default)]
    pub configuration: SessionConfig,
    /// Configuration profile (ADR 0031) to start from; absent: the daemon's
    /// selection, if any. Values in `configuration` win over the profile's.
    /// An unknown name is a `validation_error` on `profile`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Metadata.
    #[serde(default, skip_serializing_if = "JsonObject::is_empty")]
    pub metadata: JsonObject,
    /// Initial instructions (system-level guidance stored with the session).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_instructions: Option<String>,
}

/// Params of methods addressing a session by id only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionIdParams {
    /// Session.
    pub session_id: SessionId,
}

/// Params of `session.get`.
pub type SessionGetParams = SessionIdParams;

/// Result of session methods returning one session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionResult {
    /// The session after the operation.
    pub session: Session,
}

wire_enum!(
    /// Archived-state filter for `session.list`.
    ArchivedFilter {
        /// Only non-archived sessions (default).
        Exclude => "exclude",
        /// Both.
        Include => "include",
        /// Only archived sessions.
        Only => "only",
    }
);

/// Filter of `session.list` (PRD §6.3). All set fields must match (AND).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionFilter {
    /// Project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    /// Workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    /// Any of these statuses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status: Vec<SessionStatus>,
    /// Execution mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<ExecutionMode>,
    /// Agent profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_profile: Option<crate::ids::AgentId>,
    /// Direct children of this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
    /// Only top-level sessions (no parent).
    #[serde(default)]
    pub roots_only: bool,
    /// Created at or after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_after: Option<DateTime<Utc>>,
    /// Created before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_before: Option<DateTime<Utc>>,
    /// Last activity at or after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_after: Option<DateTime<Utc>>,
    /// Last activity before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_before: Option<DateTime<Utc>>,
    /// Owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<UserId>,
    /// Sessions having all of these tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Archived-state filter (default `exclude`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<ArchivedFilter>,
}

wire_enum!(
    /// Sort key for `session.list`.
    SessionSortField {
        /// Last activity (default).
        LastActivity => "last_activity",
        /// Creation time.
        CreatedAt => "created_at",
        /// Title.
        Name => "name",
        /// Status.
        Status => "status",
    }
);

/// Sort order of `session.list`. Defaults: `last_activity`, descending.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSort {
    /// Key.
    pub field: SessionSortField,
    /// Direction.
    #[serde(default)]
    pub direction: SortDirection,
}

/// Params of `session.list`. Cursors are only valid with identical
/// `filter`/`sort`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionListParams {
    /// Filter.
    #[serde(default)]
    pub filter: SessionFilter,
    /// Sort order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<SessionSort>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `session.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionListResult {
    /// Sessions.
    pub items: Vec<Session>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `session.update`. Absent fields are unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionUpdateParams {
    /// Session.
    pub session_id: SessionId,
    /// Optimistic concurrency guard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    /// New title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// New description (`null` clears).
    #[serde(
        default,
        deserialize_with = "double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<Option<String>>,
    /// Replace tags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    /// Metadata keys to merge (a `null` value removes the key).
    #[serde(default, skip_serializing_if = "JsonObject::is_empty")]
    pub metadata: JsonObject,
    /// Configuration overrides to apply from the next turn on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<SessionConfig>,
}

/// Params of `session.delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDeleteParams {
    /// Session.
    pub session_id: SessionId,
    /// Must be `true`; deleting destroys history.
    pub confirm: bool,
}

/// Where a fork branches off (PRD §6.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ForkPoint {
    /// The entire conversation.
    Entire,
    /// Up to and including a turn.
    Turn {
        /// Turn.
        turn_id: TurnId,
    },
    /// Up to and including an item.
    Item {
        /// Item.
        item_id: ItemId,
    },
    /// An explicit checkpoint.
    Checkpoint {
        /// Checkpoint.
        checkpoint_id: CheckpointId,
    },
}

/// Params of `session.fork`. The source session is never modified; no live
/// process is duplicated and no active runtime is shared.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionForkParams {
    /// Source session.
    pub session_id: SessionId,
    /// Fork point (default: entire conversation).
    #[serde(default = "default_fork_point")]
    pub fork_point: ForkPoint,
    /// Title of the new session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Use an existing workspace instead of the source's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    /// Create a new Git worktree for the fork.
    #[serde(default)]
    pub new_worktree: bool,
    /// Branch for the new worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Configuration overrides (model, agent instructions, permissions...).
    #[serde(default)]
    pub configuration: SessionConfig,
    /// Replacement or additional instructions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

fn default_fork_point() -> ForkPoint {
    ForkPoint::Entire
}

/// Result of `session.fork`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionForkResult {
    /// The new session.
    pub session: Session,
    /// The session it was forked from.
    pub source_session_id: SessionId,
}

/// Params of `session.clone`: a new session with the same configuration and
/// workspace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCloneParams {
    /// Source session.
    pub session_id: SessionId,
    /// Title of the clone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Copy the conversation history as well (default `false`).
    #[serde(default)]
    pub include_history: bool,
    /// Configuration overrides.
    #[serde(default)]
    pub configuration: SessionConfig,
}

/// Params of `session.attach`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAttachParams {
    /// Session.
    pub session_id: SessionId,
    /// Requested access; the server grants at most what the caller is entitled to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_level: Option<AccessLevel>,
}

/// Result of `session.attach`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionAttachResult {
    /// The attachment.
    pub attachment: Attachment,
    /// Current session state.
    pub session: Session,
    /// Event head at attach time; a snapshot or subscription can start here.
    pub head_sequence: u64,
}

/// Params of `session.detach`. Detaching never stops the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDetachParams {
    /// Session.
    pub session_id: SessionId,
    /// Attachment; defaults to the caller's attachment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_id: Option<AttachmentId>,
}

/// Result of `session.detach`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDetachResult {
    /// True when an attachment was removed; false if none existed (idempotent).
    pub detached: bool,
}

/// Params of `session.resume`: restart execution after interruption,
/// recovery or termination, continuing the original conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionResumeParams {
    /// Session.
    pub session_id: SessionId,
}

/// Result of `session.resume`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionResumeResult {
    /// The session.
    pub session: Session,
    /// The runtime now owning execution, if one was (re)started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<Runtime>,
}

/// Params of `session.interrupt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInterruptParams {
    /// Session.
    pub session_id: SessionId,
    /// Reason, for the audit trail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Result of `session.interrupt`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInterruptResult {
    /// The session.
    pub session: Session,
    /// The turn that was interrupted; absent when no turn was active
    /// (idempotent no-op).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_turn_id: Option<TurnId>,
}

/// Params of `session.cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCancelParams {
    /// Session.
    pub session_id: SessionId,
    /// Cancel only these turns; default all queued and active turns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turn_ids: Vec<TurnId>,
    /// Reason, for the audit trail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Result of `session.cancel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCancelResult {
    /// The session.
    pub session: Session,
    /// Turns that were cancelled by this call.
    #[serde(default)]
    pub cancelled_turn_ids: Vec<TurnId>,
}

/// Params of `session.terminate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTerminateParams {
    /// Session.
    pub session_id: SessionId,
    /// Do not wait for a graceful stop.
    #[serde(default)]
    pub force: bool,
    /// Also stop managed processes started by the runtime (default `false`:
    /// long-running processes are left running per their policy).
    #[serde(default)]
    pub stop_processes: bool,
}

/// Result of `session.terminate`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionTerminateResult {
    /// The session.
    pub session: Session,
    /// The runtime that was terminated, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<Runtime>,
}

/// Params of `session.unsubscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionUnsubscribeParams {
    /// Session.
    pub session_id: SessionId,
    /// Subscription; default all of the caller's subscriptions to the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<SubscriptionId>,
}

/// Result of `session.unsubscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionUnsubscribeResult {
    /// True when a subscription was removed.
    pub unsubscribed: bool,
}

/// Params of `session.set_execution_mode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSetExecutionModeParams {
    /// Session.
    pub session_id: SessionId,
    /// New mode. A foreground session may become background at any time.
    pub execution_mode: ExecutionMode,
    /// Schedule (RFC 3339 instant or cron expression) for `scheduled`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
}

/// Params of `session.set_permission_mode`.
///
/// The mode is durable session state the daemon enforces on every
/// subsequent tool permission evaluation (approvals already pending are not
/// affected). `default` and `plan` need editor access; `accept_edits` and
/// `bypass` pre-approve actions and therefore also need approval rights
/// (owner); `bypass` additionally needs the operator switch
/// `permissions.allow_bypass_mode` (otherwise `unsupported_capability`).
/// Idempotent: setting the current mode changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSetPermissionModeParams {
    /// Session.
    pub session_id: SessionId,
    /// New mode.
    pub permission_mode: PermissionMode,
    /// Optional reason, recorded in `session.permission_mode.changed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Params of `session.tree`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTreeParams {
    /// Root of the subtree; ancestors are not included.
    pub session_id: SessionId,
    /// Maximum depth below the root (default 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<u32>,
}

/// Result of `session.tree`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionTreeResult {
    /// The tree.
    pub root: SessionTreeNode,
}
