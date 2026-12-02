//! Typed payloads of the execution, message, provider, permission, worker,
//! checkpoint and replay events (PRD 04 section 4).
//!
//! Like the other payload types these are typed views over
//! [`EventEnvelope::payload`](super::EventEnvelope::payload) (decode with
//! [`EventEnvelope::payload_as`](super::EventEnvelope::payload_as)). Payloads
//! are sanitized and never contain raw provider payloads or credentials; large
//! content is an [`ArtifactRef`].

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::dto::{
    ArtifactRef, Checkpoint, Divergence, ErrorSummary, Execution, ExecutionStatus,
    PermissionCategory, PermissionDecisionSummary, ProviderInvocation, ReplayManifest,
    TranscriptEntry,
};
use crate::ids::{
    ApprovalId, ExecutionId, ProviderInvocationId, ReplayId, RuntimeId, ToolExecutionId,
    ToolInvocationId, WorkerId,
};

/// Payload of all `execution.*` events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutionEventPayload {
    /// The execution after the change.
    pub execution: Execution,
    /// Previous status, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<ExecutionStatus>,
    /// Related execution: the failed execution for `execution.retried`, the
    /// source for `execution.branched`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_execution_id: Option<ExecutionId>,
    /// Short machine-readable reason, for example `worker_lost`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Payload of `message.created`, `message.updated`, `message.finalized` and
/// `message.redacted`. `message.finalized` carries the authoritative entry;
/// clients replace any streamed partial content with it.
///
/// `message.updated` with [`snapshot`](Self::snapshot) set is the durable
/// **"a newer snapshot is stored"** notice of a streaming message: the server
/// persisted the content produced so far (the item row), and `entry` is sent
/// **without `content`** (`partial: true`). The text itself is not repeated
/// in the event log: a client that needs it (it lost live `stream.notify`
/// updates, or joined late) fetches the item (`item.get`) or the transcript
/// entry; a client whose live text is already at or beyond
/// `snapshot.text_bytes` needs nothing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageEventPayload {
    /// The entry after the change.
    pub entry: TranscriptEntry,
    /// Present on the snapshot notice (see above); absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<MessageSnapshotInfo>,
}

/// What a persisted streaming snapshot covers (`message.updated`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageSnapshotInfo {
    /// The snapshot includes every live `item.delta` update of the item up to
    /// and including this `stream_seq`.
    pub through_stream_seq: u64,
    /// Length of the stored text in bytes: the `offset` at which the next
    /// delta after the snapshot applies.
    pub text_bytes: u64,
}

/// Payload of `provider.invocation.started`, `.completed`, `.failed` and
/// `.cancelled`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderInvocationEventPayload {
    /// The invocation after the change (raw payload references omitted).
    pub invocation: ProviderInvocation,
}

/// Payload of `provider.request.prepared`, `provider.request.sent` and
/// `provider.first_token`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderProgressPayload {
    /// Invocation (attempt).
    pub invocation_id: ProviderInvocationId,
    /// Provider.
    pub provider: String,
    /// Model.
    pub model: String,
    /// 1-based attempt number.
    #[serde(default = "default_attempt")]
    pub attempt: u32,
    /// Normalized request, for `provider.request.prepared`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<ArtifactRef>,
    /// Time from sending the request to the first token, for
    /// `provider.first_token`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_to_first_token_ms: Option<u64>,
}

fn default_attempt() -> u32 {
    1
}

/// Payload of `provider.retry.scheduled`: the failed attempt stays recorded and
/// the retry will be a new invocation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderRetryScheduledPayload {
    /// The attempt that failed.
    pub invocation_id: ProviderInvocationId,
    /// Attempt number the retry will have.
    pub next_attempt: u32,
    /// Backoff before the retry.
    pub backoff_ms: u64,
    /// Why the attempt is retried.
    pub reason: String,
    /// Retry policy that applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_policy: Option<String>,
    /// Provider response or transport error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorSummary>,
}

/// Payload of `permission.evaluated`.
///
/// `tool_invocation_id` and `tool_name` are optional (protocol 1 additive
/// change): an evaluation is not always tied to a recorded tool execution,
/// and the server never invents an identifier that would not resolve with
/// `tool_invocation.get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionEvaluatedPayload {
    /// Tool invocation the evaluation was for, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_invocation_id: Option<ToolInvocationId>,
    /// The tool execution behind the invocation, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Tool name, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Category evaluated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<PermissionCategory>,
    /// Decision and why.
    pub decision: PermissionDecisionSummary,
    /// Whether an approval request follows.
    #[serde(default)]
    pub requires_approval: bool,
    /// Approval requested because of the evaluation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<ApprovalId>,
}

/// A worker lease (execution-plane ownership of an execution).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseInfo {
    /// Lease generation (fencing token); stale generations are rejected.
    pub generation: u64,
    /// When the lease was acquired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acquired_at: Option<DateTime<Utc>>,
    /// When it was last renewed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renewed_at: Option<DateTime<Utc>>,
    /// When it expires unless renewed.
    pub expires_at: DateTime<Utc>,
}

/// Payload of all `worker.*` events. Workers never own durable session state;
/// the events describe leases the control plane grants and revokes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerEventPayload {
    /// Worker.
    pub worker_id: WorkerId,
    /// Execution the worker was assigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Runtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<RuntimeId>,
    /// Lease, for lease events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease: Option<LeaseInfo>,
    /// Short machine-readable reason, for example `heartbeat_timeout`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Payload of `checkpoint.created` and `checkpoint.restored`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckpointEventPayload {
    /// The checkpoint.
    pub checkpoint: Checkpoint,
    /// For `checkpoint.restored`: the execution the state was restored into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_into_execution_id: Option<ExecutionId>,
}

/// Payload of `replay.created`, `replay.started`, `replay.completed` and
/// `replay.failed`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayEventPayload {
    /// The manifest after the change.
    pub replay: ReplayManifest,
}

/// Payload of `replay.diverged`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayDivergedPayload {
    /// Replay.
    pub replay_id: ReplayId,
    /// The divergence.
    pub divergence: Divergence,
}
