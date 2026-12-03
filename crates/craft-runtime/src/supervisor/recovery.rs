//! Fencing, recovery and the startup pass (PRD 01 §7.4, AC-007/008).
//!
//! The recovery algorithm for a lost runtime:
//!
//! 1. **Stop the local run** (in-process workers): the endpoint is told to
//!    abandon the turn; it writes nothing.
//! 2. **Fence.** The lease is released (or already expired) so the old worker's
//!    token no longer validates, and the runtime leaves the states that accept
//!    worker writes (`Recovering`). The generation is bumped later, at the
//!    moment a replacement worker is chosen
//!    ([`RuntimeRepo::bump_generation`](craft_application::ports::RuntimeRepo::bump_generation),
//!    a compare-and-set), so even a worker that wakes up afterwards is fenced
//!    out by the generation.
//! 3. **Classify and mark** with the application [`RecoveryService`]: in-flight
//!    operations go through `classify_incomplete`; anything that may have
//!    changed the outside world without a recorded outcome (a side-effecting
//!    tool that was `running`, a live process) makes the session `Interrupted`
//!    ("needs intervention"). Nothing is re-run here.
//! 4. **Settle runtimes**: intervention -> runtime `Failed` (unrecoverable);
//!    pending approval -> runtime `Terminated` (the approval stays pending);
//!    otherwise the session joins the resume set and the next dispatch gives it
//!    a replacement worker with `resume = true`.

use std::collections::HashSet;
use std::sync::Arc;

use craft_application::ports::{
    AppendOptions, MAX_PAGE_LIMIT, PageRequest, PortError, PortResult, Precondition, SessionFilter,
    SessionQuery, WriteBatch,
};
use craft_application::services::RecoveryReport;
use craft_domain::entities::{ErrorInfo, Runtime};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{
    RuntimeRecoveringPayload, SessionStatusChangedPayload, WorkerLeasePayload, WorkerLostPayload,
};
use craft_domain::ids::{SessionId, WorkerId};
use craft_domain::state::{RuntimeStatus, SessionStatus, TurnStatus, WorkerStatus};

use super::inner::{ActiveRuntime, Finalize, SupInner, lock};
use crate::worker::{CancelMode, REQUIRES_INTERVENTION_CODE};

/// What [`RuntimeSupervisor::recover_on_startup`](super::RuntimeSupervisor::recover_on_startup) did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StartupReport {
    /// Sessions looked at.
    pub sessions_scanned: usize,
    /// Runtimes of workers that did not survive the restart (fenced).
    pub foreign_runtimes_fenced: Vec<craft_domain::ids::RuntimeId>,
    /// Workers recorded as lost.
    pub workers_lost: Vec<WorkerId>,
    /// Result of the application-level recovery pass.
    pub recovery: RecoveryReport,
    /// Sessions that will be resumed on a replacement runtime.
    pub resumes_scheduled: Vec<SessionId>,
    /// Queued turns re-offered to the scheduler.
    pub turns_requeued: usize,
    /// Managed process records marked lost during reconciliation.
    pub processes_reconciled: usize,
    /// Runtimes of settled sessions that were closed.
    pub orphan_runtimes_closed: usize,
}

impl SupInner {
    /// Make `session`'s runtime unusable by its current worker and arrange its
    /// recovery. Idempotent. Never dispatches (callers do), so it is safe to
    /// call from inside a dispatch round.
    pub(super) async fn fence_and_recover(
        self: &Arc<Self>,
        session: SessionId,
        reason: &str,
        lost_worker: Option<WorkerId>,
    ) -> PortResult<()> {
        let now = self.now();
        // 1. Stop the local run; a zombie must not keep writing or burning CPU.
        let active = lock(&self.state).active.get(&session).cloned();
        if let Some(ar) = &active
            && let Some(ep) = self.endpoint(&ar.worker)
        {
            let _ = tokio::time::timeout(
                self.config.abandon_wait,
                ep.stop_turn(&session, CancelMode::Abandon),
            )
            .await;
        }
        self.take_active(&session).await;

        let Some(rt) = self.ports.runtimes.current_for_session(&session).await? else {
            self.offer_resume_if_recovering(&session).await?;
            return Ok(());
        };

        // 2. Record what happened and fence the lease.
        let lease = self.ports.leases.get(&session).await?;
        let worker = lost_worker.or(rt.worker_id);
        let mut events = Vec::new();
        if let Some(w) = worker {
            events.push(self.runtime_event(
                &rt,
                EventPayload::WorkerLost(WorkerLostPayload {
                    worker_id: w,
                    runtime_id: Some(rt.id),
                    last_heartbeat_at: rt.heartbeat_at,
                    reason: Some(reason.to_owned()),
                }),
            )?);
        }
        if let (Some(l), Some(w)) = (lease, worker)
            && l.is_expired(now)
        {
            events.push(self.runtime_event(
                &rt,
                EventPayload::WorkerLeaseExpired(WorkerLeasePayload {
                    worker_id: w,
                    runtime_id: rt.id,
                    generation: l.token.generation,
                    expires_at: l.expires_at,
                }),
            )?);
        }
        if !events.is_empty() {
            self.ports
                .events
                .append(&session, events, AppendOptions::default())
                .await?;
        }
        if let Some(l) = lease
            && !l.is_expired(now)
        {
            // A live lease must be revoked or the recovery pass would treat
            // the runtime as healthy.
            if let Err(e) = self.ports.leases.release(&l.token, now).await
                && !e.is_race()
            {
                return Err(e);
            }
        }

        // 3. Classify and mark.
        self.metrics.worker_restart(reason);
        let report = self
            .recovery
            .recover(&self.operator)
            .await
            .map_err(super::inner::svc)?;
        self.settle_recovered(&report).await?;

        // A runtime that never got past `Starting` is not touched by the
        // application pass: close it so the session can start a fresh one.
        if let Some(rt2) = self.ports.runtimes.current_for_session(&session).await?
            && rt2.status == RuntimeStatus::Starting
        {
            self.finalize_runtime(
                &rt2.id,
                &Finalize::Terminated("start interrupted by a lost worker".to_owned()),
            )
            .await?;
        }
        self.offer_resume_if_recovering(&session).await?;
        Ok(())
    }

    async fn offer_resume_if_recovering(&self, session: &SessionId) -> PortResult<()> {
        let s = self.ports.sessions.get(session).await?;
        if s.value.status == SessionStatus::Recovering {
            lock(&self.state).resumes.insert(*session);
        }
        Ok(())
    }

    /// Settle every runtime the application recovery pass moved to
    /// `Recovering`.
    pub(super) async fn settle_recovered(&self, report: &RecoveryReport) -> PortResult<()> {
        for id in &report.runtimes_recovering {
            let rt = match self.ports.runtimes.get(id).await {
                Ok(rt) => rt,
                Err(PortError::NotFound { .. }) => continue,
                Err(e) => return Err(e),
            };
            self.settle_recovering_runtime(&rt).await?;
        }
        Ok(())
    }

    /// Decide what a `Recovering` runtime becomes, from the session's state.
    pub(super) async fn settle_recovering_runtime(&self, rt: &Runtime) -> PortResult<()> {
        if rt.status != RuntimeStatus::Recovering {
            return Ok(());
        }
        let session = self.ports.sessions.get(&rt.session_id).await?.value;
        match session.status {
            SessionStatus::Interrupted => {
                self.metrics.recovery("requires_intervention");
                self.finalize_runtime(
                    &rt.id,
                    &Finalize::Unrecoverable(ErrorInfo::new(
                        REQUIRES_INTERVENTION_CODE,
                        "an operation with unknown side effects was in flight; a human must decide",
                    )),
                )
                .await?;
            }
            SessionStatus::WaitingForApproval => {
                self.metrics.recovery("parked");
                self.finalize_runtime(
                    &rt.id,
                    &Finalize::Terminated("parked on a pending approval".to_owned()),
                )
                .await?;
            }
            SessionStatus::Recovering => {
                lock(&self.state).resumes.insert(session.id);
            }
            _ => {
                self.finalize_runtime(
                    &rt.id,
                    &Finalize::Terminated("session is no longer active".to_owned()),
                )
                .await?;
            }
        }
        Ok(())
    }

    /// Persist that a runtime was stopped by a shutdown: the runtime goes to
    /// `Recovering`, a running session to `Recovering`, the lease is handed
    /// back. The turn itself is untouched so the session resumes after restart.
    pub(super) async fn mark_runtime_for_recovery(
        &self,
        session: SessionId,
        active: &ActiveRuntime,
        reason: &str,
    ) -> PortResult<()> {
        self.take_active(&session).await;
        let rt = self.ports.runtimes.get(&active.token.runtime_id).await?;
        if matches!(rt.status, RuntimeStatus::Running | RuntimeStatus::Stalled) {
            let mut next = rt.clone();
            next.begin_recovery().map_err(PortError::from)?;
            let stored = self.ports.sessions.get(&session).await?;
            let mut s = stored.value.clone();
            let mut events = vec![self.runtime_event(
                &rt,
                EventPayload::RuntimeRecovering(RuntimeRecoveringPayload {
                    reason: reason.to_owned(),
                }),
            )?];
            if s.status == SessionStatus::Running {
                s.transition(SessionStatus::Recovering, self.now())
                    .map_err(PortError::from)?;
                events.push(self.event(
                    session,
                    EventPayload::SessionStatusChanged(SessionStatusChangedPayload {
                        from: SessionStatus::Running,
                        to: SessionStatus::Recovering,
                        reason: Some(reason.to_owned()),
                    }),
                )?);
            }
            let batch = WriteBatch::new()
                .runtime(next, Some(rt.generation))
                .session(s, Precondition::Revision(stored.revision))
                .append_events(session, events, AppendOptions::default());
            self.ports.uow.commit(batch).await?;
        }
        let _ = self.ports.leases.release(&active.token, self.now()).await;
        self.metrics.recovery("marked_for_recovery");
        self.marked
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// The startup pass (PRD 01 §7.4, AC-008). Idempotent.
    #[allow(clippy::too_many_lines)]
    pub(super) async fn recover_on_startup(self: &Arc<Self>) -> PortResult<StartupReport> {
        let mut report = StartupReport::default();
        let now = self.now();

        // ---- survey --------------------------------------------------------
        let sessions = self.survey_sessions().await?;
        report.sessions_scanned = sessions.len();
        let mut runtimes: Vec<Runtime> = Vec::new();
        for id in &sessions {
            if let Some(rt) = self.ports.runtimes.current_for_session(id).await? {
                runtimes.push(rt);
            }
        }

        // ---- fence runtimes of workers that did not survive -----------------
        if self.config.assume_foreign_workers_dead {
            let known: HashSet<WorkerId> = lock(&self.state).endpoints.keys().copied().collect();
            let mut lost: Vec<WorkerId> = Vec::new();
            for rt in &runtimes {
                let foreign = rt.worker_id.is_none_or(|w| !known.contains(&w));
                let live_states = matches!(
                    rt.status,
                    RuntimeStatus::Starting | RuntimeStatus::Running | RuntimeStatus::Stalled
                );
                if !(foreign && live_states) {
                    continue;
                }
                report.foreign_runtimes_fenced.push(rt.id);
                if let Some(w) = rt.worker_id {
                    let ev = self.runtime_event(
                        rt,
                        EventPayload::WorkerLost(WorkerLostPayload {
                            worker_id: w,
                            runtime_id: Some(rt.id),
                            last_heartbeat_at: rt.heartbeat_at,
                            reason: Some("supervisor restarted".to_owned()),
                        }),
                    )?;
                    self.ports
                        .events
                        .append(&rt.session_id, vec![ev], AppendOptions::default())
                        .await?;
                    if !lost.contains(&w) {
                        lost.push(w);
                    }
                }
                if let Some(lease) = self.ports.leases.get(&rt.session_id).await?
                    && !lease.is_expired(now)
                    && let Err(e) = self.ports.leases.release(&lease.token, now).await
                    && !e.is_race()
                {
                    return Err(e);
                }
            }
            for w in lost {
                self.mark_worker_offline(&w).await;
                report.workers_lost.push(w);
            }
        }

        // ---- application recovery: classify, mark, keep approvals pending ---
        report.recovery = self
            .recovery
            .recover(&self.operator)
            .await
            .map_err(super::inner::svc)?;

        // ---- managed processes ---------------------------------------------
        // Runs *after* the application pass on purpose: that pass classifies a
        // live process of an active session as `cannot resume` (needs
        // intervention) and marks it `lost`; reconciling first would erase that
        // signal. What is still live here belongs to settled sessions.
        if let Some(manager) = &self.process_manager {
            let mut known = Vec::new();
            for id in &sessions {
                known.extend(self.ports.processes.list_active(id).await?);
            }
            for r in manager.reconcile(&known).await {
                if !r.changed {
                    continue;
                }
                let Some(old) = known.iter().find(|k| k.id == r.record.id) else {
                    continue;
                };
                match self
                    .ports
                    .processes
                    .update(r.record.clone(), old.status)
                    .await
                {
                    Ok(()) => report.processes_reconciled += 1,
                    Err(e) if e.is_race() => {}
                    Err(e) => return Err(e),
                }
            }
        }

        // ---- settle runtimes ------------------------------------------------
        for rt in &runtimes {
            let fresh = match self.ports.runtimes.get(&rt.id).await {
                Ok(r) => r,
                Err(PortError::NotFound { .. }) => continue,
                Err(e) => return Err(e),
            };
            if fresh.status.is_terminal() {
                continue;
            }
            if fresh.status == RuntimeStatus::Recovering {
                self.settle_recovering_runtime(&fresh).await?;
                continue;
            }
            let session = self.ports.sessions.get(&fresh.session_id).await?.value;
            if !session.status.is_active() {
                self.finalize_runtime(
                    &fresh.id,
                    &Finalize::Terminated("orphaned runtime of a settled session".to_owned()),
                )
                .await?;
                report.orphan_runtimes_closed += 1;
            } else if fresh.status == RuntimeStatus::Starting {
                self.finalize_runtime(
                    &fresh.id,
                    &Finalize::Terminated("start interrupted by a restart".to_owned()),
                )
                .await?;
            }
        }

        // ---- reschedule eligible work ---------------------------------------
        for id in &sessions {
            let s = self.ports.sessions.get(id).await?.value;
            match s.status {
                SessionStatus::Recovering => {
                    lock(&self.state).resumes.insert(*id);
                    report.resumes_scheduled.push(*id);
                }
                SessionStatus::Queued => {
                    let mut page = PageRequest::first(MAX_PAGE_LIMIT);
                    loop {
                        let p = self.ports.turns.list_by_session(id, &page).await?;
                        for t in &p.items {
                            if t.value.status == TurnStatus::Queued {
                                match self.enqueue_turn(id, &t.value.id).await {
                                    Ok(()) => report.turns_requeued += 1,
                                    Err(e) => tracing::warn!(
                                        component = "supervisor",
                                        session_id = %id,
                                        error = %e,
                                        "re-offering a queued turn failed"
                                    ),
                                }
                            }
                        }
                        match p.next_cursor {
                            Some(c) => page = PageRequest::after(c, MAX_PAGE_LIMIT),
                            None => break,
                        }
                    }
                }
                _ => {}
            }
        }
        self.dispatch().await;
        Ok(report)
    }

    /// Sessions that may own execution state.
    async fn survey_sessions(&self) -> PortResult<Vec<SessionId>> {
        let mut out = Vec::new();
        let mut page = PageRequest::first(MAX_PAGE_LIMIT);
        loop {
            let q = SessionQuery {
                filter: SessionFilter {
                    statuses: vec![
                        SessionStatus::Queued,
                        SessionStatus::Running,
                        SessionStatus::WaitingForApproval,
                        SessionStatus::WaitingForInput,
                        SessionStatus::Recovering,
                        SessionStatus::Interrupted,
                        SessionStatus::Completed,
                        SessionStatus::Failed,
                    ],
                    ..SessionFilter::default()
                },
                page: page.clone(),
                ..SessionQuery::default()
            };
            let res = self.ports.sessions.list(&q).await?;
            out.extend(res.items.iter().map(|s| s.value.id));
            match res.next_cursor {
                Some(c) => page = PageRequest::after(c, MAX_PAGE_LIMIT),
                None => return Ok(out),
            }
        }
    }

    /// Record a worker as `Offline` (it lost its lease or never came back).
    pub(super) async fn mark_worker_offline(&self, worker: &WorkerId) {
        let Ok(mut w) = self.ports.workers.get(worker).await else {
            return;
        };
        if w.status == WorkerStatus::Offline {
            return;
        }
        if w.mark_offline().is_ok()
            && let Err(e) = self.ports.workers.update(w).await
        {
            tracing::warn!(component = "supervisor", error = %e, "could not mark worker offline");
        }
    }
}
