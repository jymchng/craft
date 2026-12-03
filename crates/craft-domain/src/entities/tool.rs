//! Tools and tool executions (PRD §13).
//!
//! A tool call is not necessarily an operating-system process: it may be an
//! in-process function, an MCP request or an agent delegation. Processes are
//! tracked separately as [`ProcessRecord`](super::ProcessRecord)s.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::artifact::ArtifactRef;
use super::common::{ErrorInfo, Metadata, validate_label};
use super::permission::{PermissionCategory, PolicyEffect, RiskLevel};
use crate::errors::{DomainResult, ValidationError};
use crate::ids::{
    ApprovalId, ExecutionId, ItemId, PolicyId, RuntimeId, SessionId, ToolExecutionId, TurnId,
};
use crate::names::{AgentId, ToolId};
use crate::state::{StateMachine, ToolExecutionStatus};
use crate::trace::{SpanId, TraceId};

/// Tool category (PRD §13.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    /// File operations.
    Filesystem,
    /// Shell commands.
    Shell,
    /// Git operations.
    Git,
    /// Code/text search.
    Search,
    /// Browser automation.
    Browser,
    /// HTTP requests.
    Http,
    /// Provided by an MCP server.
    Mcp,
    /// Agent orchestration.
    Agent,
    /// User-defined.
    Custom,
}

/// How a tool runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionMode {
    /// Runs to completion within the turn.
    Inline,
    /// May outlive the call (e.g. starts a managed process) and report later.
    Background,
}

/// Registry description of a tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDefinition {
    /// Stable identity.
    pub id: ToolId,
    /// Display name.
    pub name: String,
    /// Description shown to the model.
    pub description: String,
    /// Category.
    pub category: ToolCategory,
    /// Version of the tool contract.
    pub version: String,
    /// JSON Schema of the input.
    pub input_schema: serde_json::Value,
    /// JSON Schema of the output.
    #[serde(default)]
    pub output_schema: Option<serde_json::Value>,
    /// Permission categories every invocation needs.
    pub required_permissions: Vec<PermissionCategory>,
    /// Execution mode.
    pub execution_mode: ToolExecutionMode,
    /// Timeout in seconds (> 0).
    pub timeout_secs: u64,
    /// Free-form metadata.
    #[serde(default)]
    pub metadata: Metadata,
}

impl ToolDefinition {
    /// Create a definition with version `"1"`, inline execution and no
    /// required permissions; set the public fields to refine it.
    pub fn new(
        id: ToolId,
        name: impl Into<String>,
        category: ToolCategory,
        input_schema: serde_json::Value,
        timeout_secs: u64,
    ) -> DomainResult<Self> {
        let name = name.into();
        validate_label("name", &name, 128)?;
        if timeout_secs == 0 {
            return Err(ValidationError::new("timeout_secs", "must be > 0").into());
        }
        Ok(Self {
            id,
            name,
            description: String::new(),
            category,
            version: "1".to_owned(),
            input_schema,
            output_schema: None,
            required_permissions: Vec::new(),
            execution_mode: ToolExecutionMode::Inline,
            timeout_secs,
            metadata: Metadata::new(),
        })
    }
}

/// How a tool may be treated by replay (PRD 04 §11.6).
///
/// The policy decides what replay does with a *recorded* tool call. It never
/// authorizes anything by itself: re-execution of a side-effecting tool still
/// needs the replay's explicit side-effect acknowledgement and, for
/// [`ReplayPolicy::ReexecuteWithApproval`], a fresh approval.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(tag = "type", content = "name", rename_all = "snake_case")]
pub enum ReplayPolicy {
    /// Reuse the recorded output; never run the tool again. The safe default.
    #[default]
    ReplayRecordedResult,
    /// Run again, but only because the tool is read-only/deterministic.
    ReexecuteReadOnly,
    /// Run again only after an explicit, fresh approval.
    ReexecuteWithApproval,
    /// Never run again, not even with approval; only the recorded result may
    /// be shown.
    NeverReexecute,
    /// A named custom policy implemented by the replay engine.
    Custom(String),
}

impl ReplayPolicy {
    /// Whether this policy can lead to the tool being executed again.
    #[must_use]
    pub const fn may_reexecute(&self) -> bool {
        matches!(
            self,
            Self::ReexecuteReadOnly | Self::ReexecuteWithApproval | Self::Custom(_)
        )
    }

    /// Whether re-execution can happen **without** a fresh approval.
    #[must_use]
    pub const fn reexecutes_without_approval(&self) -> bool {
        matches!(self, Self::ReexecuteReadOnly)
    }
}

/// How a tool affects the world outside the session (PRD 04 §8.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SideEffectClass {
    /// Reads only; no observable effect.
    PureReadOnly,
    /// No effect and the same input yields the same output.
    Deterministic,
    /// No external effect, but the output may vary (clock, network read); its
    /// result should be recorded so replay can reuse it.
    Recordable,
    /// Changes external state (files, processes, network writes).
    SideEffecting,
    /// Changes external state in a way that cannot be undone.
    Irreversible,
    /// Nothing is known. Treated conservatively everywhere.
    #[default]
    Unknown,
}

impl SideEffectClass {
    /// Every class.
    pub const ALL: [SideEffectClass; 6] = [
        Self::PureReadOnly,
        Self::Deterministic,
        Self::Recordable,
        Self::SideEffecting,
        Self::Irreversible,
        Self::Unknown,
    ];

    /// Whether running the operation may have changed the outside world, or
    /// we cannot rule that out (`Unknown`).
    #[must_use]
    pub const fn may_have_external_effects(self) -> bool {
        matches!(
            self,
            Self::SideEffecting | Self::Irreversible | Self::Unknown
        )
    }

    /// The replay policy applied when none is configured explicitly.
    ///
    /// `Unknown` defaults to replaying the recorded result (PRD 04 §11.6).
    #[must_use]
    pub const fn default_replay_policy(self) -> ReplayPolicy {
        match self {
            Self::PureReadOnly | Self::Deterministic => ReplayPolicy::ReexecuteReadOnly,
            Self::Recordable | Self::Unknown => ReplayPolicy::ReplayRecordedResult,
            Self::SideEffecting => ReplayPolicy::ReexecuteWithApproval,
            Self::Irreversible => ReplayPolicy::NeverReexecute,
        }
    }

    /// Validate that `policy` is acceptable for this class: classes that may
    /// have external effects must never re-execute without approval, and
    /// irreversible tools never re-execute at all.
    pub fn validate_policy(self, policy: &ReplayPolicy) -> Result<(), ValidationError> {
        if self.may_have_external_effects() && policy.reexecutes_without_approval() {
            return Err(ValidationError::new(
                "replay_policy",
                format!("{policy:?} would re-execute a {self:?} tool without approval"),
            ));
        }
        if self == Self::Irreversible && policy.may_reexecute() {
            return Err(ValidationError::new(
                "replay_policy",
                "irreversible tools may only use ReplayRecordedResult or NeverReexecute",
            ));
        }
        Ok(())
    }
}

/// The recorded outcome of evaluating permissions for one tool invocation
/// (PRD 04 §8.2). Contains no secrets: only identifiers and a reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionDecisionRecord {
    /// Effective decision of the policy engine.
    pub effect: PolicyEffect,
    /// Policy that produced it; `None` means the default (`Ask`).
    #[serde(default)]
    pub policy_id: Option<PolicyId>,
    /// Assessed risk, if any.
    #[serde(default)]
    pub risk: Option<RiskLevel>,
    /// Why (safe to show to clients; no secrets).
    #[serde(default)]
    pub reason: Option<String>,
    /// When the evaluation happened.
    pub evaluated_at: DateTime<Utc>,
}

/// One invocation of a tool, independently inspectable.
///
/// This is PRD 04's *ToolInvocation*
/// ([`ToolInvocationId`](crate::ids::ToolInvocationId) is an alias of
/// [`ToolExecutionId`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolExecution {
    /// Identity.
    pub id: ToolExecutionId,
    /// Session.
    pub session_id: SessionId,
    /// Turn.
    pub turn_id: TurnId,
    /// Runtime executing it.
    #[serde(default)]
    pub runtime_id: Option<RuntimeId>,
    /// Tool invoked.
    pub tool_id: ToolId,
    /// Item representing the call in the conversation.
    #[serde(default)]
    pub item_id: Option<ItemId>,
    /// Status.
    pub status: ToolExecutionStatus,
    /// Arguments as requested (untrusted; validated before execution).
    pub input: serde_json::Value,
    /// Failure or denial details.
    #[serde(default)]
    pub error: Option<ErrorInfo>,
    /// Creation (request) time.
    pub requested_at: DateTime<Utc>,
    /// When execution began.
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    /// When it reached a terminal status.
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    /// Logical execution (attempt) this invocation belongs to.
    #[serde(default)]
    pub execution_id: Option<ExecutionId>,
    /// Agent that requested it.
    #[serde(default)]
    pub agent_id: Option<AgentId>,
    /// Invocation that caused this one (nested tool use).
    #[serde(default)]
    pub parent_invocation_id: Option<ToolExecutionId>,
    /// Version of the tool contract that was invoked.
    #[serde(default)]
    pub tool_version: Option<String>,
    /// Side-effect classification. Defaults to [`SideEffectClass::Unknown`].
    #[serde(default)]
    pub side_effect_class: SideEffectClass,
    /// Explicit replay policy; `None` means "use the class default".
    #[serde(default)]
    pub replay_policy: Option<ReplayPolicy>,
    /// Outcome of the permission evaluation.
    #[serde(default)]
    pub permission_decision: Option<PermissionDecisionRecord>,
    /// Approval request that gated this invocation, if any.
    #[serde(default)]
    pub approval_id: Option<ApprovalId>,
    /// Backend that ran it (`"local"`, `"container"`, `"ssh"`, ...).
    #[serde(default)]
    pub execution_backend: Option<String>,
    /// Exit status for process-like tools.
    #[serde(default)]
    pub exit_status: Option<i32>,
    /// Large input stored as an artifact.
    #[serde(default)]
    pub input_artifact: Option<ArtifactRef>,
    /// Output stored as an artifact (the recorded result replay reuses).
    #[serde(default)]
    pub output_artifact: Option<ArtifactRef>,
    /// Trace this invocation belongs to.
    #[serde(default)]
    pub trace_id: Option<TraceId>,
    /// Span of this invocation.
    #[serde(default)]
    pub span_id: Option<SpanId>,
}

impl ToolExecution {
    /// Record a tool request.
    #[must_use]
    pub fn request(
        session_id: SessionId,
        turn_id: TurnId,
        tool_id: ToolId,
        input: serde_json::Value,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            id: ToolExecutionId::new(),
            session_id,
            turn_id,
            runtime_id: None,
            tool_id,
            item_id: None,
            status: ToolExecutionStatus::INITIAL,
            input,
            error: None,
            requested_at: now,
            started_at: None,
            completed_at: None,
            execution_id: None,
            agent_id: None,
            parent_invocation_id: None,
            tool_version: None,
            side_effect_class: SideEffectClass::Unknown,
            replay_policy: None,
            permission_decision: None,
            approval_id: None,
            execution_backend: None,
            exit_status: None,
            input_artifact: None,
            output_artifact: None,
            trace_id: None,
            span_id: None,
        }
    }

    /// The replay policy in force: the explicit one, else the class default
    /// (`Unknown` -> [`ReplayPolicy::ReplayRecordedResult`]).
    #[must_use]
    pub fn effective_replay_policy(&self) -> ReplayPolicy {
        self.replay_policy
            .clone()
            .unwrap_or_else(|| self.side_effect_class.default_replay_policy())
    }

    /// Classify the invocation. A previously configured policy is
    /// re-validated against the new class.
    pub fn classify(&mut self, class: SideEffectClass) -> DomainResult<()> {
        if let Some(policy) = &self.replay_policy {
            class.validate_policy(policy)?;
        }
        self.side_effect_class = class;
        Ok(())
    }

    /// Set an explicit replay policy; rejected when it would let a tool that
    /// may have external effects re-execute without approval.
    pub fn set_replay_policy(&mut self, policy: ReplayPolicy) -> DomainResult<()> {
        self.side_effect_class.validate_policy(&policy)?;
        self.replay_policy = Some(policy);
        Ok(())
    }

    /// Record the permission evaluation (and the approval, if one gates it).
    pub fn record_permission(
        &mut self,
        decision: PermissionDecisionRecord,
        approval_id: Option<ApprovalId>,
    ) {
        self.permission_decision = Some(decision);
        self.approval_id = approval_id;
    }

    /// Whether an outcome has been durably recorded (the invocation
    /// `Completed`). Recovery then reconstructs instead of re-running, and
    /// replay may reuse the recorded result.
    #[must_use]
    pub fn has_recorded_result(&self) -> bool {
        self.status == ToolExecutionStatus::Completed
    }

    fn apply(&mut self, to: ToolExecutionStatus, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(to)?;
        if self.status.is_terminal() {
            self.completed_at = Some(now);
        }
        Ok(())
    }

    /// Park until an approval is decided.
    pub fn await_approval(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ToolExecutionStatus::AwaitingApproval, now)
    }

    /// Begin execution on `runtime`.
    pub fn start(&mut self, runtime: RuntimeId, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ToolExecutionStatus::Running, now)?;
        self.runtime_id = Some(runtime);
        self.started_at = Some(now);
        Ok(())
    }

    /// Finish successfully.
    pub fn complete(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ToolExecutionStatus::Completed, now)
    }

    /// Finish with a failure.
    pub fn fail(&mut self, error: ErrorInfo, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ToolExecutionStatus::Failed, now)?;
        self.error = Some(error);
        Ok(())
    }

    /// Permission was denied by policy or by a rejected/expired approval.
    pub fn deny(&mut self, error: ErrorInfo, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ToolExecutionStatus::Denied, now)?;
        self.error = Some(error);
        Ok(())
    }

    /// Cancel.
    pub fn cancel(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ToolExecutionStatus::Cancelled, now)
    }

    /// Whether recovery may safely re-run this execution without risking a
    /// duplicate side effect: only executions that **never started**.
    /// `Running` executions may have produced side effects and must not be
    /// re-executed automatically; `Completed` executions are never re-run.
    #[must_use]
    pub fn is_safe_to_rerun(&self) -> bool {
        matches!(
            self.status,
            ToolExecutionStatus::Requested | ToolExecutionStatus::AwaitingApproval
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;

    fn exec() -> ToolExecution {
        ToolExecution::request(
            SessionId::new(),
            TurnId::new(),
            ToolId::new("shell.exec").unwrap(),
            serde_json::json!({"cmd": "ls"}),
            test_epoch(),
        )
    }

    #[test]
    fn normal_flow_with_approval() {
        let mut t = exec();
        t.await_approval(test_epoch()).unwrap();
        t.start(RuntimeId::new(), test_epoch()).unwrap();
        assert!(t.started_at.is_some());
        t.complete(test_epoch()).unwrap();
        assert!(t.completed_at.is_some());
        assert!(!t.is_safe_to_rerun());
        assert!(t.start(RuntimeId::new(), test_epoch()).is_err());
    }

    #[test]
    fn denied_never_runs() {
        let mut t = exec();
        t.deny(ErrorInfo::new("permission.denied", "policy"), test_epoch())
            .unwrap();
        assert!(t.start(RuntimeId::new(), test_epoch()).is_err());
        assert!(t.error.is_some());
    }

    #[test]
    fn rerun_safety() {
        let mut t = exec();
        assert!(t.is_safe_to_rerun());
        t.start(RuntimeId::new(), test_epoch()).unwrap();
        assert!(!t.is_safe_to_rerun(), "running tools may have side effects");
        t.fail(ErrorInfo::new("x", "y"), test_epoch()).unwrap();
        assert!(!t.is_safe_to_rerun());
    }

    #[test]
    fn unknown_side_effects_default_to_replaying_the_recorded_result() {
        let t = exec();
        assert_eq!(t.side_effect_class, SideEffectClass::Unknown);
        assert_eq!(
            t.effective_replay_policy(),
            ReplayPolicy::ReplayRecordedResult
        );
        assert_eq!(SideEffectClass::default(), SideEffectClass::Unknown);
        assert_eq!(ReplayPolicy::default(), ReplayPolicy::ReplayRecordedResult);
    }

    #[test]
    fn class_defaults_are_conservative() {
        use SideEffectClass::*;
        assert_eq!(
            PureReadOnly.default_replay_policy(),
            ReplayPolicy::ReexecuteReadOnly
        );
        assert_eq!(
            Deterministic.default_replay_policy(),
            ReplayPolicy::ReexecuteReadOnly
        );
        assert_eq!(
            Recordable.default_replay_policy(),
            ReplayPolicy::ReplayRecordedResult
        );
        assert_eq!(
            SideEffecting.default_replay_policy(),
            ReplayPolicy::ReexecuteWithApproval
        );
        assert_eq!(
            Irreversible.default_replay_policy(),
            ReplayPolicy::NeverReexecute
        );
        // No class default re-executes a possibly side-effecting tool without approval.
        for c in SideEffectClass::ALL {
            assert!(
                c.validate_policy(&c.default_replay_policy()).is_ok(),
                "{c:?}"
            );
            if c.may_have_external_effects() {
                assert!(!c.default_replay_policy().reexecutes_without_approval());
            }
        }
    }

    #[test]
    fn unsafe_policies_are_rejected() {
        let mut t = exec();
        // Unknown class + read-only re-execution would be unsafe.
        assert!(
            t.set_replay_policy(ReplayPolicy::ReexecuteReadOnly)
                .is_err()
        );
        assert!(t.replay_policy.is_none());
        t.set_replay_policy(ReplayPolicy::ReexecuteWithApproval)
            .unwrap();
        // Re-classifying as irreversible conflicts with the stored policy.
        assert!(t.classify(SideEffectClass::Irreversible).is_err());
        assert_eq!(t.side_effect_class, SideEffectClass::Unknown);
        t.classify(SideEffectClass::SideEffecting).unwrap();
        assert_eq!(
            t.effective_replay_policy(),
            ReplayPolicy::ReexecuteWithApproval
        );
        let mut ro = exec();
        ro.classify(SideEffectClass::PureReadOnly).unwrap();
        ro.set_replay_policy(ReplayPolicy::ReexecuteReadOnly)
            .unwrap();
        let mut irr = exec();
        irr.classify(SideEffectClass::Irreversible).unwrap();
        assert!(
            irr.set_replay_policy(ReplayPolicy::ReexecuteWithApproval)
                .is_err()
        );
        irr.set_replay_policy(ReplayPolicy::NeverReexecute).unwrap();
    }

    #[test]
    fn permission_and_artifacts_are_recorded_and_old_records_decode() {
        let mut t = exec();
        let approval = ApprovalId::new();
        t.record_permission(
            PermissionDecisionRecord {
                effect: PolicyEffect::Ask,
                policy_id: None,
                risk: Some(RiskLevel::High),
                reason: Some("no matching policy".into()),
                evaluated_at: test_epoch(),
            },
            Some(approval),
        );
        assert_eq!(t.approval_id, Some(approval));
        let j = serde_json::to_value(&t).unwrap();
        assert_eq!(serde_json::from_value::<ToolExecution>(j).unwrap(), t);
        // A record written before PRD 04 has none of the new fields.
        let old = serde_json::json!({
            "id": t.id, "session_id": t.session_id, "turn_id": t.turn_id,
            "tool_id": "shell.exec", "status": "requested", "input": {},
            "requested_at": "2026-12-01T10:00:00Z"
        });
        let o: ToolExecution = serde_json::from_value(old).unwrap();
        assert_eq!(o.side_effect_class, SideEffectClass::Unknown);
        assert!(o.permission_decision.is_none() && o.output_artifact.is_none());
    }

    #[test]
    fn definition_validation() {
        let mk = |timeout| {
            ToolDefinition::new(
                ToolId::new("fs.read").unwrap(),
                "Read file",
                ToolCategory::Filesystem,
                serde_json::json!({"type": "object"}),
                timeout,
            )
        };
        assert!(mk(0).is_err());
        let d = mk(30).unwrap();
        assert_eq!(d.execution_mode, ToolExecutionMode::Inline);
        assert!(d.required_permissions.is_empty());
    }
}
