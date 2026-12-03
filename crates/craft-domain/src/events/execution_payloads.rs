//! Payloads of the PRD 04 event families: `execution.*`, `message.*`,
//! `provider.*`, `worker.*`, `checkpoint.*`, `replay.*`, `permission.evaluated`
//! and `tool.execution.cancelled`.
//!
//! Re-exported from [`super::payloads`]; the evolution rules stated there
//! apply unchanged (additive-optional within a version; no secrets; text that
//! originates outside the platform is untrusted).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::entities::{
    ArtifactRef, DivergenceKind, ErrorInfo, ExecutionKind, FinishReason, ItemKind,
    PermissionCategory, PolicyEffect, ProviderUsage, ReplayMode, RetryReason, RiskLevel,
    TranscriptEntryKind,
};
use crate::ids::{
    AgentExecutionId, CheckpointId, ExecutionId, ItemId, PolicyId, ProviderInvocationId,
    RedactionId, ReplayId, RuntimeId, ToolExecutionId, TurnId, WorkerId,
};
use crate::names::{AgentId, ModelId, ProviderId};
use crate::sequence::{Generation, Sequence};

// ---- execution -------------------------------------------------------------

/// `execution.created`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionCreatedPayload {
    /// New execution.
    pub execution_id: ExecutionId,
    /// Why it exists.
    pub kind: ExecutionKind,
    /// Execution it continues, retries, replays or branches from.
    #[serde(default)]
    pub parent_execution_id: Option<ExecutionId>,
    /// Craft version executing it.
    pub runtime_version: String,
}

/// `execution.started`, `execution.completed`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionRefPayload {
    /// Execution.
    pub execution_id: ExecutionId,
}

/// `execution.failed`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionFailedPayload {
    /// Execution.
    pub execution_id: ExecutionId,
    /// Failure.
    pub error: ErrorInfo,
}

/// `execution.interrupted`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionInterruptedPayload {
    /// Execution.
    pub execution_id: ExecutionId,
    /// Why (`"worker_lost"`, `"user_interrupt"`, `"daemon_restart"`, ...).
    #[serde(default)]
    pub reason: Option<String>,
}

/// `execution.retried`: emitted on the **new** (retry) execution's session
/// when it is created from a failed one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionRetriedPayload {
    /// The new execution.
    pub execution_id: ExecutionId,
    /// The failed execution being retried.
    pub previous_execution_id: ExecutionId,
    /// Retry reason.
    #[serde(default)]
    pub reason: Option<String>,
}

/// `execution.recovered`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionRecoveredPayload {
    /// Execution.
    pub execution_id: ExecutionId,
    /// Checkpoint recovery resumed from.
    #[serde(default)]
    pub checkpoint_id: Option<CheckpointId>,
    /// Number of incomplete operations classified as needing intervention.
    #[serde(default)]
    pub operations_requiring_intervention: u32,
}

/// `execution.branched`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionBranchedPayload {
    /// The new (branch) execution.
    pub execution_id: ExecutionId,
    /// Execution it branched from.
    pub source_execution_id: ExecutionId,
    /// Checkpoint it starts from.
    #[serde(default)]
    pub source_checkpoint_id: Option<CheckpointId>,
    /// Source event sequence it starts after.
    #[serde(default)]
    pub source_sequence: Option<Sequence>,
}

// ---- message (transcript projection of items) --------------------------------

/// `message.created`
///
/// A transcript entry became visible. `message_id` **is** the item id
/// (ADR 0010). Content travels in `item.*` events; this event carries only
/// identity, classification and execution association.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageCreatedPayload {
    /// Message (item) id.
    pub message_id: ItemId,
    /// Item kind.
    pub kind: ItemKind,
    /// Renderer classification.
    pub entry_kind: TranscriptEntryKind,
    /// Turn.
    pub turn_id: TurnId,
    /// Execution.
    #[serde(default)]
    pub execution_id: Option<ExecutionId>,
    /// Agent that authored it.
    #[serde(default)]
    pub agent_id: Option<AgentId>,
}

/// `message.updated`
///
/// A *persisted* snapshot of partially streamed content, written according to
/// the [`PartialStreamPolicy`](crate::entities::PartialStreamPolicy). Never
/// emitted per token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageUpdatedPayload {
    /// Message (item) id.
    pub message_id: ItemId,
    /// Index of the last stream delta folded into the snapshot.
    pub through_delta_index: u64,
    /// Characters in the snapshot.
    #[serde(default)]
    pub chars: u64,
}

/// `message.finalized`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageFinalizedPayload {
    /// Message (item) id.
    pub message_id: ItemId,
    /// Final content stored as an artifact (large messages).
    #[serde(default)]
    pub content_artifact: Option<ArtifactRef>,
}

/// `message.redacted`
///
/// **Authoritative** (no `item.*` equivalent): the content of `message_id` was
/// withdrawn through the referenced [`RedactionRecord`](crate::entities::RedactionRecord).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageRedactedPayload {
    /// Message (item) id.
    pub message_id: ItemId,
    /// Redaction record.
    pub redaction_id: RedactionId,
}

// ---- provider ----------------------------------------------------------------

/// `provider.invocation.started`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInvocationStartedPayload {
    /// This attempt.
    pub invocation_id: ProviderInvocationId,
    /// Execution.
    pub execution_id: ExecutionId,
    /// Provider.
    pub provider_id: ProviderId,
    /// Model.
    pub model_id: ModelId,
    /// 1-based attempt number.
    pub attempt: u32,
    /// First attempt of this logical request (absent for attempt 1).
    #[serde(default)]
    pub original_invocation_id: Option<ProviderInvocationId>,
}

/// `provider.invocation.completed`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInvocationCompletedPayload {
    /// Attempt.
    pub invocation_id: ProviderInvocationId,
    /// Why the response ended.
    pub finish_reason: FinishReason,
    /// Reported and/or estimated usage.
    #[serde(default)]
    pub usage: ProviderUsage,
    /// Total latency.
    #[serde(default)]
    pub latency_ms: u64,
    /// Time to first token, if streamed.
    #[serde(default)]
    pub time_to_first_token_ms: Option<u64>,
}

/// `provider.invocation.failed`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInvocationFailedPayload {
    /// Attempt.
    pub invocation_id: ProviderInvocationId,
    /// Failure.
    pub error: ErrorInfo,
    /// HTTP status, if any.
    #[serde(default)]
    pub http_status: Option<u16>,
    /// Attempt number.
    pub attempt: u32,
}

/// `provider.invocation.cancelled`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInvocationCancelledPayload {
    /// Attempt.
    pub invocation_id: ProviderInvocationId,
    /// Why.
    #[serde(default)]
    pub reason: Option<String>,
}

/// `provider.request.prepared`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRequestPreparedPayload {
    /// Attempt.
    pub invocation_id: ProviderInvocationId,
    /// Normalized request, when captured under the active capture policy.
    #[serde(default)]
    pub normalized_request: Option<ArtifactRef>,
    /// Number of messages in the request.
    #[serde(default)]
    pub message_count: u32,
    /// Number of tool definitions offered.
    #[serde(default)]
    pub tool_count: u32,
}

/// `provider.request.sent`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRequestSentPayload {
    /// Attempt.
    pub invocation_id: ProviderInvocationId,
    /// Stable endpoint identifier (never a URL containing credentials).
    #[serde(default)]
    pub endpoint_id: Option<String>,
}

/// `provider.first_token`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderFirstTokenPayload {
    /// Attempt.
    pub invocation_id: ProviderInvocationId,
    /// Time from request sent to first token.
    pub time_to_first_token_ms: u64,
}

/// `provider.retry.scheduled`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRetryScheduledPayload {
    /// The failed attempt.
    pub failed_invocation_id: ProviderInvocationId,
    /// First attempt of this logical request.
    pub original_invocation_id: ProviderInvocationId,
    /// Attempt number that will be made next.
    pub next_attempt: u32,
    /// Why.
    pub reason: RetryReason,
    /// Retry policy name.
    pub policy: String,
    /// Delay before the next attempt.
    pub backoff_ms: u64,
}

// ---- tool / permission ---------------------------------------------------------

/// `tool.execution.cancelled`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolExecutionCancelledPayload {
    /// Execution.
    pub tool_execution_id: ToolExecutionId,
    /// Why.
    #[serde(default)]
    pub reason: Option<String>,
}

/// `permission.evaluated`: the policy engine's decision for one action.
///
/// Records *why* something was allowed, denied or sent for approval. Contains
/// identifiers and a reason only: no command lines, paths, arguments or any
/// credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionEvaluatedPayload {
    /// Tool invocation being gated.
    #[serde(default)]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Capability category evaluated.
    pub category: PermissionCategory,
    /// Resulting decision.
    pub decision: PolicyEffect,
    /// Policy that produced it; `None` means the default (`Ask`).
    #[serde(default)]
    pub policy_id: Option<PolicyId>,
    /// Assessed risk.
    #[serde(default)]
    pub risk: Option<RiskLevel>,
    /// Safe-to-show reason.
    #[serde(default)]
    pub reason: Option<String>,
    /// Whether an approval request follows.
    #[serde(default)]
    pub requires_approval: bool,
}

// ---- worker --------------------------------------------------------------------

/// `worker.assigned`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerAssignedPayload {
    /// Worker.
    pub worker_id: WorkerId,
    /// Runtime assigned.
    pub runtime_id: RuntimeId,
    /// Runtime generation (fencing).
    pub generation: Generation,
}

/// `worker.lease.acquired`, `worker.lease.renewed`, `worker.lease.expired`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerLeasePayload {
    /// Worker holding (or that held) the lease.
    pub worker_id: WorkerId,
    /// Runtime.
    pub runtime_id: RuntimeId,
    /// Generation of the fencing token.
    pub generation: Generation,
    /// Instant the lease stops being valid.
    pub expires_at: DateTime<Utc>,
}

/// `worker.lost`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerLostPayload {
    /// Worker.
    pub worker_id: WorkerId,
    /// Runtime that was affected, if any.
    #[serde(default)]
    pub runtime_id: Option<RuntimeId>,
    /// Last heartbeat seen.
    #[serde(default)]
    pub last_heartbeat_at: Option<DateTime<Utc>>,
    /// Why it is considered lost.
    #[serde(default)]
    pub reason: Option<String>,
}

/// `worker.recovered`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerRecoveredPayload {
    /// Worker.
    pub worker_id: WorkerId,
    /// Runtime the worker resumed serving, if any.
    #[serde(default)]
    pub runtime_id: Option<RuntimeId>,
}

// ---- checkpoint ----------------------------------------------------------------

/// `checkpoint.created`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointCreatedPayload {
    /// Checkpoint.
    pub checkpoint_id: CheckpointId,
    /// Exact event sequence it reflects.
    pub event_sequence: Sequence,
    /// SHA-256 content hash of the sealed payload.
    #[serde(default)]
    pub content_hash: Option<String>,
    /// Execution.
    #[serde(default)]
    pub execution_id: Option<ExecutionId>,
}

/// `checkpoint.restored`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointRestoredPayload {
    /// Checkpoint.
    pub checkpoint_id: CheckpointId,
    /// Sequence replay continues after.
    pub event_sequence: Sequence,
    /// Execution restored.
    #[serde(default)]
    pub execution_id: Option<ExecutionId>,
    /// Agent execution restored, when the checkpoint was for a child agent.
    #[serde(default)]
    pub agent_execution_id: Option<AgentExecutionId>,
}

// ---- replay --------------------------------------------------------------------

/// `replay.created`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayCreatedPayload {
    /// Replay.
    pub replay_id: ReplayId,
    /// Mode.
    pub mode: ReplayMode,
    /// Execution being replayed.
    pub source_execution_id: ExecutionId,
    /// Last source sequence included.
    pub source_event_sequence: Sequence,
    /// Whether the mode may cause external side effects.
    pub may_cause_external_side_effects: bool,
}

/// `replay.started`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayStartedPayload {
    /// Replay.
    pub replay_id: ReplayId,
    /// Execution holding the replay's own history.
    #[serde(default)]
    pub target_execution_id: Option<ExecutionId>,
}

/// `replay.completed`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayCompletedPayload {
    /// Replay.
    pub replay_id: ReplayId,
    /// Divergences found.
    #[serde(default)]
    pub divergence_count: u32,
}

/// `replay.failed`. Cancellation uses error code `replay.cancelled`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayFailedPayload {
    /// Replay.
    pub replay_id: ReplayId,
    /// Failure.
    pub error: ErrorInfo,
}

/// `replay.diverged`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayDivergedPayload {
    /// Replay.
    pub replay_id: ReplayId,
    /// What differs.
    pub kind: DivergenceKind,
    /// Position in the original history.
    #[serde(default)]
    pub source_sequence: Option<Sequence>,
    /// Position in the replayed history.
    #[serde(default)]
    pub replay_sequence: Option<Sequence>,
    /// Short description (no content).
    pub description: String,
    /// The full structured divergence (index, both sides, links to the
    /// provider invocation / tool invocation / item). Absent in events
    /// written before replay detection recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divergence: Option<Box<crate::entities::Divergence>>,
}
