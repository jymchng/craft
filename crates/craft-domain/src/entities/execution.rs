//! Executions: logical attempts at work within a session (PRD 04 §3.3).
//!
//! # Execution vs Runtime vs Turn (ADR 0010)
//!
//! * A **[`Turn`](super::Turn)** is one user-visible interaction cycle.
//! * A **[`Runtime`](super::Runtime)** is the *machinery* (a worker-hosted
//!   agent loop with a generation) that currently runs work for the session.
//! * An **[`Execution`]** is the *logical attempt*: the initial run, a user
//!   continuation, a retry after failure, a replay or a branch from a
//!   checkpoint. One execution typically spans many turns and, after a
//!   recovery, more than one runtime; a retry creates a **new** execution
//!   whose `parent_execution_id` points at the failed one, which stays
//!   inspectable forever.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::artifact::ArtifactRef;
use super::common::{ErrorInfo, validate_label};
use crate::errors::{DomainResult, ValidationError};
use crate::ids::{CheckpointId, ExecutionId, ReplayId, SessionId, TurnId};
use crate::state::{ExecutionStatus, StateMachine};

/// Why an execution exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionKind {
    /// The first execution of a session.
    Initial,
    /// A user-requested continuation of earlier work.
    Continuation,
    /// A new attempt after a failed execution.
    Retry,
    /// An execution produced by a replay.
    Replay,
    /// A new line of work started from an earlier checkpoint or turn.
    Branch,
}

impl ExecutionKind {
    /// Whether an execution of this kind must name a parent.
    #[must_use]
    pub const fn requires_parent(self) -> bool {
        !matches!(self, Self::Initial)
    }
}

/// A logical attempt at performing work in a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Execution {
    /// Identity.
    pub id: ExecutionId,
    /// Owning session.
    pub session_id: SessionId,
    /// Why it exists.
    pub kind: ExecutionKind,
    /// Execution it continues, retries, replays or branches from.
    #[serde(default)]
    pub parent_execution_id: Option<ExecutionId>,
    /// Checkpoint a `Branch`/`Replay` execution starts from.
    #[serde(default)]
    pub source_checkpoint_id: Option<CheckpointId>,
    /// Turn that triggered it.
    #[serde(default)]
    pub trigger_turn_id: Option<TurnId>,
    /// Replay that produced it (`Replay` kind).
    #[serde(default)]
    pub replay_id: Option<ReplayId>,
    /// Status.
    pub status: ExecutionStatus,
    /// Version of the craft runtime that executed it.
    pub runtime_version: String,
    /// Frozen configuration the execution ran with.
    #[serde(default)]
    pub configuration_snapshot: Option<ArtifactRef>,
    /// Registration time.
    pub created_at: DateTime<Utc>,
    /// When it first began running.
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    /// When it reached a terminal status.
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    /// Failure details when `status == Failed`.
    #[serde(default)]
    pub error: Option<ErrorInfo>,
    /// How many times recovery resumed it (`Interrupted -> Running`).
    #[serde(default)]
    pub recovery_count: u32,
}

impl Execution {
    /// Create the first execution of a session.
    pub fn initial(
        session_id: SessionId,
        runtime_version: impl Into<String>,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        Self::build(
            session_id,
            ExecutionKind::Initial,
            None,
            runtime_version.into(),
            now,
        )
    }

    /// Create a derived execution (`Continuation`, `Retry`, `Replay`,
    /// `Branch`) of `parent`.
    ///
    /// * The parent must belong to the same session.
    /// * A `Retry` is only valid for a parent that `Failed`.
    pub fn derived(
        parent: &Execution,
        kind: ExecutionKind,
        runtime_version: impl Into<String>,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        if !kind.requires_parent() {
            return Err(ValidationError::new("kind", "use Execution::initial for Initial").into());
        }
        if kind == ExecutionKind::Retry && parent.status != ExecutionStatus::Failed {
            return Err(ValidationError::new(
                "parent_execution_id",
                "only a failed execution can be retried",
            )
            .into());
        }
        Self::build(
            parent.session_id,
            kind,
            Some(parent.id),
            runtime_version.into(),
            now,
        )
    }

    /// Create the execution that holds a replay's (or a replay branch's) own
    /// history.
    ///
    /// Unlike [`derived`](Self::derived) the new execution lives in
    /// `target_session` (the replay session), **not** in the source's session:
    /// a replay never writes into the session it replays. Its parent is the
    /// replayed `source` execution, and `replay_id` ties it to the manifest.
    /// This is the only kind of execution whose parent belongs to another
    /// session; repositories accept it only with `replay_id` set.
    pub fn for_replay(
        source: &Execution,
        target_session: SessionId,
        kind: ExecutionKind,
        replay_id: ReplayId,
        runtime_version: impl Into<String>,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        if !matches!(kind, ExecutionKind::Replay | ExecutionKind::Branch) {
            return Err(ValidationError::new(
                "kind",
                "a replay execution is of kind Replay or Branch",
            )
            .into());
        }
        if target_session == source.session_id {
            return Err(ValidationError::new(
                "session_id",
                "a replay execution never lives in the replayed session",
            )
            .into());
        }
        let mut e = Self::build(
            target_session,
            kind,
            Some(source.id),
            runtime_version.into(),
            now,
        )?;
        e.replay_id = Some(replay_id);
        Ok(e)
    }

    /// Whether this execution's parent may belong to another session (a
    /// replay or branch execution created by [`for_replay`](Self::for_replay)).
    #[must_use]
    pub fn allows_cross_session_parent(&self) -> bool {
        self.replay_id.is_some()
            && matches!(self.kind, ExecutionKind::Replay | ExecutionKind::Branch)
    }

    fn build(
        session_id: SessionId,
        kind: ExecutionKind,
        parent: Option<ExecutionId>,
        runtime_version: String,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        validate_label("runtime_version", &runtime_version, 128)?;
        if kind.requires_parent() != parent.is_some() {
            return Err(ValidationError::new(
                "parent_execution_id",
                "required for derived executions and forbidden for Initial",
            )
            .into());
        }
        Ok(Self {
            id: ExecutionId::new(),
            session_id,
            kind,
            parent_execution_id: parent,
            source_checkpoint_id: None,
            trigger_turn_id: None,
            replay_id: None,
            status: ExecutionStatus::INITIAL,
            runtime_version,
            configuration_snapshot: None,
            created_at: now,
            started_at: None,
            completed_at: None,
            error: None,
            recovery_count: 0,
        })
    }

    fn apply(&mut self, to: ExecutionStatus, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(to)?;
        if self.status.is_terminal() {
            self.completed_at = Some(now);
        }
        Ok(())
    }

    /// `Created -> Running`.
    pub fn start(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ExecutionStatus::Running, now)?;
        self.started_at = Some(now);
        Ok(())
    }

    /// `Running -> Completed`.
    pub fn complete(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ExecutionStatus::Completed, now)
    }

    /// Fail with `error`. The failed execution is kept for inspection.
    pub fn fail(&mut self, error: ErrorInfo, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ExecutionStatus::Failed, now)?;
        self.error = Some(error);
        Ok(())
    }

    /// `Running -> Interrupted` (runtime loss, restart, user interrupt).
    pub fn interrupt(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ExecutionStatus::Interrupted, now)
    }

    /// `Interrupted -> Running` after recovery.
    pub fn recover(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ExecutionStatus::Running, now)?;
        self.recovery_count = self.recovery_count.saturating_add(1);
        Ok(())
    }

    /// Whether the execution still occupies the session's work slot.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        matches!(
            self.status,
            ExecutionStatus::Created | ExecutionStatus::Running | ExecutionStatus::Interrupted
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;

    fn initial() -> Execution {
        Execution::initial(SessionId::new(), "0.1.0", test_epoch()).unwrap()
    }

    #[test]
    fn happy_path() {
        let mut e = initial();
        assert!(e.is_active());
        e.start(test_epoch()).unwrap();
        assert!(e.started_at.is_some());
        e.complete(test_epoch()).unwrap();
        assert!(e.completed_at.is_some());
        assert!(!e.is_active());
        assert!(e.start(test_epoch()).is_err());
    }

    #[test]
    fn failed_execution_stays_inspectable_and_retry_is_a_new_record() {
        let mut first = initial();
        first.start(test_epoch()).unwrap();
        first
            .fail(ErrorInfo::new("provider.down", "boom"), test_epoch())
            .unwrap();
        let retry =
            Execution::derived(&first, ExecutionKind::Retry, "0.1.0", test_epoch()).unwrap();
        assert_ne!(retry.id, first.id);
        assert_eq!(retry.parent_execution_id, Some(first.id));
        assert_eq!(retry.session_id, first.session_id);
        // The original is untouched.
        assert_eq!(first.status, ExecutionStatus::Failed);
        assert!(first.error.is_some());
    }

    #[test]
    fn retry_requires_failed_parent() {
        let mut running = initial();
        running.start(test_epoch()).unwrap();
        assert!(Execution::derived(&running, ExecutionKind::Retry, "v", test_epoch()).is_err());
        assert!(
            Execution::derived(&running, ExecutionKind::Continuation, "v", test_epoch()).is_ok()
        );
        assert!(Execution::derived(&running, ExecutionKind::Initial, "v", test_epoch()).is_err());
    }

    #[test]
    fn interruption_and_recovery() {
        let mut e = initial();
        e.start(test_epoch()).unwrap();
        e.interrupt(test_epoch()).unwrap();
        assert!(e.is_active());
        e.recover(test_epoch()).unwrap();
        assert_eq!(e.recovery_count, 1);
        assert_eq!(e.status, ExecutionStatus::Running);
        // Cannot recover a running execution.
        assert!(e.recover(test_epoch()).is_err());
    }

    #[test]
    fn runtime_version_is_validated() {
        assert!(Execution::initial(SessionId::new(), "  ", test_epoch()).is_err());
    }

    #[test]
    fn serde_roundtrip() {
        let e = initial();
        let j = serde_json::to_string(&e).unwrap();
        assert_eq!(serde_json::from_str::<Execution>(&j).unwrap(), e);
        assert!(j.contains("\"exn_"));
    }
}
