//! Commands from the control plane to the execution plane: scheduling and
//! `RuntimeControl` (interrupt, cancel, terminate, steer, approval wake-up).
//!
//! Every command is idempotent and bounded: waiting for a runner is capped by
//! the worker's cancel grace, after which the worker terminates the runner
//! forcibly.

use std::sync::Arc;

use craft_application::ports::{PortError, PortResult};
use craft_application::services::ControlAck;
use craft_domain::entities::ApprovalRequest;
use craft_domain::ids::{RuntimeId, SessionId, TurnId};
use craft_domain::state::{ApprovalStatus, RuntimeStatus, TurnStatus};

use super::inner::{Finalize, QueuedTurn, SupInner, lock};
use crate::seam::SteerMessage;
use crate::worker::{CancelMode, StopResult};

impl SupInner {
    /// Offer a `Queued` turn to the scheduler (the body of
    /// `TurnScheduler::enqueue`).
    pub(super) async fn enqueue_turn(
        self: &Arc<Self>,
        session: &SessionId,
        turn: &TurnId,
    ) -> PortResult<()> {
        self.check_admission(session, turn)?;
        let stored = self.ports.turns.get(turn).await?;
        if stored.value.session_id != *session {
            return Err(PortError::Constraint(
                "the turn does not belong to the session".to_owned(),
            ));
        }
        if stored.value.status != TurnStatus::Queued {
            // Cancelled, already running or finished: nothing to schedule.
            return Ok(());
        }
        {
            let mut st = lock(&self.state);
            // Re-check under the lock that pushes (the first check raced with
            // other enqueuers while we read the turn).
            if st.stopped {
                return Err(PortError::Unavailable(
                    "the supervisor is shutting down".to_owned(),
                ));
            }
            if st.queue.iter().any(|q| q.turn == *turn)
                || st.active.get(session).is_some_and(|a| a.turn_id == *turn)
            {
                return Ok(());
            }
            if st.queue.len() >= self.config.max_queued {
                return Err(PortError::Unavailable(
                    "the scheduler queue is full".to_owned(),
                ));
            }
            st.next_seq += 1;
            let seq = st.next_seq;
            st.queue.push(QueuedTurn {
                seq,
                session: *session,
                turn: *turn,
                ordinal: stored.value.ordinal.get(),
                queued_at: self.now(),
            });
        }
        self.refresh_gauges();
        self.dispatch().await;
        Ok(())
    }

    fn check_admission(&self, session: &SessionId, turn: &TurnId) -> PortResult<()> {
        let st = lock(&self.state);
        if st.stopped {
            return Err(PortError::Unavailable(
                "the supervisor is shutting down".to_owned(),
            ));
        }
        if st.queue.len() >= self.config.max_queued
            && !st.queue.iter().any(|q| q.turn == *turn)
            && !st.active.get(session).is_some_and(|a| a.turn_id == *turn)
        {
            return Err(PortError::Unavailable(
                "the scheduler queue is full".to_owned(),
            ));
        }
        Ok(())
    }

    pub(super) fn withdraw_turn(&self, session: &SessionId, turn: &TurnId) {
        lock(&self.state)
            .queue
            .retain(|q| !(q.session == *session && q.turn == *turn));
        self.refresh_gauges();
    }

    /// Stop the active turn of `session` with `mode` and wait (bounded).
    async fn stop_active(
        &self,
        session: &SessionId,
        expect: Option<&TurnId>,
        mode: CancelMode,
    ) -> Option<StopResult> {
        let (worker, token) = {
            let mut st = lock(&self.state);
            let ar = st.active.get_mut(session)?;
            if expect.is_some_and(|t| *t != ar.turn_id) {
                return None;
            }
            ar.stopping.get_or_insert(mode);
            (ar.worker, ar.token)
        };
        let endpoint = self.endpoint(&worker)?;
        let result = endpoint.stop_turn(session, mode).await;
        tracing::debug!(
            component = "supervisor",
            session_id = %token.session_id,
            runtime_id = %token.runtime_id,
            ?mode,
            ?result,
            "stop requested"
        );
        Some(result)
    }

    pub(super) async fn interrupt(
        &self,
        session: &SessionId,
        turn: &TurnId,
    ) -> PortResult<ControlAck> {
        Ok(
            match self
                .stop_active(session, Some(turn), CancelMode::Interrupt)
                .await
            {
                Some(_) => ControlAck::Delivered,
                None => ControlAck::NoRuntime,
            },
        )
    }

    pub(super) async fn cancel(&self, session: &SessionId) -> PortResult<ControlAck> {
        let withdrawn = {
            let mut st = lock(&self.state);
            let before = st.queue.len();
            st.queue.retain(|q| q.session != *session);
            before != st.queue.len()
        };
        self.refresh_gauges();
        let stopped = self.stop_active(session, None, CancelMode::Cancel).await;
        Ok(if withdrawn || stopped.is_some() {
            ControlAck::Delivered
        } else {
            ControlAck::NoRuntime
        })
    }

    pub(super) async fn terminate(
        self: &Arc<Self>,
        session: &SessionId,
        runtime: &RuntimeId,
        reason: Option<&str>,
    ) -> PortResult<ControlAck> {
        let active_runtime = lock(&self.state)
            .active
            .get(session)
            .map(|a| a.token.runtime_id);
        let mut delivered = false;
        if active_runtime == Some(*runtime) {
            delivered = self
                .stop_active(session, None, CancelMode::Interrupt)
                .await
                .is_some();
        }
        // Whether or not a worker held it, the runtime record ends now.
        let why = reason.unwrap_or("terminated on request").to_owned();
        let rt = match self.ports.runtimes.get(runtime).await {
            Ok(r) => r,
            Err(PortError::NotFound { .. }) => return Ok(ControlAck::NoRuntime),
            Err(e) => return Err(e),
        };
        if rt.session_id != *session {
            return Err(PortError::Constraint(
                "the runtime does not belong to the session".to_owned(),
            ));
        }
        if self.take_active_if(session, runtime).await {
            delivered = true;
        }
        let changed = if rt.status == RuntimeStatus::Failed || rt.status.is_terminal() {
            false
        } else {
            let lease = self.ports.leases.get(session).await?;
            if let Some(l) = lease
                && l.token.runtime_id == *runtime
            {
                let _ = self.ports.leases.release(&l.token, self.now()).await;
            }
            self.finalize_runtime(runtime, &Finalize::Terminated(why))
                .await?
        };
        self.bump();
        Ok(if delivered || changed {
            ControlAck::Delivered
        } else {
            ControlAck::NoRuntime
        })
    }

    async fn take_active_if(&self, session: &SessionId, runtime: &RuntimeId) -> bool {
        let matches = lock(&self.state)
            .active
            .get(session)
            .is_some_and(|a| a.token.runtime_id == *runtime);
        if matches {
            self.take_active(session).await.is_some()
        } else {
            false
        }
    }

    pub(super) fn deliver_input(
        &self,
        session: &SessionId,
        turn: &TurnId,
        text: &str,
    ) -> ControlAck {
        let worker = {
            let st = lock(&self.state);
            match st.active.get(session) {
                Some(a) if a.turn_id == *turn => a.worker,
                _ => return ControlAck::NoRuntime,
            }
        };
        let Some(endpoint) = self.endpoint(&worker) else {
            return ControlAck::NoRuntime;
        };
        match endpoint.deliver(session, SteerMessage::Input(text.to_owned())) {
            Ok(()) => ControlAck::Delivered,
            // Full or closing: the input is durable and the runner sees it when
            // it next reads the transcript.
            Err(_) => ControlAck::NoRuntime,
        }
    }

    pub(super) async fn approval_resolved(
        self: &Arc<Self>,
        session: &SessionId,
        approval: &ApprovalRequest,
    ) -> PortResult<()> {
        let worker = lock(&self.state).active.get(session).map(|a| a.worker);
        if let Some(worker) = worker {
            // A runner still waits inline: wake it. It re-reads the approval.
            if let Some(ep) = self.endpoint(&worker) {
                let _ = ep.deliver(session, SteerMessage::ApprovalResolved(approval.id));
            }
            return Ok(());
        }
        if approval.status == ApprovalStatus::Pending {
            return Ok(());
        }
        // Parked: no runtime waits. Offer the session for resumption; the
        // resume path re-checks that nothing else is pending.
        lock(&self.state).resumes.insert(*session);
        self.dispatch().await;
        Ok(())
    }
}
