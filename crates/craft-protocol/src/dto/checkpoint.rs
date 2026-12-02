use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{ArtifactRef, EntityRef, default_schema_version};
use crate::ids::{CheckpointId, ExecutionId, SessionId, TurnId};

wire_enum!(
    /// What caused a checkpoint (PRD 04 section 10.4).
    CheckpointTrigger {
        /// After a completed turn.
        TurnCompleted => "turn_completed",
        /// After a configured number of durable events.
        EventCount => "event_count",
        /// Before a risky operation.
        BeforeRiskyOperation => "before_risky_operation",
        /// After an important state transition.
        StateTransition => "state_transition",
        /// Before handing an execution to another worker or agent.
        BeforeHandoff => "before_handoff",
        /// Before a worker shuts down.
        BeforeWorkerShutdown => "before_worker_shutdown",
        /// On explicit user request (`checkpoint.create`).
        Explicit => "explicit",
    }
);

wire_enum!(
    /// Classification of an operation that was in flight at checkpoint time
    /// (PRD 04 section 10.5). craft never claims an arbitrary shell process can
    /// be resumed after a restart.
    IncompleteOperationClass {
        /// May be safely retried.
        SafelyRetryable => "safely_retryable",
        /// State can be reconstructed from recorded events.
        Reconstructable => "reconstructable",
        /// A user must decide.
        RequiresIntervention => "requires_intervention",
        /// Cannot be resumed.
        CannotResume => "cannot_resume",
    }
);

/// An operation that was incomplete when the checkpoint was taken.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncompleteOperation {
    /// The operation (tool invocation, provider invocation, process...).
    pub operation: EntityRef,
    /// Recovery classification.
    pub class: IncompleteOperationClass,
    /// Short explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

wire_enum!(
    /// Result of validating a checkpoint's integrity and compatibility.
    CheckpointValidity {
        /// Content hash and schema verified.
        Valid => "valid",
        /// Not verified yet.
        Unverified => "unverified",
        /// Content hash mismatch or unreadable.
        Corrupt => "corrupt",
        /// Readable but its schema or runtime version cannot be restored by this
        /// server.
        Incompatible => "incompatible",
    }
);

/// A versioned snapshot of execution state at a logical point (PRD 04 section
/// 10). Not a substitute for event history: it is a starting point for
/// recovery, branching and replay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Checkpoint id (`chk_...`).
    pub id: CheckpointId,
    /// Session.
    pub session_id: SessionId,
    /// Execution the checkpoint belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Turn the checkpoint was taken in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Latest event sequence covered; recovery replays events after it.
    pub event_sequence: u64,
    /// Transcript position covered (a session event sequence), when it differs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_sequence: Option<u64>,
    /// What caused the checkpoint.
    pub trigger: CheckpointTrigger,
    /// Free-text label (explicit checkpoints).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Version of the checkpoint payload structure, independent of
    /// `schema_version` of this DTO.
    pub payload_schema_version: u32,
    /// Runtime software version that wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_version: Option<String>,
    /// Hash of the checkpoint content, `<algorithm>:<hex>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    /// Integrity and compatibility.
    pub validity: CheckpointValidity,
    /// Stored payload and related artifacts. Content is internal state: reading
    /// it needs `artifact.read`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ArtifactRef>,
    /// Operations in flight and how recovery would treat them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub incomplete_operations: Vec<IncompleteOperation>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
}
