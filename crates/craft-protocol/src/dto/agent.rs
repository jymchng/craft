use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{SessionSummary, default_schema_version};
use crate::ids::{AgentId, ArtifactId, DelegationId, SessionId};

wire_enum!(
    /// State of a delegation.
    DelegationStatus {
        /// Accepted, child not started.
        Pending => "pending",
        /// Child is working.
        Running => "running",
        /// Child finished successfully.
        Completed => "completed",
        /// Child failed.
        Failed => "failed",
        /// Cancelled by the parent or a client.
        Cancelled => "cancelled",
    }
);

/// A task delegated from a parent session to a child session (PRD §14.2).
/// Every child is a genuine durable session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentDelegation {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Delegation id (`dlg_...`).
    pub id: DelegationId,
    /// Delegating session.
    pub parent_session_id: SessionId,
    /// Child session executing the task (absent until created).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_session_id: Option<SessionId>,
    /// Agent profile assigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned_agent_id: Option<AgentId>,
    /// Task description.
    pub task_description: String,
    /// Context passed to the child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_context: Option<Value>,
    /// Expected shape of the result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_contract: Option<Value>,
    /// State.
    pub status: DelegationStatus,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Completion time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    /// How the result reaches the parent (absent from older servers: treat
    /// as `notify`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<ResultDelivery>,
    /// The child's result once the delegation is completed, failed or
    /// cancelled. All text in it is untrusted child output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<DelegationResult>,
}

wire_enum!(
    /// How a delegation's result reaches the parent session.
    ResultDelivery {
        /// Only the `agent.completed` / `agent.failed` event on the parent.
        Notify => "notify",
        /// The event plus a new parent turn whose input is the result.
        WakeParent => "wake_parent",
        /// The delegating tool call waits inside the parent's turn; the parent
        /// is woken only if that turn ended before the result arrived.
        AwaitInTurn => "await_in_turn",
    }
);

/// Result of a finished delegation (`AgentDelegation.result`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DelegationResult {
    /// Summary: the child's final message, or the failure reason.
    pub summary: String,
    /// Structured result validated against the output contract's schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured: Option<Value>,
    /// Artifacts produced by the child (diffs, reports).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_ids: Vec<ArtifactId>,
    /// Why the delegation failed or was cancelled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<super::ErrorSummary>,
}

/// A delegation together with its child session summary (`agent.list`,
/// `agent.get`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentNode {
    /// The delegation.
    pub delegation: AgentDelegation,
    /// The child session, when it exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionSummary>,
}

/// A node of the session tree (PRD §14.5). `children` is bounded by the
/// requested `max_depth`; `has_more_children` is set when a node was cut off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionTreeNode {
    /// The session at this node.
    pub session: SessionSummary,
    /// The delegation that created it, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation: Option<AgentDelegation>,
    /// Child nodes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<SessionTreeNode>,
    /// True when children exist beyond the requested depth.
    #[serde(default)]
    pub has_more_children: bool,
}
