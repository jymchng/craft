use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{
    Attention, JsonObject, PermissionMode, SessionActivity, SessionUsageSummary, TitleSource,
    default_schema_version, is_empty_object,
};
use crate::ids::{
    AgentId, AttachmentId, ClientId, ConnectionId, ProjectId, RuntimeId, SessionId, TurnId, UserId,
    WorkspaceId,
};

wire_enum!(
    /// Execution state of a session (PRD §27.2).
    ///
    /// Attachment state is deliberately *not* part of this enum: a session can be
    /// `running` and attached, or `running` and detached. See
    /// [`Session::attached_clients`] and [`ExecutionMode`].
    SessionStatus {
        /// Session exists; nothing has run yet.
        Created => "created",
        /// Waiting for execution.
        Queued => "queued",
        /// The agent is working.
        Running => "running",
        /// Blocked on a permission decision.
        WaitingForApproval => "waiting_for_approval",
        /// Blocked on user input.
        WaitingForInput => "waiting_for_input",
        /// The current turn was interrupted.
        Interrupted => "interrupted",
        /// Runtime recovery is in progress.
        Recovering => "recovering",
        /// Work completed.
        Completed => "completed",
        /// Execution failed.
        Failed => "failed",
        /// Removed from active listings; history retained.
        Archived => "archived",
    }
);

wire_enum!(
    /// Execution policy of a session. Not a different kind of session.
    ExecutionMode {
        /// Interactive; a client is expected to be attached.
        Foreground => "foreground",
        /// Runs without an attached client.
        Background => "background",
        /// Starts according to a schedule.
        Scheduled => "scheduled",
    }
);

wire_enum!(
    /// Access level of an attachment (PRD §5.9).
    AccessLevel {
        /// Full control including termination and deletion.
        Owner => "owner",
        /// May send messages and control turns.
        Editor => "editor",
        /// Read-only.
        Observer => "observer",
        /// May decide permission requests.
        Approver => "approver",
    }
);

/// Per-session configuration overrides (PRD §5.5). Absent fields inherit from
/// project/user/server configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionConfig {
    /// Provider identifier, for example `anthropic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Reasoning effort (`low`, `medium`, `high`, or provider specific).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Agent profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_profile: Option<AgentId>,
    /// Sampling temperature where supported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    /// Execution backend identifier or alias.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_backend: Option<String>,
    /// Maximum total tokens for the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// Maximum cost in micro-USD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cost_micros: Option<u64>,
    /// Maximum wall-clock duration in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_duration_secs: Option<u64>,
    /// Tool permission overrides (schema documented with the permission system).
    #[serde(default, skip_serializing_if = "is_empty_object")]
    pub tool_permissions: JsonObject,
    /// Context management settings.
    #[serde(default, skip_serializing_if = "is_empty_object")]
    pub context: JsonObject,
}

/// The primary durable resource.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Session id (`ses_...`).
    pub id: SessionId,
    /// Owning project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    /// Workspace the session operates in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    /// Parent session for child/forked sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
    /// Owning user.
    pub owner_id: UserId,
    /// Human-readable title.
    pub title: String,
    /// Longer description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Execution state.
    pub status: SessionStatus,
    /// Execution policy.
    pub execution_mode: ExecutionMode,
    /// Permission mode the daemon enforces for this session's tool calls
    /// (`session.set_permission_mode`). Absent from servers that predate
    /// permission modes: treat as `default`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    /// Configuration overrides.
    #[serde(default)]
    pub configuration: SessionConfig,
    /// Free-form tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Free-form metadata.
    #[serde(default, skip_serializing_if = "is_empty_object")]
    pub metadata: JsonObject,
    /// The active or most recent turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_turn_id: Option<TurnId>,
    /// The runtime currently owning execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_runtime_id: Option<RuntimeId>,
    /// Sequence number of the newest event of this session (0 = none).
    #[serde(default)]
    pub last_event_sequence: u64,
    /// Number of currently attached clients (informational only).
    #[serde(default)]
    pub attached_clients: u32,
    /// Monotonic revision for optimistic concurrency.
    #[serde(default)]
    pub revision: u64,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Last modification time.
    pub updated_at: DateTime<Utc>,
    /// Time of the last turn/event activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<DateTime<Utc>>,
    /// Completion time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    /// Archival time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<DateTime<Utc>>,
    /// Where `title` came from. Absent from servers without this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_source: Option<TitleSource>,
    /// Attention for the **calling principal**. Absent when the daemon has no
    /// hub store; clients then derive it from `status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<Attention>,
    /// The calling principal's seen marker (`session.mark_seen`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_sequence: Option<u64>,
    /// Daemon-kept activity line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<SessionActivity>,
    /// Token and cost aggregate of completed turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<SessionUsageSummary>,
    /// Absolute path of the session's scratch directory on the host that
    /// runs its tools: a private place for temporary files and helper
    /// scripts, outside the workspace. Created before the session's first
    /// turn, so it may not exist yet. Absent when the daemon offers no
    /// scratch directories or predates them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scratch_dir: Option<String>,
}

/// Lightweight session reference for trees and lists of related sessions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    /// Session id.
    pub id: SessionId,
    /// Parent session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
    /// Title.
    pub title: String,
    /// Execution state.
    pub status: SessionStatus,
    /// Execution policy.
    pub execution_mode: ExecutionMode,
    /// Active or most recent turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_turn_id: Option<TurnId>,
    /// Newest event sequence.
    #[serde(default)]
    pub last_event_sequence: u64,
    /// Last modification time.
    pub updated_at: DateTime<Utc>,
    /// Attention for the calling principal (when the daemon keeps hub state).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<Attention>,
    /// Daemon-kept activity line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<SessionActivity>,
    /// Token and cost aggregate of completed turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<SessionUsageSummary>,
    /// Number of direct child sessions (absent from older servers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_count: Option<u32>,
    /// Of those, the ones still working (absent from older servers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_children: Option<u32>,
}

/// A client's attachment to a session (PRD §5.9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Attachment id (`att_...`).
    pub id: AttachmentId,
    /// Attached session.
    pub session_id: SessionId,
    /// Attached client.
    pub client_id: ClientId,
    /// Acting user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<UserId>,
    /// Transport connection currently carrying the attachment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<ConnectionId>,
    /// Granted access.
    pub access_level: AccessLevel,
    /// Highest event sequence the client acknowledged.
    #[serde(default)]
    pub last_acknowledged_sequence: u64,
    /// When the attachment was created.
    pub connected_at: DateTime<Utc>,
    /// Last activity on the attachment.
    pub last_seen_at: DateTime<Utc>,
}
