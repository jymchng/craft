//! `agent.*` methods: hierarchical agent orchestration (PRD §14).
//!
//! Every child agent is a genuine durable session; these methods manage the
//! *delegation* relationship on top of ordinary session methods.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dto::{
    AgentDefinitionDiagnostic, AgentDefinitionInfo, AgentNode, ApprovalRequest, DelegationStatus,
    Item, SessionConfig,
};
use crate::events::EventEnvelope;
use crate::ids::{AgentId, DelegationId, SessionId, WorkspaceId};
use crate::pagination::{PageInfo, PageRequest};

/// Params of `agent.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentListParams {
    /// Parent session whose delegations are listed.
    pub session_id: SessionId,
    /// Any of these statuses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status: Vec<DelegationStatus>,
    /// Include delegations of descendants, not just direct children.
    #[serde(default)]
    pub recursive: bool,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `agent.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentListResult {
    /// Delegations with their child session summaries.
    pub items: Vec<AgentNode>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `agent.get`, `agent.cancel` and `agent.inspect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentGetParams {
    /// Delegation.
    pub delegation_id: DelegationId,
}

/// Result of agent methods returning one delegation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentResult {
    /// The delegation and its child session.
    pub agent: AgentNode,
}

/// Params of `agent.spawn`: create a child session and delegate a task to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSpawnParams {
    /// Delegating (parent) session.
    pub parent_session_id: SessionId,
    /// Agent profile for the child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Task description.
    pub task_description: String,
    /// Context passed to the child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_context: Option<Value>,
    /// Expected result shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_contract: Option<Value>,
    /// Child configuration (model, provider, permissions, budget, backend).
    #[serde(default)]
    pub configuration: SessionConfig,
    /// Existing workspace for the child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    /// Give the child an isolated Git worktree.
    #[serde(default)]
    pub new_worktree: bool,
    /// Branch for the new worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Wall-clock limit of the delegation in seconds; on expiry the child is
    /// stopped and the delegation becomes `timed_out`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// Params of `agent.definitions.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AgentDefinitionsListParams {
    /// List what this session's workspace sees (its project definitions
    /// included). Absent: built-in and user definitions only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
}

/// Result of `agent.definitions.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDefinitionsListResult {
    /// The effective definitions, one per name, in name order.
    pub agents: Vec<AgentDefinitionInfo>,
    /// Definitions hidden by a higher-precedence one or refused (an
    /// untrusted project definition trying to replace another).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shadowed: Vec<AgentDefinitionInfo>,
    /// Loader problems (invalid files, unknown tools, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<AgentDefinitionDiagnostic>,
    /// Whether the workspace's project definitions are trusted.
    #[serde(default)]
    pub workspace_trusted: bool,
}

/// Params of `agent.delegate`: a human-initiated delegation, either a new
/// task for an **existing** child session of the parent (`child_session_id`)
/// or, without it, a new child session whose first turn starts at once.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentDelegateParams {
    /// Delegating (parent) session.
    pub parent_session_id: SessionId,
    /// Existing child session; absent to create a new child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_session_id: Option<SessionId>,
    /// Agent profile of a new child (ignored for an existing child).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Task description.
    pub task_description: String,
    /// Context passed to the child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_context: Option<Value>,
    /// Expected result shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_contract: Option<Value>,
    /// When `true`, the parent's agent is resumed with the result (a new
    /// parent turn) once the child finishes; otherwise the parent only gets
    /// the `agent.completed` / `agent.failed` event.
    #[serde(default)]
    pub resume_parent: bool,
    /// Wall-clock limit of the delegation in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// Result of `agent.inspect`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentInspectResult {
    /// The delegation and its child session.
    pub agent: AgentNode,
    /// Recent items of the child session.
    #[serde(default)]
    pub recent_items: Vec<Item>,
    /// Recent events of the child session.
    #[serde(default)]
    pub recent_events: Vec<EventEnvelope>,
    /// Approvals the child is waiting on.
    #[serde(default)]
    pub pending_approvals: Vec<ApprovalRequest>,
}
