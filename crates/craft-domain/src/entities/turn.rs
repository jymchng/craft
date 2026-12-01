//! The Turn entity (PRD §5.6): one unit of agent work inside a session.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::common::{ErrorInfo, TokenUsage};
use crate::errors::{DomainResult, ValidationError};
use crate::idempotency::IdempotencyKey;
use crate::ids::{ItemId, RuntimeId, SessionId, TurnId};
use crate::names::SkillId;
use crate::sequence::Ordinal;
use crate::state::{StateMachine, TurnStatus};

/// One unit of agent work. A turn is not a session and not a worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    /// Identity.
    pub id: TurnId,
    /// Owning session.
    pub session_id: SessionId,
    /// 1-based position within the session.
    pub ordinal: Ordinal,
    /// Status.
    pub status: TurnStatus,
    /// The user-message item that started the turn.
    #[serde(default)]
    pub input_item_id: Option<ItemId>,
    /// Runtime currently or last executing the turn.
    #[serde(default)]
    pub runtime_id: Option<RuntimeId>,
    /// Client-supplied key used to de-duplicate turn creation.
    #[serde(default)]
    pub idempotency_key: Option<IdempotencyKey>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// When the turn first began running.
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    /// When the turn reached `Completed`, `Failed` or `Cancelled`.
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    /// Token usage accumulated by the turn.
    #[serde(default)]
    pub token_usage: TokenUsage,
    /// Cost in micro-US-dollars.
    #[serde(default)]
    pub cost_micro_usd: u64,
    /// Failure details when `status == Failed`.
    #[serde(default)]
    pub error: Option<ErrorInfo>,
    /// Skills the user explicitly activated for this turn (`turn.start`
    /// `skills`). Their instructions are added to the turn's context; they
    /// never grant tools or permissions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activated_skills: Vec<SkillActivation>,
}

/// Longest accepted skill argument text.
pub const MAX_SKILL_ARGUMENTS_BYTES: usize = 4 * 1024;
/// Most skills one turn may activate.
pub const MAX_ACTIVATED_SKILLS: usize = 16;

/// A skill explicitly activated for one turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillActivation {
    /// The skill.
    pub name: SkillId,
    /// Free-text arguments the user gave (for example `/review src/lib.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
}

impl SkillActivation {
    /// Validate a list of activations: at most [`MAX_ACTIVATED_SKILLS`], no
    /// duplicates, arguments at most [`MAX_SKILL_ARGUMENTS_BYTES`].
    ///
    /// # Errors
    ///
    /// A [`ValidationError`] naming the problem.
    pub fn validate_list(list: &[Self]) -> Result<(), ValidationError> {
        if list.len() > MAX_ACTIVATED_SKILLS {
            return Err(ValidationError::new(
                "skills",
                format!("at most {MAX_ACTIVATED_SKILLS} skills may be activated per turn"),
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for a in list {
            if !seen.insert(&a.name) {
                return Err(ValidationError::new(
                    "skills",
                    format!("skill `{}` is listed twice", a.name),
                ));
            }
            if a.arguments
                .as_ref()
                .is_some_and(|t| t.len() > MAX_SKILL_ARGUMENTS_BYTES)
            {
                return Err(ValidationError::new(
                    "skills",
                    format!(
                        "arguments of `{}` exceed {MAX_SKILL_ARGUMENTS_BYTES} bytes",
                        a.name
                    ),
                ));
            }
        }
        Ok(())
    }
}

impl Turn {
    /// Create a pending turn.
    #[must_use]
    pub fn new(
        session_id: SessionId,
        ordinal: Ordinal,
        input_item_id: Option<ItemId>,
        idempotency_key: Option<IdempotencyKey>,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            id: TurnId::new(),
            session_id,
            ordinal,
            status: TurnStatus::INITIAL,
            input_item_id,
            runtime_id: None,
            idempotency_key,
            created_at: now,
            started_at: None,
            completed_at: None,
            token_usage: TokenUsage::default(),
            cost_micro_usd: 0,
            error: None,
            activated_skills: Vec::new(),
        }
    }

    /// Generic transition. `Failed` must go through [`Turn::fail`] so an error
    /// is always recorded.
    pub fn transition(&mut self, to: TurnStatus, now: DateTime<Utc>) -> DomainResult<()> {
        if to == TurnStatus::Failed {
            return Err(
                ValidationError::new("status", "use Turn::fail to record the error").into(),
            );
        }
        self.apply(to, now)
    }

    fn apply(&mut self, to: TurnStatus, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(to)?;
        if matches!(
            to,
            TurnStatus::Completed | TurnStatus::Failed | TurnStatus::Cancelled
        ) {
            self.completed_at = Some(now);
        }
        Ok(())
    }

    /// `Pending -> Queued`.
    pub fn queue(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(TurnStatus::Queued, now)
    }

    /// Move to `Running` on `runtime` (from `Queued` or a waiting state).
    /// `started_at` is only set the first time.
    pub fn start(&mut self, runtime: RuntimeId, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(TurnStatus::Running, now)?;
        self.runtime_id = Some(runtime);
        self.started_at.get_or_insert(now);
        Ok(())
    }

    /// Complete the turn, adding the final usage.
    pub fn complete(
        &mut self,
        usage: TokenUsage,
        cost_micro_usd: u64,
        now: DateTime<Utc>,
    ) -> DomainResult<()> {
        self.apply(TurnStatus::Completed, now)?;
        self.add_usage(usage, cost_micro_usd);
        Ok(())
    }

    /// Fail the turn, recording `error`.
    pub fn fail(&mut self, error: ErrorInfo, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(TurnStatus::Failed, now)?;
        self.error = Some(error);
        Ok(())
    }

    /// Interrupt the turn (stop current execution; may be re-queued).
    pub fn interrupt(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(TurnStatus::Interrupted, now)
    }

    /// Cancel the turn.
    pub fn cancel(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(TurnStatus::Cancelled, now)
    }

    /// Accumulate usage (saturating).
    pub fn add_usage(&mut self, usage: TokenUsage, cost_micro_usd: u64) {
        self.token_usage = self.token_usage.saturating_add(usage);
        self.cost_micro_usd = self.cost_micro_usd.saturating_add(cost_micro_usd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;
    use chrono::Duration;

    fn turn() -> Turn {
        Turn::new(SessionId::new(), Ordinal::FIRST, None, None, test_epoch())
    }

    #[test]
    fn happy_path() {
        let mut t = turn();
        let t0 = test_epoch();
        t.queue(t0).unwrap();
        let rt = RuntimeId::new();
        t.start(rt, t0 + Duration::seconds(1)).unwrap();
        assert_eq!(t.started_at, Some(t0 + Duration::seconds(1)));
        t.transition(TurnStatus::WaitingForApproval, t0).unwrap();
        // Resuming does not reset started_at.
        t.start(rt, t0 + Duration::seconds(30)).unwrap();
        assert_eq!(t.started_at, Some(t0 + Duration::seconds(1)));
        let usage = TokenUsage {
            input_tokens: 10,
            output_tokens: 5,
            ..Default::default()
        };
        t.complete(usage, 123, t0 + Duration::seconds(60)).unwrap();
        assert_eq!(t.status, TurnStatus::Completed);
        assert_eq!(t.completed_at, Some(t0 + Duration::seconds(60)));
        assert_eq!(t.token_usage.total(), 15);
        assert_eq!(t.cost_micro_usd, 123);
        assert!(t.cancel(t0).is_err(), "terminal");
    }

    #[test]
    fn failure_requires_error() {
        let mut t = turn();
        t.queue(test_epoch()).unwrap();
        assert!(t.transition(TurnStatus::Failed, test_epoch()).is_err());
        t.fail(ErrorInfo::new("x", "boom"), test_epoch()).unwrap();
        assert_eq!(t.error.as_ref().map(|e| e.code.as_str()), Some("x"));
        assert!(t.completed_at.is_some());
    }

    #[test]
    fn interrupted_is_not_complete_and_can_requeue() {
        let mut t = turn();
        let now = test_epoch();
        t.queue(now).unwrap();
        t.start(RuntimeId::new(), now).unwrap();
        t.interrupt(now).unwrap();
        assert!(t.completed_at.is_none());
        t.transition(TurnStatus::Queued, now).unwrap();
    }

    #[test]
    fn invalid_transition_does_not_mutate() {
        let mut t = turn();
        let before = t.clone();
        assert!(t.start(RuntimeId::new(), test_epoch()).is_err());
        assert_eq!(t, before);
        assert!(t.complete(TokenUsage::default(), 5, test_epoch()).is_err());
        assert_eq!(t, before);
    }
}
