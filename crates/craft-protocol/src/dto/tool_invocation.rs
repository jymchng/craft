use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    ApprovalStatus, ArtifactRef, CaptureLevel, DecisionKind, ErrorSummary, RiskLevel,
    default_schema_version,
};
use crate::ids::{
    AgentId, ApprovalId, ExecutionId, PolicyId, SessionId, SpanId, ToolExecutionId,
    ToolInvocationId, TraceId, TurnId, UserId,
};

wire_enum!(
    /// State of a tool invocation.
    ToolInvocationStatus {
        /// Waiting for a permission decision.
        AwaitingPermission => "awaiting_permission",
        /// Running (including long-running tools).
        Running => "running",
        /// Finished successfully.
        Completed => "completed",
        /// Finished with an error.
        Failed => "failed",
        /// Cancelled.
        Cancelled => "cancelled",
        /// Denied by policy or by an approver; never executed.
        Denied => "denied",
    }
);

wire_enum!(
    /// What replaying a tool invocation may do (PRD 04 section 11.6). Unknown
    /// side-effect behaviour defaults to `replay_recorded_result`.
    ReplayPolicy {
        /// Reuse the recorded output; never execute again.
        ReplayRecordedResult => "replay_recorded_result",
        /// Re-execute; the tool is read-only.
        ReexecuteReadOnly => "reexecute_read_only",
        /// Re-execute only after explicit approval of that invocation.
        ReexecuteWithApproval => "reexecute_with_approval",
        /// Never re-execute.
        NeverReexecute => "never_reexecute",
        /// Behaviour defined by the tool; see `replay_policy_detail`.
        Custom => "custom",
    }
);

impl ReplayPolicy {
    /// Whether replay under this policy may execute the tool again.
    /// `Unknown` is treated as not re-executable (fail closed).
    #[must_use]
    pub const fn may_reexecute(self) -> bool {
        matches!(
            self,
            Self::ReexecuteReadOnly | Self::ReexecuteWithApproval | Self::Custom
        )
    }
}

wire_enum!(
    /// Classification of a tool's external effects (PRD 04 section 8.3).
    SideEffectClass {
        /// Pure or read-only.
        ReadOnly => "read_only",
        /// Deterministic for identical inputs.
        Deterministic => "deterministic",
        /// Output can be recorded and replayed.
        Recordable => "recordable",
        /// Changes external state.
        SideEffecting => "side_effecting",
        /// Changes that cannot be undone.
        Irreversible => "irreversible",
        /// Not classified; treated like `side_effecting` for replay.
        UnknownEffects => "unknown_effects",
    }
);

wire_enum!(
    /// Outcome of a permission evaluation.
    PermissionOutcome {
        /// Allowed by policy.
        Allowed => "allowed",
        /// Denied by policy.
        Denied => "denied",
        /// An approval is required.
        ApprovalRequired => "approval_required",
    }
);

/// Why a tool was allowed or denied (PRD 04 section 8.2). Never contains
/// credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionDecisionSummary {
    /// Outcome of the policy evaluation.
    pub outcome: PermissionOutcome,
    /// Policy rule that decided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_id: Option<PolicyId>,
    /// Human-readable policy or rule name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_name: Option<String>,
    /// Assessed risk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<RiskLevel>,
    /// Denial or escalation reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When the policy was evaluated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluated_at: Option<DateTime<Utc>>,
}

/// Reference to an approval related to an invocation, with its outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRef {
    /// Approval id (`apr_...`).
    pub approval_id: ApprovalId,
    /// State of the approval.
    pub status: ApprovalStatus,
    /// Decision, once made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<DecisionKind>,
    /// Approver.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<UserId>,
    /// Decision time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<DateTime<Utc>>,
}

/// One execution of a tool (PRD 04 sections 3.8 and 8). Supports synchronous and
/// long-running tools.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInvocation {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Invocation id (`tli_...`).
    pub id: ToolInvocationId,
    /// Owning session.
    pub session_id: SessionId,
    /// Execution.
    pub execution_id: ExecutionId,
    /// Turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Agent that invoked the tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Invocation that caused this one (nested tool calls).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_invocation_id: Option<ToolInvocationId>,
    /// Correlation with `tool.execution.*` events and permission requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Stable tool name.
    pub tool_name: String,
    /// Tool identifier when it differs from the name (for example an MCP tool).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<String>,
    /// Tool version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_version: Option<String>,
    /// State.
    pub status: ToolInvocationStatus,
    /// Sanitized, bounded input summary or the input itself when small and
    /// captured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
    /// Full input in artifact storage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_ref: Option<ArtifactRef>,
    /// Sanitized, bounded output summary or the output itself when small and
    /// captured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
    /// Full output in artifact storage; fetch bounded ranges with
    /// `artifact.read`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_ref: Option<ArtifactRef>,
    /// Further artifacts produced.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ArtifactRef>,
    /// Start time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    /// End time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    /// Duration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Exit status, for process-like tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    /// Error details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorSummary>,
    /// Why the tool was allowed or denied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<PermissionDecisionSummary>,
    /// Approvals involved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvals: Vec<ApprovalRef>,
    /// Execution backend that ran the tool (executor id or alias).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_backend: Option<String>,
    /// External effects of the tool.
    #[serde(default = "default_effects")]
    pub side_effect_class: SideEffectClass,
    /// Replay behaviour.
    #[serde(default = "default_replay_policy")]
    pub replay_policy: ReplayPolicy,
    /// Explanation when `replay_policy` is `custom`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_policy_detail: Option<String>,
    /// Capture level under which the record was written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_level: Option<CaptureLevel>,
    /// Trace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<TraceId>,
    /// Span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_id: Option<SpanId>,
}

fn default_effects() -> SideEffectClass {
    SideEffectClass::UnknownEffects
}

fn default_replay_policy() -> ReplayPolicy {
    ReplayPolicy::ReplayRecordedResult
}
