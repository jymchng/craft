//! Agents and hierarchical delegation (PRD §14).
//!
//! * An [`AgentDefinition`] is a reusable profile (instructions, defaults,
//!   allowed tools). It is configuration, not a running thing.
//! * An [`AgentExecution`] records one agent run inside a session/turn.
//! * An [`AgentDelegation`] links a parent session to a **real, durable child
//!   session** that carries out a delegated task. A child agent is never just
//!   another message in the parent conversation.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::common::validate_label;
use super::provider::ReasoningEffort;
use crate::errors::{DomainResult, ValidationError};
use crate::ids::{AgentExecutionId, ArtifactId, DelegationId, ItemId, SessionId, TurnId};
use crate::names::{AgentId, ModelId, ProviderId, SkillId, ToolId};
use crate::state::{DelegationStatus, StateMachine};

/// A reusable agent profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDefinition {
    /// Stable name.
    pub id: AgentId,
    /// Display name.
    pub display_name: String,
    /// Short description (shown to parent agents choosing a delegate).
    pub description: String,
    /// System instructions.
    pub instructions: String,
    /// Default model.
    #[serde(default)]
    pub default_model: Option<ModelId>,
    /// Default provider.
    #[serde(default)]
    pub default_provider: Option<ProviderId>,
    /// Tools this agent may use (empty = inherit session policy).
    #[serde(default)]
    pub allowed_tools: Vec<ToolId>,
    /// Skills this agent loads.
    #[serde(default)]
    pub skills: Vec<SkillId>,
    /// Whether the agent may delegate further.
    #[serde(default)]
    pub can_delegate: bool,
    /// `allowed_tools` is an exact allow-list even when empty (the
    /// definition declared `tools` and none of them maps to a Craft tool: the
    /// agent gets **no** tools, never every tool).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tools_restricted: bool,
    /// Tools this agent may never use (`disallowedTools`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disallowed_tools: Vec<ToolId>,
    /// Reasoning effort preference (`effort`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Display colour (`color`; one of the eight documented names).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Most model calls per turn (`maxTurns`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
    /// `permissionMode` as written (recorded, not applied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// The child gets its own Git worktree by default (`isolation: worktree`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub worktree_isolation: bool,
}

impl AgentDefinition {
    /// Create a definition, validating text fields.
    pub fn new(
        id: AgentId,
        display_name: impl Into<String>,
        description: impl Into<String>,
        instructions: impl Into<String>,
    ) -> DomainResult<Self> {
        let display_name = display_name.into();
        validate_label("display_name", &display_name, 128)?;
        Ok(Self {
            id,
            display_name,
            description: description.into(),
            instructions: instructions.into(),
            default_model: None,
            default_provider: None,
            allowed_tools: Vec::new(),
            skills: Vec::new(),
            can_delegate: false,
            tools_restricted: false,
            disallowed_tools: Vec::new(),
            reasoning_effort: None,
            color: None,
            max_turns: None,
            permission_mode: None,
            worktree_isolation: false,
        })
    }

    /// The tools the definition restricts its agent to (`None` = no
    /// restriction of its own).
    #[must_use]
    pub fn tool_allow_list(&self) -> Option<&[ToolId]> {
        (self.tools_restricted || !self.allowed_tools.is_empty())
            .then_some(self.allowed_tools.as_slice())
    }
}

/// Final outcome of an agent run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentOutcome {
    /// Finished its work.
    Completed,
    /// Failed.
    Failed,
    /// Cancelled.
    Cancelled,
}

/// One run of an agent within a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentExecution {
    /// Identity.
    pub id: AgentExecutionId,
    /// Session it ran in.
    pub session_id: SessionId,
    /// Turn it ran for.
    #[serde(default)]
    pub turn_id: Option<TurnId>,
    /// Agent profile.
    pub agent_id: AgentId,
    /// Delegation that caused this run, if any.
    #[serde(default)]
    pub delegation_id: Option<DelegationId>,
    /// Start time.
    pub started_at: DateTime<Utc>,
    /// End time.
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    /// Outcome once finished.
    #[serde(default)]
    pub outcome: Option<AgentOutcome>,
}

impl AgentExecution {
    /// Start recording a run.
    #[must_use]
    pub fn start(
        session_id: SessionId,
        turn_id: Option<TurnId>,
        agent_id: AgentId,
        delegation_id: Option<DelegationId>,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            id: AgentExecutionId::new(),
            session_id,
            turn_id,
            agent_id,
            delegation_id,
            started_at: now,
            completed_at: None,
            outcome: None,
        }
    }

    /// Record the outcome. Fails if already finished.
    pub fn finish(&mut self, outcome: AgentOutcome, now: DateTime<Utc>) -> DomainResult<()> {
        if self.outcome.is_some() {
            return Err(crate::errors::ConflictError::AlreadyInState {
                entity: "agent_execution",
                state: "finished",
            }
            .into());
        }
        self.outcome = Some(outcome);
        self.completed_at = Some(now);
        Ok(())
    }
}

/// Context handed to the child session.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DelegationContext {
    /// Instructions/background written by the parent.
    #[serde(default)]
    pub summary: String,
    /// Parent items the child may read.
    #[serde(default)]
    pub item_ids: Vec<ItemId>,
    /// Artifacts shared with the child.
    #[serde(default)]
    pub artifact_ids: Vec<ArtifactId>,
}

/// What the child must return.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OutputContract {
    /// Human-readable description of the expected result.
    #[serde(default)]
    pub description: String,
    /// Optional JSON Schema the structured result must satisfy.
    #[serde(default)]
    pub schema: Option<serde_json::Value>,
}

/// A delegation of work from a parent session to a child session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDelegation {
    /// Identity.
    pub id: DelegationId,
    /// Delegating session.
    pub parent_session_id: SessionId,
    /// The durable child session doing the work.
    pub child_session_id: SessionId,
    /// Agent profile assigned.
    pub assigned_agent_id: AgentId,
    /// Task given to the child.
    pub task_description: String,
    /// Context supplied.
    #[serde(default)]
    pub input_context: DelegationContext,
    /// Expected result shape.
    #[serde(default)]
    pub output_contract: OutputContract,
    /// Status.
    pub status: DelegationStatus,
    /// Attempt number (1-based); incremented on retry.
    pub attempt: u32,
    /// Result summary once completed (untrusted child output).
    #[serde(default)]
    pub result_summary: Option<String>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// When the delegation reached `Completed` or `Cancelled`.
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    /// Structured result validated against the output contract (untrusted
    /// child output).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_structured: Option<serde_json::Value>,
    /// Artifacts the child produced for the parent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub result_artifact_ids: Vec<ArtifactId>,
    /// Error of a failed or cancelled delegation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_error: Option<super::common::ErrorInfo>,
    /// How the result reaches the parent.
    #[serde(default)]
    pub delivery: ResultDelivery,
    /// Where the delegation came from (the parent turn and tool call of an
    /// agent-initiated delegation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<DelegationOrigin>,
    /// Wall-clock limit of one attempt, in seconds (`None` = no limit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// When the current attempt times out (set when it starts running).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<DateTime<Utc>>,
}

/// How a delegation's result reaches the parent session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultDelivery {
    /// Only the explicit `agent.completed` / `agent.failed` event on the
    /// parent; the parent's agent is not resumed (human-initiated
    /// delegations, and records written before delivery modes existed).
    #[default]
    Notify,
    /// The event, plus a new parent turn whose input is the result
    /// (detached agent delegation: the parent need not stay executing).
    WakeParent,
    /// The delegating tool call waits for the result inside the parent's
    /// turn; if that turn ends before the result was consumed there, the
    /// result wakes the parent like [`ResultDelivery::WakeParent`].
    AwaitInTurn,
}

/// The parent turn and tool call that created a delegation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegationOrigin {
    /// Parent turn.
    pub turn_id: TurnId,
    /// The `delegate` tool call, when the agent delegated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_execution_id: Option<crate::ids::ToolExecutionId>,
}

impl AgentDelegation {
    /// Create a pending delegation. A session cannot delegate to itself.
    pub fn new(
        parent_session_id: SessionId,
        child_session_id: SessionId,
        assigned_agent_id: AgentId,
        task_description: impl Into<String>,
        input_context: DelegationContext,
        output_contract: OutputContract,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        let task_description = task_description.into();
        validate_label(
            "task_description",
            &task_description.replace('\n', " "),
            8192,
        )?;
        if parent_session_id == child_session_id {
            return Err(ValidationError::new(
                "child_session_id",
                "a session cannot delegate to itself",
            )
            .into());
        }
        Ok(Self {
            id: DelegationId::new(),
            parent_session_id,
            child_session_id,
            assigned_agent_id,
            task_description,
            input_context,
            output_contract,
            status: DelegationStatus::INITIAL,
            attempt: 1,
            result_summary: None,
            created_at: now,
            completed_at: None,
            result_structured: None,
            result_artifact_ids: Vec::new(),
            result_error: None,
            delivery: ResultDelivery::Notify,
            origin: None,
            timeout_secs: None,
            deadline: None,
        })
    }

    /// Generic status transition.
    pub fn transition(&mut self, to: DelegationStatus, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(to)?;
        if matches!(
            to,
            DelegationStatus::Completed | DelegationStatus::Cancelled | DelegationStatus::TimedOut
        ) {
            self.completed_at = Some(now);
        }
        if to == DelegationStatus::Running {
            self.deadline = self.timeout_secs.and_then(|s| {
                i64::try_from(s)
                    .ok()
                    .and_then(chrono::Duration::try_seconds)
                    .and_then(|d| now.checked_add_signed(d))
            });
        }
        Ok(())
    }

    /// Whether the current attempt ran past its deadline at `now`.
    #[must_use]
    pub fn is_overdue(&self, now: DateTime<Utc>) -> bool {
        self.is_active() && self.deadline.is_some_and(|d| now >= d)
    }

    /// Mark completed with the child's result summary.
    pub fn complete(&mut self, summary: impl Into<String>, now: DateTime<Utc>) -> DomainResult<()> {
        self.transition(DelegationStatus::Completed, now)?;
        self.result_summary = Some(summary.into());
        Ok(())
    }

    /// Retry a failed delegation: `Failed -> Pending`, attempt incremented.
    pub fn retry(&mut self) -> DomainResult<()> {
        self.status = self.status.transition(DelegationStatus::Pending)?;
        self.attempt = self.attempt.saturating_add(1);
        self.result_summary = None;
        self.result_structured = None;
        self.result_artifact_ids.clear();
        self.result_error = None;
        self.deadline = None;
        Ok(())
    }

    /// Whether the delegation is still in flight (not completed/cancelled and
    /// not awaiting retry).
    #[must_use]
    pub fn is_active(&self) -> bool {
        matches!(
            self.status,
            DelegationStatus::Pending | DelegationStatus::Running
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;

    fn delegation() -> AgentDelegation {
        AgentDelegation::new(
            SessionId::new(),
            SessionId::new(),
            AgentId::new("researcher").unwrap(),
            "Find all call sites of foo()",
            DelegationContext::default(),
            OutputContract::default(),
            test_epoch(),
        )
        .unwrap()
    }

    #[test]
    fn cannot_delegate_to_self() {
        let s = SessionId::new();
        assert!(
            AgentDelegation::new(
                s,
                s,
                AgentId::new("a").unwrap(),
                "t",
                DelegationContext::default(),
                OutputContract::default(),
                test_epoch()
            )
            .is_err()
        );
    }

    #[test]
    fn lifecycle_and_retry() {
        let mut d = delegation();
        assert!(d.is_active());
        d.transition(DelegationStatus::Running, test_epoch())
            .unwrap();
        d.transition(DelegationStatus::Failed, test_epoch())
            .unwrap();
        assert!(!d.is_active());
        assert!(
            d.completed_at.is_none(),
            "failed delegations are retryable, not complete"
        );
        d.retry().unwrap();
        assert_eq!(d.attempt, 2);
        d.transition(DelegationStatus::Running, test_epoch())
            .unwrap();
        d.complete("found 3 call sites", test_epoch()).unwrap();
        assert_eq!(d.result_summary.as_deref(), Some("found 3 call sites"));
        assert!(d.completed_at.is_some());
        assert!(
            d.retry().is_err(),
            "completed delegations cannot be retried"
        );
        assert!(
            d.transition(DelegationStatus::Cancelled, test_epoch())
                .is_err()
        );
    }

    #[test]
    fn running_sets_the_deadline_from_the_timeout() {
        let mut d = delegation();
        d.timeout_secs = Some(30);
        assert!(d.deadline.is_none());
        d.transition(DelegationStatus::Running, test_epoch())
            .unwrap();
        assert_eq!(
            d.deadline,
            Some(test_epoch() + chrono::Duration::seconds(30))
        );
        assert!(!d.is_overdue(test_epoch() + chrono::Duration::seconds(29)));
        assert!(d.is_overdue(test_epoch() + chrono::Duration::seconds(30)));
        d.transition(DelegationStatus::TimedOut, test_epoch())
            .unwrap();
        assert!(!d.is_active());
        assert!(d.completed_at.is_some());
        assert!(d.retry().is_err(), "a timed-out delegation is terminal");
    }

    #[test]
    fn agent_execution_finishes_once() {
        let mut e = AgentExecution::start(
            SessionId::new(),
            None,
            AgentId::new("a").unwrap(),
            None,
            test_epoch(),
        );
        e.finish(AgentOutcome::Completed, test_epoch()).unwrap();
        assert!(e.finish(AgentOutcome::Failed, test_epoch()).is_err());
        assert_eq!(e.outcome, Some(AgentOutcome::Completed));
    }

    #[test]
    fn agent_definition_validation() {
        assert!(AgentDefinition::new(AgentId::new("a").unwrap(), " ", "d", "i").is_err());
        let d = AgentDefinition::new(AgentId::new("a").unwrap(), "A", "d", "i").unwrap();
        assert!(!d.can_delegate, "delegation is opt-in");
    }
}
