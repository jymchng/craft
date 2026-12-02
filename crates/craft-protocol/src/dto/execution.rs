use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{CaptureLevel, CostUsage, ErrorSummary, TokenUsage, default_schema_version};
use crate::ids::{
    AgentId, ArtifactId, CheckpointId, ExecutionId, ReplayId, RuntimeId, SessionId, WorkerId,
};

wire_enum!(
    /// Why an execution exists (PRD 04 section 3.3).
    ExecutionKind {
        /// The first execution of a session.
        Initial => "initial",
        /// A user-requested continuation.
        Continuation => "continuation",
        /// A retry after a failure; `parent_execution_id` names the failed one.
        Retry => "retry",
        /// An execution created by a replay.
        Replay => "replay",
        /// A branch from an earlier checkpoint or turn.
        Branch => "branch",
    }
);

wire_enum!(
    /// State of an execution. A failed execution stays inspectable even when a
    /// later execution succeeds.
    ExecutionStatus {
        /// Created, not started.
        Created => "created",
        /// Running.
        Running => "running",
        /// Being recovered after a worker or daemon restart.
        Recovering => "recovering",
        /// Finished successfully.
        Completed => "completed",
        /// Finished with an error.
        Failed => "failed",
        /// Stopped before finishing (user interrupt, shutdown, unrecoverable
        /// worker loss). Never reported as `completed`.
        Interrupted => "interrupted",
    }
);

impl ExecutionStatus {
    /// Whether the status is terminal.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Interrupted)
    }
}

/// Aggregate counters of an execution.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExecutionStats {
    /// Turns.
    #[serde(default)]
    pub turn_count: u32,
    /// Provider invocations including retries.
    #[serde(default)]
    pub provider_invocations: u32,
    /// Provider retries (attempts beyond the first).
    #[serde(default)]
    pub provider_retries: u32,
    /// Tool invocations.
    #[serde(default)]
    pub tool_invocations: u32,
    /// Errors recorded.
    #[serde(default)]
    pub error_count: u32,
    /// Token usage, reported where available and otherwise estimated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_usage: Option<TokenUsage>,
    /// Cost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<CostUsage>,
}

/// A logical attempt to perform work within a session. Distinct from the
/// session (the durable container), the runtime (the executing context) and a
/// turn (one interaction cycle).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Execution {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Execution id (`exn_...`).
    pub id: ExecutionId,
    /// Owning session.
    pub session_id: SessionId,
    /// The execution this one retries, continues or branches from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_execution_id: Option<ExecutionId>,
    /// Why the execution exists.
    pub kind: ExecutionKind,
    /// State.
    pub status: ExecutionStatus,
    /// Root agent of the execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Runtime currently or last executing it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<RuntimeId>,
    /// Worker currently or last holding it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<WorkerId>,
    /// Checkpoint a `branch` execution started from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branched_from_checkpoint_id: Option<CheckpointId>,
    /// Replay that created a `replay` execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_id: Option<ReplayId>,
    /// Runtime software version that executed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_version: Option<String>,
    /// Snapshot of the effective configuration, as an artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration_snapshot_id: Option<ArtifactId>,
    /// Capture level in force when the execution ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_level: Option<CaptureLevel>,
    /// Sequence of the first event of the execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_event_sequence: Option<u64>,
    /// Sequence of the newest event so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event_sequence: Option<u64>,
    /// Counters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<ExecutionStats>,
    /// Failure or interruption details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorSummary>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Start time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    /// Completion time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
}
