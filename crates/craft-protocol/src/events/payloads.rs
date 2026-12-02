//! Typed payloads for the most important event types.
//!
//! The envelope's `payload` is raw JSON; these structs document and decode the
//! common shapes via [`EventEnvelope::payload_as`](super::EventEnvelope::payload_as).
//! Event types without a struct here carry the payload described in
//! `docs/api/events.md`.

use serde::{Deserialize, Serialize};

use crate::dto::{
    AgentDelegation, ApprovalRequest, Attachment, ExecutionMode, Item, LogChunk, Monitor,
    PermissionMode, Process, Runtime, Session, SessionStatus, Turn,
};
use crate::ids::{ProcessId, ToolExecutionId, UserId};

pub use super::streaming::ItemDeltaPayload;

/// Payload of `session.created`, `session.updated`, `session.archived`,
/// `session.forked` and `session.deleted` (the last carries the final state).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionEventPayload {
    /// The session after the change.
    pub session: Session,
}

/// Payload of `session.status.changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStatusChangedPayload {
    /// Previous status, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<SessionStatus>,
    /// New status.
    pub to: SessionStatus,
    /// Short machine-readable reason, for example `turn_started`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Payload of `session.execution_mode.changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionModeChangedPayload {
    /// Previous mode, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<ExecutionMode>,
    /// New mode.
    pub to: ExecutionMode,
}

/// Payload of `session.permission_mode.changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionModeChangedPayload {
    /// Previous mode.
    pub from: PermissionMode,
    /// New mode.
    pub to: PermissionMode,
    /// User who changed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_by: Option<UserId>,
    /// Optional reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Payload of `session.attached` and `session.detached`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAttachmentPayload {
    /// The attachment that was created or ended.
    pub attachment: Attachment,
}

/// Payload of all `turn.*` events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnEventPayload {
    /// The turn after the change.
    pub turn: Turn,
}

/// Payload of `item.created`, `item.started`, `item.updated`, `item.completed`,
/// `item.failed` and `item.cancelled`. For `item.completed` the item is final
/// and authoritative.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemEventPayload {
    /// The item after the change.
    pub item: Item,
}

/// Payload of all `runtime.*` events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuntimeEventPayload {
    /// The runtime after the change.
    pub runtime: Runtime,
}

/// Payload of all `permission.*` events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionEventPayload {
    /// The approval request after the change (carries the decision, if any).
    pub approval: ApprovalRequest,
}

/// Payload of `agent.*` events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentEventPayload {
    /// The delegation after the change.
    pub delegation: AgentDelegation,
    /// Free-form progress message (for `agent.progress`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Payload of `process.started`, `process.exited`, `process.terminated`,
/// `process.failed`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessEventPayload {
    /// The process after the change.
    pub process: Process,
}

/// Payload of `process.backgrounded`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessBackgroundedPayload {
    /// Process.
    pub process_id: ProcessId,
    /// Tool call that started or was promoted into the process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Short description (untrusted).
    pub description: String,
    /// The call was moved to the background while running (`tool.background`).
    #[serde(default)]
    pub promoted: bool,
}

/// Payload of `monitor.started` and `monitor.ended`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorEventPayload {
    /// The monitor after the change.
    pub monitor: Monitor,
    /// The end notice delivered to the session (`monitor.ended` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Payload of `monitor.output`: one batch (a burst) of stdout lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorOutputPayload {
    /// The monitor's process.
    pub process_id: ProcessId,
    /// 1-based batch index within the monitor.
    pub batch_index: u64,
    /// Lines in `text`.
    pub line_count: u32,
    /// Lines of the burst cut by the per-event cap.
    #[serde(default)]
    pub truncated_lines: u32,
    /// Redacted output (untrusted).
    pub text: String,
}

/// Payload of `process.output`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessOutputPayload {
    /// Process.
    pub process_id: ProcessId,
    /// Output chunk (keyed by byte offset for idempotent application).
    pub chunk: LogChunk,
}

/// Payload of `tool.execution.output`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutputPayload {
    /// Tool execution.
    pub tool_execution_id: ToolExecutionId,
    /// Output chunk.
    pub chunk: LogChunk,
}

/// Payload of `tool.execution.started`, `.completed` and `.failed`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolExecutionPayload {
    /// Tool execution.
    pub tool_execution_id: ToolExecutionId,
    /// Tool name.
    pub tool_name: String,
    /// Redacted summary of the arguments or result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Failure message for `.failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
