//! The Runtime entity (PRD §3.2, §5.8, §7).
//!
//! A runtime is the execution machinery for a session. It can be restarted or
//! replaced without changing the session identity; replacement increments the
//! [`Generation`] so stale workers are fenced out.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use super::common::{ErrorInfo, Metadata};
use super::lease::FencingToken;
use crate::errors::{ConflictError, DomainResult};
use crate::ids::{CheckpointId, ExecutorId, RuntimeId, SessionId, WorkerId};
use crate::sequence::Generation;
use crate::state::{RecoveryState, RuntimeStatus, StateMachine};

/// Execution machinery associated with a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Runtime {
    /// Identity (stable across restarts; the generation changes instead).
    pub id: RuntimeId,
    /// Owning session.
    pub session_id: SessionId,
    /// Worker currently assigned.
    #[serde(default)]
    pub worker_id: Option<WorkerId>,
    /// Execution backend.
    #[serde(default)]
    pub executor_id: Option<ExecutorId>,
    /// Status.
    pub status: RuntimeStatus,
    /// Incremented every time the runtime is replaced.
    pub generation: Generation,
    /// Last accepted heartbeat.
    #[serde(default)]
    pub heartbeat_at: Option<DateTime<Utc>>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// When the runtime first became `Running`.
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    /// When the runtime reached `Terminated` or `Failed`.
    #[serde(default)]
    pub terminated_at: Option<DateTime<Utc>>,
    /// Recovery progress.
    pub recovery_state: RecoveryState,
    /// Latest checkpoint usable for recovery.
    #[serde(default)]
    pub checkpoint_id: Option<CheckpointId>,
    /// Failure that ended the runtime, if any.
    #[serde(default)]
    pub last_error: Option<ErrorInfo>,
    /// Free-form metadata.
    #[serde(default)]
    pub metadata: Metadata,
}

impl Runtime {
    /// Create a runtime in `Created` status at generation 1.
    #[must_use]
    pub fn new(session_id: SessionId, executor_id: Option<ExecutorId>, now: DateTime<Utc>) -> Self {
        Self {
            id: RuntimeId::new(),
            session_id,
            worker_id: None,
            executor_id,
            status: RuntimeStatus::INITIAL,
            generation: Generation::INITIAL,
            heartbeat_at: None,
            created_at: now,
            started_at: None,
            terminated_at: None,
            recovery_state: RecoveryState::INITIAL,
            checkpoint_id: None,
            last_error: None,
            metadata: Metadata::new(),
        }
    }

    /// The fencing token for the current worker/generation, if a worker is
    /// assigned.
    #[must_use]
    pub fn fencing_token(&self) -> Option<FencingToken> {
        self.worker_id.map(|worker_id| FencingToken {
            session_id: self.session_id,
            runtime_id: self.id,
            generation: self.generation,
            worker_id,
        })
    }

    /// Assign a worker. Only allowed before start or while recovering.
    pub fn assign_worker(&mut self, worker: WorkerId) -> DomainResult<()> {
        if !matches!(
            self.status,
            RuntimeStatus::Created | RuntimeStatus::Recovering
        ) {
            return Err(ConflictError::InvalidState {
                entity: "runtime",
                state: self.status.to_string(),
            }
            .into());
        }
        self.worker_id = Some(worker);
        Ok(())
    }

    /// `Created -> Starting`. Requires an assigned worker.
    pub fn begin_start(&mut self) -> DomainResult<()> {
        if self.worker_id.is_none() {
            return Err(ConflictError::InvalidState {
                entity: "runtime",
                state: "no worker assigned".to_owned(),
            }
            .into());
        }
        self.status = self.status.transition(RuntimeStatus::Starting)?;
        Ok(())
    }

    /// `Starting -> Running`; completes an in-progress recovery.
    pub fn mark_running(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(RuntimeStatus::Running)?;
        self.started_at.get_or_insert(now);
        self.heartbeat_at = Some(now);
        if self.recovery_state == RecoveryState::InProgress {
            self.recovery_state = self.recovery_state.transition(RecoveryState::Recovered)?;
        }
        Ok(())
    }

    /// Record a heartbeat from the worker holding `generation`.
    ///
    /// Heartbeats under a stale generation, or for runtimes that no longer
    /// accept worker writes, are rejected. A heartbeat from a `Stalled`
    /// runtime returns it to `Running`.
    pub fn heartbeat(&mut self, generation: Generation, now: DateTime<Utc>) -> DomainResult<()> {
        generation.ensure_current(self.generation)?;
        if !self.status.accepts_worker_writes() {
            return Err(ConflictError::InvalidState {
                entity: "runtime",
                state: self.status.to_string(),
            }
            .into());
        }
        if self.status == RuntimeStatus::Stalled {
            self.status = self.status.transition(RuntimeStatus::Running)?;
        }
        self.heartbeat_at = Some(now);
        Ok(())
    }

    /// Time since the last heartbeat (or since creation if none).
    #[must_use]
    pub fn heartbeat_age(&self, now: DateTime<Utc>) -> Duration {
        now - self.heartbeat_at.unwrap_or(self.created_at)
    }

    /// Whether the runtime is `Running` and its heartbeat is older than `timeout`.
    #[must_use]
    pub fn is_heartbeat_overdue(&self, now: DateTime<Utc>, timeout: Duration) -> bool {
        self.status == RuntimeStatus::Running && self.heartbeat_age(now) > timeout
    }

    /// `Running -> Stalled`.
    pub fn mark_stalled(&mut self) -> DomainResult<()> {
        self.status = self.status.transition(RuntimeStatus::Stalled)?;
        Ok(())
    }

    /// Enter recovery: status `Recovering`, recovery state `InProgress`.
    ///
    /// Fails if recovery was already declared `Unrecoverable`.
    pub fn begin_recovery(&mut self) -> DomainResult<()> {
        let next_status = self.status.transition(RuntimeStatus::Recovering)?;
        let recovery = match self.recovery_state {
            RecoveryState::InProgress => RecoveryState::InProgress,
            RecoveryState::Pending => self.recovery_state.transition(RecoveryState::InProgress)?,
            RecoveryState::NotRequired | RecoveryState::Recovered => self
                .recovery_state
                .transition(RecoveryState::Pending)?
                .transition(RecoveryState::InProgress)?,
            RecoveryState::Unrecoverable => {
                return Err(ConflictError::InvalidState {
                    entity: "runtime",
                    state: "unrecoverable".to_owned(),
                }
                .into());
            }
        };
        self.status = next_status;
        self.recovery_state = recovery;
        Ok(())
    }

    /// Replace the worker after a failure: `Recovering -> Starting`, with the
    /// generation incremented. Returns the new generation.
    ///
    /// The previous worker's fencing token is invalid from this point on.
    pub fn restart(&mut self, new_worker: WorkerId) -> DomainResult<Generation> {
        let next_status = self.status.transition(RuntimeStatus::Starting)?;
        let next_generation =
            self.generation
                .checked_next()
                .ok_or_else(|| ConflictError::InvalidState {
                    entity: "runtime",
                    state: "generation overflow".to_owned(),
                })?;
        self.status = next_status;
        self.generation = next_generation;
        self.worker_id = Some(new_worker);
        self.heartbeat_at = None;
        Ok(next_generation)
    }

    /// Declare recovery impossible; the runtime fails.
    pub fn mark_unrecoverable(&mut self, error: ErrorInfo, now: DateTime<Utc>) -> DomainResult<()> {
        let status = self.status.transition(RuntimeStatus::Failed)?;
        let recovery = match self.recovery_state {
            RecoveryState::NotRequired | RecoveryState::Recovered => self
                .recovery_state
                .transition(RecoveryState::Pending)?
                .transition(RecoveryState::Unrecoverable)?,
            other => other.transition(RecoveryState::Unrecoverable)?,
        };
        self.status = status;
        self.recovery_state = recovery;
        self.terminated_at = Some(now);
        self.last_error = Some(error);
        Ok(())
    }

    /// Request shutdown: `-> Terminating`.
    pub fn begin_termination(&mut self) -> DomainResult<()> {
        self.status = self.status.transition(RuntimeStatus::Terminating)?;
        Ok(())
    }

    /// Mark the runtime terminated.
    pub fn mark_terminated(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(RuntimeStatus::Terminated)?;
        self.terminated_at = Some(now);
        Ok(())
    }

    /// Mark the runtime failed with `error`.
    pub fn mark_failed(&mut self, error: ErrorInfo, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(RuntimeStatus::Failed)?;
        self.terminated_at = Some(now);
        self.last_error = Some(error);
        Ok(())
    }

    /// Record the latest recovery checkpoint.
    pub fn set_checkpoint(&mut self, checkpoint: CheckpointId) {
        self.checkpoint_id = Some(checkpoint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;
    use crate::errors::DomainError;

    fn started() -> Runtime {
        let now = test_epoch();
        let mut r = Runtime::new(SessionId::new(), None, now);
        r.assign_worker(WorkerId::new()).unwrap();
        r.begin_start().unwrap();
        r.mark_running(now).unwrap();
        r
    }

    #[test]
    fn start_requires_worker() {
        let mut r = Runtime::new(SessionId::new(), None, test_epoch());
        assert!(r.begin_start().is_err());
        r.assign_worker(WorkerId::new()).unwrap();
        r.begin_start().unwrap();
        assert!(
            r.assign_worker(WorkerId::new()).is_err(),
            "no reassignment while starting"
        );
    }

    #[test]
    fn lifecycle_basic() {
        let r = started();
        assert_eq!(r.status, RuntimeStatus::Running);
        assert_eq!(r.generation, Generation::INITIAL);
        assert!(r.started_at.is_some());
        assert_eq!(r.fencing_token().unwrap().generation, Generation::INITIAL);
    }

    #[test]
    fn heartbeat_rules() {
        let mut r = started();
        let t = test_epoch() + Duration::seconds(5);
        r.heartbeat(Generation::INITIAL, t).unwrap();
        assert_eq!(r.heartbeat_at, Some(t));
        // Stale generation is fenced.
        let mut r2 = r.clone();
        r2.generation = Generation::new(2).unwrap();
        assert!(matches!(
            r2.heartbeat(Generation::INITIAL, t),
            Err(DomainError::Conflict(ConflictError::StaleGeneration { .. }))
        ));
        // Overdue detection.
        assert!(!r.is_heartbeat_overdue(t + Duration::seconds(10), Duration::seconds(15)));
        assert!(r.is_heartbeat_overdue(t + Duration::seconds(16), Duration::seconds(15)));
    }

    #[test]
    fn stall_and_heartbeat_resumes() {
        let mut r = started();
        r.mark_stalled().unwrap();
        r.heartbeat(Generation::INITIAL, test_epoch() + Duration::seconds(1))
            .unwrap();
        assert_eq!(r.status, RuntimeStatus::Running);
    }

    #[test]
    fn recovery_replaces_runtime_with_new_generation() {
        let mut r = started();
        let old_worker = r.worker_id.unwrap();
        let old_token = r.fencing_token().unwrap();
        r.mark_stalled().unwrap();
        r.begin_recovery().unwrap();
        assert_eq!(r.recovery_state, RecoveryState::InProgress);
        // No worker writes while recovering.
        assert!(r.heartbeat(Generation::INITIAL, test_epoch()).is_err());
        let new_worker = WorkerId::new();
        let g = r.restart(new_worker).unwrap();
        assert_eq!(g.get(), 2);
        assert_eq!(r.worker_id, Some(new_worker));
        assert_ne!(r.worker_id, Some(old_worker));
        assert_ne!(r.fencing_token().unwrap(), old_token);
        // Old worker's heartbeat is fenced.
        assert!(matches!(
            r.heartbeat(old_token.generation, test_epoch()),
            Err(DomainError::Conflict(ConflictError::StaleGeneration { .. }))
        ));
        r.mark_running(test_epoch() + Duration::seconds(3)).unwrap();
        assert_eq!(r.recovery_state, RecoveryState::Recovered);
        assert_eq!(r.id, old_token.runtime_id, "runtime identity is stable");
    }

    #[test]
    fn can_recover_more_than_once() {
        let mut r = started();
        for expected in 2..=4u64 {
            r.begin_recovery().unwrap();
            let g = r.restart(WorkerId::new()).unwrap();
            assert_eq!(g.get(), expected);
            r.mark_running(test_epoch()).unwrap();
            assert_eq!(r.recovery_state, RecoveryState::Recovered);
        }
    }

    #[test]
    fn unrecoverable_runtime_fails_and_stays_failed() {
        let mut r = started();
        r.begin_recovery().unwrap();
        r.mark_unrecoverable(ErrorInfo::new("worker.lost", "gone"), test_epoch())
            .unwrap();
        assert_eq!(r.status, RuntimeStatus::Failed);
        assert_eq!(r.recovery_state, RecoveryState::Unrecoverable);
        assert!(r.terminated_at.is_some());
        assert!(r.begin_recovery().is_err());
        assert!(r.restart(WorkerId::new()).is_err());
    }

    #[test]
    fn graceful_termination() {
        let mut r = started();
        r.begin_termination().unwrap();
        assert!(r.heartbeat(Generation::INITIAL, test_epoch()).is_ok());
        r.mark_terminated(test_epoch()).unwrap();
        assert!(r.heartbeat(Generation::INITIAL, test_epoch()).is_err());
        assert!(r.begin_recovery().is_err());
    }

    #[test]
    fn failed_transition_does_not_partially_mutate() {
        let mut r = Runtime::new(SessionId::new(), None, test_epoch());
        let before = r.clone();
        assert!(r.begin_recovery().is_err()); // Created -> Recovering is invalid
        assert_eq!(r, before);
        assert!(r.mark_stalled().is_err());
        assert_eq!(r, before);
    }
}
