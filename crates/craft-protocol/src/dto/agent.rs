use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{SessionSummary, default_schema_version};
use crate::ids::{AgentId, DelegationId, SessionId};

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
