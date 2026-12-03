//! Concrete payload structs for domain events.
//!
//! Rules for evolving these (see `docs/architecture/event-model.md`):
//!
//! * **Additive changes only within a schema version**: new fields must be
//!   `Option<_>` or `#[serde(default)]`. Readers ignore unknown fields.
//! * Removing/renaming a field, changing a type or changing semantics requires
//!   a new `schema_version` for that event type.
//! * Payloads never carry secrets, credentials or raw model reasoning. Text
//!   fields that originate from tools, models or users are untrusted data.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::authz::AccessLevel;
use crate::entities::{
    ApprovalDecision, ApprovalRequest, ApprovalRule, ErrorInfo, ExecutionMode, ItemKind,
    ItemPayload, PermissionCategory, PermissionMode, ResourceUsage, RiskLevel, TokenUsage,
};
use crate::ids::{
    AgentExecutionId, ApprovalId, ArtifactId, AttachmentId, CheckpointId, ClientId, DelegationId,
    ExecutorId, ItemId, ProcessId, ProjectId, SessionId, ToolExecutionId, TurnId, UserId, WorkerId,
    WorkspaceId,
};
use crate::names::{AgentId, ToolId};
use crate::sequence::{Generation, Ordinal};
use crate::state::SessionStatus;

// PRD 04 families (execution, message, provider, worker, checkpoint, replay).
pub use super::execution_payloads::*;
// Checkpoints and rewind (ADR 0021).
pub use super::messaging_payloads::*;
pub use super::rewind_payloads::*;
// Agentic memory (WP12).
pub use super::memory_payloads::*;

/// Payload for events that carry no data beyond their envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EmptyPayload {}

/// Payload carrying only an optional human-readable reason.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReasonPayload {
    /// Why this happened.
    #[serde(default)]
    pub reason: Option<String>,
}

/// Payload carrying only an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorPayload {
    /// What went wrong.
    pub error: ErrorInfo,
}

/// Which stream a chunk of output belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputStream {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
    /// Structured log / progress text.
    Log,
}

// ---- session -------------------------------------------------------------

/// `session.created`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCreatedPayload {
    /// Project.
    pub project_id: ProjectId,
    /// Workspace.
    pub workspace_id: WorkspaceId,
    /// Owner.
    pub owner_id: UserId,
    /// Parent session for delegated children.
    #[serde(default)]
    pub parent_session_id: Option<SessionId>,
    /// Title.
    pub title: String,
    /// Execution mode.
    pub execution_mode: ExecutionMode,
}

/// `session.updated`. Also used for un-archiving (`changed_fields` contains
/// `"archived_at"`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SessionUpdatedPayload {
    /// Names of the fields that changed.
    #[serde(default)]
    pub changed_fields: Vec<String>,
}

/// `session.archived`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionArchivedPayload {
    /// When archived.
    pub archived_at: DateTime<Utc>,
}

/// `session.deleted`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDeletedPayload {
    /// Who deleted it.
    pub deleted_by: UserId,
}

/// Where a fork was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "id", rename_all = "snake_case")]
pub enum ForkPoint {
    /// The whole conversation.
    EntireConversation,
    /// A specific turn.
    Turn(TurnId),
    /// A specific item.
    Item(ItemId),
    /// A checkpoint.
    Checkpoint(CheckpointId),
}

/// `session.forked` (emitted on the **new** session).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionForkedPayload {
    /// Session forked from.
    pub source_session_id: SessionId,
    /// Fork point.
    pub fork_point: ForkPoint,
}

/// `session.status.changed`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStatusChangedPayload {
    /// Previous status.
    pub from: SessionStatus,
    /// New status.
    pub to: SessionStatus,
    /// Why.
    #[serde(default)]
    pub reason: Option<String>,
}

/// `session.execution_mode.changed`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionExecutionModeChangedPayload {
    /// Previous mode.
    pub from: ExecutionMode,
    /// New mode.
    pub to: ExecutionMode,
}

/// `session.permission_mode.changed`: the daemon-enforced permission mode
/// of the session changed. Applies to permission evaluations after this
/// event; approvals already pending are unaffected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPermissionModeChangedPayload {
    /// Previous mode.
    pub from: PermissionMode,
    /// New mode.
    pub to: PermissionMode,
    /// User who changed it.
    #[serde(default)]
    pub changed_by: Option<UserId>,
    /// Optional free-text reason (redacted, bounded).
    #[serde(default)]
    pub reason: Option<String>,
}

/// `session.attached`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAttachedPayload {
    /// Attachment.
    pub attachment_id: AttachmentId,
    /// Client.
    pub client_id: ClientId,
    /// User.
    pub user_id: UserId,
    /// Granted access.
    pub access_level: AccessLevel,
}

/// `session.detached`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDetachedPayload {
    /// Attachment.
    pub attachment_id: AttachmentId,
    /// Client.
    pub client_id: ClientId,
    /// Why (`"client_request"`, `"connection_lost"`, ...). Detaching never
    /// affects execution.
    #[serde(default)]
    pub reason: Option<String>,
}

// ---- turn ----------------------------------------------------------------

/// `turn.created`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnCreatedPayload {
    /// Position within the session.
    pub ordinal: Ordinal,
    /// Triggering user message.
    #[serde(default)]
    pub input_item_id: Option<ItemId>,
}

/// `turn.completed`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnCompletedPayload {
    /// Tokens used.
    #[serde(default)]
    pub token_usage: TokenUsage,
    /// Cost in micro-US-dollars.
    #[serde(default)]
    pub cost_micro_usd: u64,
}

// ---- item ----------------------------------------------------------------

/// `item.created`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemCreatedPayload {
    /// Item.
    pub item_id: ItemId,
    /// Position within the session.
    pub ordinal: Ordinal,
    /// Kind (redundant with `payload` but convenient for filtering).
    pub kind: ItemKind,
    /// Initial payload (atomic items carry full content here).
    pub payload: ItemPayload,
}

/// Payload referring to an item only (`item.started`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemRefPayload {
    /// Item.
    pub item_id: ItemId,
}

/// `item.updated`: a **snapshot** of the item's payload (for streaming text
/// this includes the text so far and the last folded delta index).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemUpdatedPayload {
    /// Item.
    pub item_id: ItemId,
    /// Full payload snapshot.
    pub payload: ItemPayload,
}

/// `item.completed`: the finalized payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemCompletedPayload {
    /// Item.
    pub item_id: ItemId,
    /// Final payload.
    pub payload: ItemPayload,
}

/// `item.failed`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemFailedPayload {
    /// Item.
    pub item_id: ItemId,
    /// Failure.
    pub error: ErrorInfo,
}

/// `item.cancelled`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemCancelledPayload {
    /// Item.
    pub item_id: ItemId,
    /// Reason.
    #[serde(default)]
    pub reason: Option<String>,
}

/// `item.delta`: an incremental piece of streaming text. Producers coalesce
/// tokens into batches; `delta_index` is per-item, 1-based and contiguous.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemDeltaPayload {
    /// Item.
    pub item_id: ItemId,
    /// Per-item delta index.
    pub delta_index: u64,
    /// Text to append (untrusted).
    pub text: String,
}

// ---- runtime -------------------------------------------------------------

/// `runtime.created`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RuntimeCreatedPayload {
    /// Worker assigned at creation, if any.
    #[serde(default)]
    pub worker_id: Option<WorkerId>,
    /// Executor.
    #[serde(default)]
    pub executor_id: Option<ExecutorId>,
}

/// `runtime.started`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeStartedPayload {
    /// Worker running the runtime.
    pub worker_id: WorkerId,
}

/// `runtime.heartbeat`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeHeartbeatPayload {
    /// Worker.
    pub worker_id: WorkerId,
    /// Resource usage.
    #[serde(default)]
    pub resource_usage: Option<ResourceUsage>,
    /// What the runtime is doing.
    #[serde(default)]
    pub current_operation: Option<String>,
}

/// `runtime.stalled`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeStalledPayload {
    /// Last heartbeat seen.
    #[serde(default)]
    pub last_heartbeat_at: Option<DateTime<Utc>>,
}

/// `runtime.recovering`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeRecoveringPayload {
    /// Why recovery started (`"worker_lost"`, `"daemon_restart"`, ...).
    pub reason: String,
}

/// `runtime.restarted`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeRestartedPayload {
    /// Generation that was replaced.
    pub previous_generation: Generation,
    /// Generation now authoritative.
    pub new_generation: Generation,
    /// Replacement worker.
    pub worker_id: WorkerId,
    /// Checkpoint recovery resumed from.
    #[serde(default)]
    pub checkpoint_id: Option<CheckpointId>,
}

// ---- tool ----------------------------------------------------------------

/// `tool.execution.started`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolExecutionStartedPayload {
    /// Execution.
    pub tool_execution_id: ToolExecutionId,
    /// Tool.
    pub tool_id: ToolId,
    /// Redacted summary of the input.
    #[serde(default)]
    pub input_summary: String,
}

/// `tool.execution.output`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolExecutionOutputPayload {
    /// Execution.
    pub tool_execution_id: ToolExecutionId,
    /// Stream.
    pub stream: OutputStream,
    /// Per-execution chunk index (1-based).
    pub chunk_index: u64,
    /// Output text (untrusted).
    pub text: String,
}

/// `tool.execution.completed`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolExecutionCompletedPayload {
    /// Execution.
    pub tool_execution_id: ToolExecutionId,
    /// Duration.
    #[serde(default)]
    pub duration_ms: u64,
    /// Whether output was truncated.
    #[serde(default)]
    pub truncated: bool,
    /// Full output artifact.
    #[serde(default)]
    pub output_artifact_id: Option<ArtifactId>,
}

/// `tool.execution.failed`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolExecutionFailedPayload {
    /// Execution.
    pub tool_execution_id: ToolExecutionId,
    /// Failure.
    pub error: ErrorInfo,
}

// ---- permission ----------------------------------------------------------

/// `permission.requested`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRequestedPayload {
    /// Approval.
    pub approval_id: ApprovalId,
    /// Tool execution waiting.
    #[serde(default)]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Agent asking.
    pub requesting_agent: AgentId,
    /// What will happen if approved.
    pub action_description: String,
    /// Risk.
    pub risk_level: RiskLevel,
    /// Capabilities needed.
    pub requested_permissions: Vec<PermissionCategory>,
    /// Redacted payload summary.
    pub request_payload_summary: String,
    /// Decision rule.
    pub rule: ApprovalRule,
    /// Deadline.
    pub expires_at: DateTime<Utc>,
    /// Snapshot of the approval as created (including the grant scopes the
    /// approver may choose). Lets every client render the full request from
    /// the event alone; absent in events written before it existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Box<ApprovalRequest>>,
}

/// `permission.approved` / `permission.rejected`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionResolvedPayload {
    /// Approval.
    pub approval_id: ApprovalId,
    /// Votes that led to the outcome.
    pub decisions: Vec<ApprovalDecision>,
    /// Snapshot of the approval after the decision; absent in events written
    /// before it existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Box<ApprovalRequest>>,
}

/// `permission.expired`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionExpiredPayload {
    /// Approval.
    pub approval_id: ApprovalId,
    /// When it expired.
    pub expired_at: DateTime<Utc>,
    /// Snapshot of the expired approval; absent in events written before it
    /// existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Box<ApprovalRequest>>,
}

// ---- agent ---------------------------------------------------------------

/// `agent.spawned`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSpawnedPayload {
    /// Execution.
    pub agent_execution_id: AgentExecutionId,
    /// Agent profile.
    pub agent_id: AgentId,
    /// Child session if spawned via delegation.
    #[serde(default)]
    pub child_session_id: Option<SessionId>,
}

/// `agent.delegated`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDelegatedPayload {
    /// Delegation.
    pub delegation_id: DelegationId,
    /// Child session.
    pub child_session_id: SessionId,
    /// Assigned agent.
    pub assigned_agent_id: AgentId,
    /// Task summary.
    pub task_summary: String,
}

/// `agent.started`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStartedPayload {
    /// Execution.
    pub agent_execution_id: AgentExecutionId,
    /// Agent.
    pub agent_id: AgentId,
    /// Delegation, if any.
    #[serde(default)]
    pub delegation_id: Option<DelegationId>,
}

/// `agent.progress`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProgressPayload {
    /// Delegation.
    pub delegation_id: DelegationId,
    /// Progress message (untrusted).
    pub message: String,
    /// Completion percentage, if known (0-100).
    #[serde(default)]
    pub percent: Option<u8>,
    /// Tool calls the child has started so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_count: Option<u64>,
    /// The tool the child just started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<String>,
}

/// `agent.completed`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCompletedPayload {
    /// Delegation.
    pub delegation_id: DelegationId,
    /// Child session.
    pub child_session_id: SessionId,
    /// Result summary (untrusted).
    pub summary: String,
}

/// `agent.failed`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentFailedPayload {
    /// Delegation.
    pub delegation_id: DelegationId,
    /// Child session.
    pub child_session_id: SessionId,
    /// Failure.
    pub error: ErrorInfo,
}

// ---- process -------------------------------------------------------------

/// `process.started`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessStartedPayload {
    /// Process.
    pub process_id: ProcessId,
    /// Program (redacted by the producer).
    pub command: String,
    /// Arguments (redacted by the producer).
    #[serde(default)]
    pub arguments: Vec<String>,
    /// Working directory.
    pub working_directory: String,
    /// OS pid.
    #[serde(default)]
    pub pid: Option<u32>,
}

/// `process.output`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessOutputPayload {
    /// Process.
    pub process_id: ProcessId,
    /// Stream.
    pub stream: OutputStream,
    /// Per-process chunk index (1-based).
    pub chunk_index: u64,
    /// Output text (untrusted).
    pub text: String,
}

/// `process.exited`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessExitedPayload {
    /// Process.
    pub process_id: ProcessId,
    /// Exit code.
    pub exit_code: i32,
}

/// `process.terminated`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessTerminatedPayload {
    /// Process.
    pub process_id: ProcessId,
    /// Signal that ended it, if known.
    #[serde(default)]
    pub signal: Option<i32>,
}

/// `process.failed`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessFailedPayload {
    /// Process.
    pub process_id: ProcessId,
    /// Failure.
    pub error: ErrorInfo,
}

// ---- background work (WP5) ------------------------------------------------

/// `process.backgrounded`: a managed process became **background work** of its
/// session. It outlives the turn that started it and, when it ends, the
/// session is notified (and possibly woken with a new turn).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessBackgroundedPayload {
    /// Process.
    pub process_id: ProcessId,
    /// Tool call that started (or was promoted into) the process.
    #[serde(default)]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Short description (model supplied, untrusted, redacted).
    pub description: String,
    /// `true` when a running foreground call was moved to the background
    /// (`tool.background`, the TUI's Ctrl+B); `false` for
    /// `run_in_background`.
    #[serde(default)]
    pub promoted: bool,
}

/// `monitor.started`: a monitor (a watched command whose output is delivered
/// to the session in batches) started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorStartedPayload {
    /// The watched process (also the monitor's id).
    pub process_id: ProcessId,
    /// Tool call that started it.
    #[serde(default)]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Short description (untrusted, redacted).
    pub description: String,
    /// Command line (redacted).
    pub command: String,
    /// Deadline after start, in milliseconds.
    pub timeout_ms: u64,
    /// Line filter (a regular expression), if any.
    #[serde(default)]
    pub filter: Option<String>,
    /// Whether each delivered batch wakes the session.
    pub wake: bool,
}

/// `monitor.output`: one delivered batch (a burst of stdout lines).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorOutputPayload {
    /// The monitor's process.
    pub process_id: ProcessId,
    /// 1-based index of the batch within the monitor.
    pub batch_index: u64,
    /// Lines in `text`.
    pub line_count: u32,
    /// Lines of the burst cut by the per-event cap (not in `text`).
    #[serde(default)]
    pub truncated_lines: u32,
    /// Redacted output (untrusted).
    pub text: String,
}

/// How a monitor ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorEndReason {
    /// The deadline (`timeout_ms`) passed; the command was stopped.
    Expired,
    /// The command exited with status 0 (its stream ended).
    Exited,
    /// The command exited non-zero, was killed by a signal or failed to run.
    Failed,
    /// Stopped by a client or the model.
    Stopped,
    /// The daemon stopped supervising it (restart); its fate is unknown.
    Lost,
}

impl MonitorEndReason {
    /// Wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::Exited => "exited",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
            Self::Lost => "lost",
        }
    }
}

/// `monitor.ended`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorEndedPayload {
    /// The monitor's process.
    pub process_id: ProcessId,
    /// Why it ended.
    pub reason: MonitorEndReason,
    /// Exit code, when the command exited.
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// Batches delivered before it ended.
    pub events_delivered: u64,
    /// The end notice as delivered to the session.
    pub message: String,
}
