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
        /// Running, but the child waits for an approval or for input
        /// (reported by servers that know it; older clients read `unknown`).
        NeedsInput => "needs_input",
        /// Stopped by its wall-clock limit (`timeout_secs`); the child was
        /// cancelled and the parent received a `delegation.timed_out` error.
        TimedOut => "timed_out",
    }
);

/// Live facts about a child for rendering a running agent row
/// (`AgentNode.activity`). Every member is optional so older servers and
/// partial knowledge stay valid.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AgentActivity {
    /// Short label of the delegation (the child's title).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Agent type (profile) of the child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    /// Model override of the child, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Depth below the root session (1 = direct child of a root).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
    /// Run counter of the delegation (1 for the first run, +1 per retry).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<u32>,
    /// Tokens used by the child's turns so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    /// Cost of the child's turns so far, in micro-USD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_micro_usd: Option<u64>,
    /// When the delegated work started running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    /// Last change of the child session (activity clock).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<DateTime<Utc>>,
    /// The child's own Git worktree, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<AgentWorktree>,
    /// Non-terminal delegations of the child (its own children).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_children: Option<u32>,
    /// Tool calls the child has started so far (all its turns).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_count: Option<u64>,
    /// Name of the child's most recent tool call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<String>,
    /// First line of the child's most recent assistant message (untrusted
    /// text, control characters removed, at most 160 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_text: Option<String>,
    /// Tokens of the child **and all its descendants** (roll-up).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_total_tokens: Option<u64>,
    /// Cost of the child and all its descendants, in micro-USD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_cost_micro_usd: Option<u64>,
    /// Number of the child's descendants (children, grandchildren, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub descendants: Option<u32>,
    /// Of those, the ones still working.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_descendants: Option<u32>,
    /// Display colour of the agent definition (`color` front matter).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// When the delegation times out, if it has a wall-clock limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<DateTime<Utc>>,
}

/// Where an agent definition was loaded from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentDefinitionSource {
    /// Compiled into craft (`general-purpose`, `explore`, `plan`).
    Builtin,
    /// The user's directories (`~/.agents/agents`, `~/.claude/agents`).
    User,
    /// The workspace (`.agents/agents`, `.claude/agents`).
    Project,
    /// A source this client does not know.
    #[serde(other)]
    Unknown,
}

/// An agent definition as listed by `agent.definitions.list` (the `/agents`
/// view and the hub's Tab popup). The system prompt itself is not sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDefinitionInfo {
    /// Name (the `subagent_type` / `agent_id` to use).
    pub name: String,
    /// When to use it.
    pub description: String,
    /// Where it was loaded from.
    pub source: AgentDefinitionSource,
    /// File, for user and project definitions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `false` for a project definition of an untrusted workspace (it then
    /// cannot shadow other agents and keeps only read-only tools).
    pub trusted: bool,
    /// Craft tool ids the agent is restricted to; absent = every tool the
    /// session allows; empty = no tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    /// Tools the agent may never use.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disallowed_tools: Vec<String>,
    /// Model id or alias; absent = inherit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Display colour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Most model calls per turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
    /// `permissionMode` as written (recorded, not applied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// The agent works in its own Git worktree by default.
    #[serde(default)]
    pub worktree_isolation: bool,
    /// Skills loaded for the agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// Size of the system prompt in bytes.
    #[serde(default)]
    pub prompt_bytes: u64,
}

/// A problem found while loading agent definitions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDefinitionDiagnostic {
    /// `error`, `warning` or `note`.
    pub severity: String,
    /// Stable code (`invalid_yaml`, `unknown_tool`, `shadow_refused`, ...).
    pub code: String,
    /// File.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Message.
    pub message: String,
}

/// A child's Git worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentWorktree {
    /// Directory.
    pub path: String,
    /// Branch, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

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
    /// Live facts for rendering the child (absent from older servers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<AgentActivity>,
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
