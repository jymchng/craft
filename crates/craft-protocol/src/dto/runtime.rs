use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{JsonObject, default_schema_version, is_empty_object};
use crate::ids::{CheckpointId, ExecutorId, RuntimeId, SessionId, WorkerId};

wire_enum!(
    /// Lifecycle state of a runtime.
    RuntimeStatus {
        /// Record exists; no worker yet.
        Created => "created",
        /// A worker is starting it.
        Starting => "starting",
        /// Running and heartbeating.
        Running => "running",
        /// Heartbeats stopped; suspected unhealthy.
        Stalled => "stalled",
        /// Recovery in progress.
        Recovering => "recovering",
        /// Stop requested; draining.
        Stopping => "stopping",
        /// Ended normally.
        Terminated => "terminated",
        /// Ended abnormally.
        Failed => "failed",
    }
);

wire_enum!(
    /// Recovery progress of a runtime.
    RecoveryState {
        /// No recovery needed or attempted.
        None => "none",
        /// Recovery scheduled.
        Pending => "pending",
        /// Recovery running.
        InProgress => "in_progress",
        /// Recovery succeeded.
        Succeeded => "succeeded",
        /// Recovery failed; operator action may be required.
        Failed => "failed",
    }
);

/// The execution context currently (or previously) driving a session.
///
/// The `generation` increases whenever the runtime is replaced; events and
/// mutations from a stale generation are rejected server-side (PRD §5.8), and
/// clients can use it to distinguish runtime incarnations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Runtime {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Runtime id (`rtm_...`).
    pub id: RuntimeId,
    /// Session being executed.
    pub session_id: SessionId,
    /// Worker holding ownership.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<WorkerId>,
    /// Executor in use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<ExecutorId>,
    /// State.
    pub status: RuntimeStatus,
    /// Ownership generation (fencing token), starting at 1.
    pub generation: u64,
    /// Last heartbeat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_at: Option<DateTime<Utc>>,
    /// Start time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    /// End time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminated_at: Option<DateTime<Utc>>,
    /// Recovery progress.
    pub recovery_state: RecoveryState,
    /// Latest checkpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_id: Option<CheckpointId>,
    /// Additional metadata.
    #[serde(default, skip_serializing_if = "is_empty_object")]
    pub metadata: JsonObject,
}
