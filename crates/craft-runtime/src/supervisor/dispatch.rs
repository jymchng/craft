//! Scheduling: the bounded queue, worker selection and the launch of new and
//! resumed turns.
//!
//! One dispatch round is serialized by `dispatch_lock`, so assignment order is
//! deterministic; the durable gates (`RuntimeRepo::create`, `LeaseRepo::issue`,
//! `TurnRepo::acquire_turn_lease`) are what actually guarantee *one active turn
//! and one live lease per session*, even if two supervisors raced.

use std::path::PathBuf;
use std::sync::Arc;

use craft_application::ports::{
    AppendOptions, MAX_PAGE_LIMIT, PageRequest, PortError, PortResult, Precondition, WriteBatch,
};
use craft_domain::entities::{
    Execution, ExecutionKind, ExecutionLease, FencingToken, Runtime, Session, Turn, Worker,
};
use craft_domain::events::EventPayload;
use craft_domain::events::NewEvent;
use craft_domain::events::payloads::{
    ExecutionCreatedPayload, ExecutionRecoveredPayload, ExecutionRefPayload, RuntimeCreatedPayload,
    RuntimeRestartedPayload, RuntimeStartedPayload, SessionStatusChangedPayload,
    WorkerAssignedPayload, WorkerLeasePayload, WorkerRecoveredPayload,
};
use craft_domain::ids::{ExecutionId, SessionId, TurnId};
use craft_domain::sequence::Generation;
use craft_domain::state::{ExecutionStatus, SessionStatus, TurnStatus};

use super::inner::{ActiveRuntime, Finalize, QueuedTurn, Skipped, SupInner, lock, svc};
use crate::seam::{TurnAssignment, WorkspaceRef};
use crate::worker::WorkerEndpoint;

/// What one launch attempt did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Launched {
    Started,
    /// Nothing to do any more (already running, cancelled, ...).
    Dropped,
    /// Cannot start now (another turn/runtime holds the session); retry later.
    Blocked,
    /// No worker has a free slot.
    NoWorker,
}

enum Work {
    Resume(SessionId),
    Turn(QueuedTurn),
}

enum Plan {
    NewTurn,
    Resume { runtime: Option<Box<Runtime>> },
}

enum ExecChange {
    Unchanged(Execution),
    Created(Execution),
    Recovered(Execution),
}

impl ExecChange {
    fn execution(&self) -> &Execution {
        match self {
            Self::Unchanged(e) | Self::Created(e) | Self::Recovered(e) => e,
        }
    }
}

impl SupInner {
    /// Hand out as much queued and resumable work as capacity allows.
    pub(super) async fn dispatch(self: &Arc<Self>) {
        let _guard = self.dispatch_lock.lock().await;
        let mut skipped = Skipped::default();
        loop {
            {
                let st = lock(&self.state);
                if st.stopped
                    || self.root.is_cancelled()
                    || st.active.len() >= self.config.max_concurrent_runtimes
                {
                    break;
                }
            }
            let Some(work) = self.next_work(&skipped) else {
                break;
            };
            let (session, result) = match &work {
                Work::Resume(s) => (*s, self.resume_session(s).await),
                Work::Turn(q) => (q.session, self.start_turn(q).await),
            };
            match result {
                Ok(Launched::Started) => {
                    if let Work::Turn(q) = &work {
                        let waited = (self.now() - q.queued_at).num_milliseconds() as f64 / 1000.0;
                        self.metrics.queue_latency(waited);
                    }
                    self.forget(&work);
                }
                Ok(Launched::Dropped) => self.forget(&work),
                Ok(Launched::Blocked) => {
                    skipped.sessions.insert(session);
                }
                Ok(Launched::NoWorker) => break,
                Err(e) => {
                    tracing::warn!(
                        component = "supervisor",
                        session_id = %session,
                        error = %e,
                        "launch failed"
                    );
                    if e.is_transient() {
                        // Fail closed: the store is unhealthy, stop granting
                        // leases until the next trigger.
                        break;
                    }
                    skipped.sessions.insert(session);
                }
            }
        }
        drop(_guard);
        self.refresh_gauges();
        self.bump();
    }

    fn next_work(&self, skipped: &Skipped) -> Option<Work> {
        let st = lock(&self.state);
        for s in &st.resumes {
            if !skipped.sessions.contains(s) && !st.active.contains_key(s) {
                return Some(Work::Resume(*s));
            }
        }
        let mut sorted: Vec<&QueuedTurn> = st.queue.iter().collect();
        sorted.sort_by_key(|q| q.seq);
        for q in &sorted {
            if skipped.sessions.contains(&q.session) || st.active.contains_key(&q.session) {
                continue;
            }
            let lowest = st
                .queue
                .iter()
                .filter(|o| o.session == q.session)
                .map(|o| o.ordinal)
                .min();
            if lowest == Some(q.ordinal) {
                return Some(Work::Turn((*q).clone()));
            }
        }
        None
    }

    fn forget(&self, work: &Work) {
        let mut st = lock(&self.state);
        match work {
            Work::Resume(s) => {
                st.resumes.remove(s);
            }
            Work::Turn(q) => st.queue.retain(|e| e.seq != q.seq),
        }
    }

    async fn start_turn(self: &Arc<Self>, q: &QueuedTurn) -> PortResult<Launched> {
        let turn = match self.ports.turns.get(&q.turn).await {
            Ok(t) => t.value,
            Err(PortError::NotFound { .. }) => return Ok(Launched::Dropped),
            Err(e) => return Err(e),
        };
        if turn.status != TurnStatus::Queued {
            return Ok(Launched::Dropped);
        }
        let session = self.ports.sessions.get(&q.session).await?.value;
        if session.status == SessionStatus::Cancelled {
            return Ok(Launched::Dropped);
        }
        // Order: concurrent `turn.start` calls hand their turns over in any
        // order. A turn must never overtake an earlier queued turn whose
        // `enqueue` has not arrived yet; that turn's own enqueue (or the next
        // recovery pass) triggers the dispatch that runs it first.
        if self.has_earlier_queued_turn(&q.session, &turn).await? {
            return Ok(Launched::Blocked);
        }
        if self.ports.turns.active_turn(&q.session).await?.is_some()
            || self
                .ports
                .runtimes
                .current_for_session(&q.session)
                .await?
                .is_some()
        {
            return Ok(Launched::Blocked);
        }
        let Some((worker, endpoint)) = self.reserve_worker().await? else {
            return Ok(Launched::NoWorker);
        };
        let worker_id = worker.id;
        match self
            .launch(worker, endpoint, session, turn, Plan::NewTurn)
            .await
        {
            Ok(()) => Ok(Launched::Started),
            Err(e) => {
                let _ = self.ports.workers.release_slot(&worker_id).await;
                if e.is_race() {
                    return Ok(Launched::Blocked);
                }
                Err(e)
            }
        }
    }

    async fn has_earlier_queued_turn(&self, session: &SessionId, turn: &Turn) -> PortResult<bool> {
        let mut page = PageRequest::first(MAX_PAGE_LIMIT);
        loop {
            let p = self.ports.turns.list_by_session(session, &page).await?;
            if p.items.iter().any(|t| {
                t.value.id != turn.id
                    && t.value.ordinal < turn.ordinal
                    && t.value.status == TurnStatus::Queued
            }) {
                return Ok(true);
            }
            match p.next_cursor {
                Some(c) => page = PageRequest::after(c, MAX_PAGE_LIMIT),
                None => return Ok(false),
            }
        }
    }

    pub(super) async fn resume_session(
        self: &Arc<Self>,
        session_id: &SessionId,
    ) -> PortResult<Launched> {
        if lock(&self.state).active.contains_key(session_id) {
            return Ok(Launched::Dropped);
        }
        let session = self.ports.sessions.get(session_id).await?.value;
        if !matches!(
            session.status,
            SessionStatus::Recovering | SessionStatus::WaitingForApproval | SessionStatus::Running
        ) {
            return Ok(Launched::Dropped);
        }
        let Some(turn) = self.ports.turns.active_turn(session_id).await? else {
            return Ok(Launched::Dropped);
        };
        let turn = turn.value;
        if !self
            .ports
            .approvals
            .list_pending(session_id)
            .await?
            .is_empty()
        {
            // Pending approvals stay pending; the turn resumes when they resolve.
            return Ok(Launched::Dropped);
        }
        let plan = match self.ports.runtimes.current_for_session(session_id).await? {
            None => Plan::Resume { runtime: None },
            Some(rt) if rt.status == craft_domain::state::RuntimeStatus::Recovering => {
                Plan::Resume {
                    runtime: Some(Box::new(rt)),
                }
            }
            // A live runtime owned by someone else (an out-of-process worker
            // that may still be alive): never steal it; lease expiry decides.
            Some(_) => return Ok(Launched::Blocked),
        };
        let Some((worker, endpoint)) = self.reserve_worker().await? else {
            return Ok(Launched::NoWorker);
        };
        let worker_id = worker.id;
        match self.launch(worker, endpoint, session, turn, plan).await {
            Ok(()) => Ok(Launched::Started),
            Err(e) => {
                let _ = self.ports.workers.release_slot(&worker_id).await;
                if e.is_race() {
                    return Ok(Launched::Blocked);
                }
                Err(e)
            }
        }
    }

    async fn ensure_execution(
        &self,
        session: &SessionId,
        turn: TurnId,
        checkpoint: Option<craft_domain::ids::CheckpointId>,
    ) -> PortResult<ExecChange> {
        let now = self.now();
        for e in self.ports.executions.list_active(session).await? {
            if e.value.trigger_turn_id == Some(turn) {
                let mut ex = e.value;
                if ex.status == ExecutionStatus::Interrupted {
                    ex.recover(now).map_err(PortError::from)?;
                    let _ = checkpoint;
                    return Ok(ExecChange::Recovered(ex));
                }
                return Ok(ExecChange::Unchanged(ex));
            }
        }
        let mut latest: Option<Execution> = None;
        let mut page = PageRequest::first(MAX_PAGE_LIMIT);
        loop {
            let p = self
                .ports
                .executions
                .list_by_session(session, &page)
                .await?;
            if let Some(last) = p.items.into_iter().last() {
                latest = Some(last.value);
            }
            match p.next_cursor {
                Some(c) => page = PageRequest::after(c, MAX_PAGE_LIMIT),
                None => break,
            }
        }
        let version = self.config.runtime_version.clone();
        let mut ex = match latest {
            None => Execution::initial(*session, version, now),
            Some(parent) => Execution::derived(&parent, ExecutionKind::Continuation, version, now),
        }
        .map_err(PortError::from)?;
        ex.trigger_turn_id = Some(turn);
        ex.start(now).map_err(PortError::from)?;
        Ok(ExecChange::Created(ex))
    }

    /// Create (or replace) the runtime, issue the lease, commit the launch
    /// events, take the turn and hand the assignment to the worker.
    ///
    /// `Err` means nothing is active and the caller must release the worker's
    /// slot. After the assignment is registered, failures are handled by
    /// recovery and `Ok` is returned.
    #[allow(clippy::too_many_lines)]
    async fn launch(
        self: &Arc<Self>,
        worker: Worker,
        endpoint: Arc<dyn WorkerEndpoint>,
        session: Session,
        turn: Turn,
        plan: Plan,
    ) -> PortResult<()> {
        let now = self.now();
        let resume = matches!(plan, Plan::Resume { .. });
        let workspace = self.ports.workspaces.get(&session.workspace_id).await?;
        let executor_id = workspace
            .executor_id
            .or_else(|| worker.executor_ids.first().copied())
            .unwrap_or(self.default_executor);

        // ---- runtime record (created, or generation-bumped) ---------------
        let (mut rt, previous_generation): (Runtime, Option<Generation>) = match plan {
            Plan::NewTurn | Plan::Resume { runtime: None } => {
                let mut rt = Runtime::new(session.id, Some(executor_id), now);
                rt.assign_worker(worker.id).map_err(PortError::from)?;
                rt.begin_start().map_err(PortError::from)?;
                self.ports.runtimes.create(rt.clone()).await?;
                (rt, None)
            }
            Plan::Resume { runtime: Some(old) } => {
                let previous = old.generation;
                let rt = self
                    .ports
                    .runtimes
                    .bump_generation(&old.id, previous, worker.id)
                    .await?;
                (rt, Some(previous))
            }
        };
        let token = rt
            .fencing_token()
            .ok_or_else(|| PortError::Other("runtime has no worker after assignment".to_owned()))?;
        let lease =
            ExecutionLease::issue(token, now, self.config.lease_ttl).map_err(PortError::from)?;
        if let Err(e) = self.ports.leases.issue(lease, now).await {
            self.abort_launch(&rt, &token, resume, &session.id).await;
            return Err(e);
        }

        // ---- one batch: runtime Running + execution + session + events ----
        let committed = self
            .commit_launch(
                &mut rt,
                &session,
                &turn,
                &worker,
                executor_id,
                previous_generation,
                &lease,
                resume,
            )
            .await;
        let execution_id = match committed {
            Ok(id) => id,
            Err(e) => {
                self.abort_launch(&rt, &token, resume, &session.id).await;
                return Err(e);
            }
        };

        // ---- take the single execution slot of the session ----------------
        if !resume
            && let Err(e) = self
                .turns
                .begin_execution(&self.operator, &token, &turn.id)
                .await
                .map_err(svc)
        {
            self.abort_launch(&rt, &token, false, &session.id).await;
            return Err(e);
        }

        // ---- hand over ----------------------------------------------------
        lock(&self.state).active.insert(
            session.id,
            ActiveRuntime {
                token,
                turn_id: turn.id,
                worker: worker.id,
                assigned_at: now,
                stopping: None,
            },
        );
        self.refresh_gauges();
        if resume {
            self.metrics.recovery("resumed");
        }
        let assignment = TurnAssignment {
            token,
            turn_id: turn.id,
            execution_id,
            workspace: WorkspaceRef {
                workspace_id: workspace.id,
                root: PathBuf::from(&workspace.working_directory),
                executor_id,
            },
            resume,
            activated_skills: turn.activated_skills.clone(),
        };
        tracing::info!(
            component = "supervisor",
            session_id = %session.id,
            runtime_id = %rt.id,
            worker_id = %worker.id,
            generation = rt.generation.get(),
            resume,
            "turn assigned"
        );
        if let Err(e) = endpoint.assign(assignment) {
            tracing::warn!(
                component = "supervisor",
                session_id = %session.id,
                worker_id = %worker.id,
                reason = ?e,
                "worker rejected the assignment; recovering the runtime"
            );
            if matches!(e, crate::worker::AssignError::Closed(_)) {
                lock(&self.state).endpoints.remove(&worker.id);
            }
            // The turn is already durably taken: treat the worker as lost for
            // it. No dispatch from here (we hold the dispatch lock).
            if let Err(e) = self
                .fence_and_recover(session.id, "assignment_rejected", Some(worker.id))
                .await
            {
                tracing::warn!(component = "supervisor", error = %e, "recovery after rejected assignment failed");
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn commit_launch(
        &self,
        rt: &mut Runtime,
        session: &Session,
        turn: &Turn,
        worker: &Worker,
        executor_id: craft_domain::ids::ExecutorId,
        previous_generation: Option<Generation>,
        lease: &ExecutionLease,
        resume: bool,
    ) -> PortResult<ExecutionId> {
        let now = self.now();
        let change = self
            .ensure_execution(&session.id, turn.id, rt.checkpoint_id)
            .await?;
        let execution_id = change.execution().id;
        rt.mark_running(now).map_err(PortError::from)?;
        let mut events: Vec<NewEvent> = vec![match previous_generation {
            None => self.runtime_event(
                rt,
                EventPayload::RuntimeCreated(RuntimeCreatedPayload {
                    worker_id: Some(worker.id),
                    executor_id: Some(executor_id),
                }),
            )?,
            Some(previous) => self.runtime_event(
                rt,
                EventPayload::RuntimeRestarted(RuntimeRestartedPayload {
                    previous_generation: previous,
                    new_generation: rt.generation,
                    worker_id: worker.id,
                    checkpoint_id: rt.checkpoint_id,
                }),
            )?,
        }];
        events.push(self.runtime_event(
            rt,
            EventPayload::WorkerAssigned(WorkerAssignedPayload {
                worker_id: worker.id,
                runtime_id: rt.id,
                generation: rt.generation,
            }),
        )?);
        events.push(self.runtime_event(
            rt,
            EventPayload::WorkerLeaseAcquired(WorkerLeasePayload {
                worker_id: worker.id,
                runtime_id: rt.id,
                generation: rt.generation,
                expires_at: lease.expires_at,
            }),
        )?);
        events.push(self.runtime_event(
            rt,
            EventPayload::RuntimeStarted(RuntimeStartedPayload {
                worker_id: worker.id,
            }),
        )?);
        if previous_generation.is_some() {
            events.push(self.runtime_event(
                rt,
                EventPayload::WorkerRecovered(WorkerRecoveredPayload {
                    worker_id: worker.id,
                    runtime_id: Some(rt.id),
                }),
            )?);
        }
        let mut batch = WriteBatch::new().runtime(rt.clone(), Some(rt.generation));
        match &change {
            ExecChange::Created(ex) => {
                events.push(
                    self.runtime_event(
                        rt,
                        EventPayload::ExecutionCreated(ExecutionCreatedPayload {
                            execution_id: ex.id,
                            kind: ex.kind,
                            parent_execution_id: ex.parent_execution_id,
                            runtime_version: ex.runtime_version.clone(),
                        }),
                    )?
                    .with_execution(ex.id),
                );
                events.push(
                    self.runtime_event(
                        rt,
                        EventPayload::ExecutionStarted(ExecutionRefPayload {
                            execution_id: ex.id,
                        }),
                    )?
                    .with_execution(ex.id),
                );
                batch = batch.execution(ex.clone());
            }
            ExecChange::Recovered(ex) => {
                events.push(
                    self.runtime_event(
                        rt,
                        EventPayload::ExecutionRecovered(ExecutionRecoveredPayload {
                            execution_id: ex.id,
                            checkpoint_id: rt.checkpoint_id,
                            operations_requiring_intervention: 0,
                        }),
                    )?
                    .with_execution(ex.id),
                );
                batch = batch.execution(ex.clone());
            }
            ExecChange::Unchanged(_) => {}
        }
        if resume {
            let stored = self.ports.sessions.get(&session.id).await?;
            let mut s = stored.value.clone();
            if matches!(
                s.status,
                SessionStatus::Recovering | SessionStatus::WaitingForApproval
            ) {
                let from = s.status;
                s.transition(SessionStatus::Running, now)
                    .map_err(PortError::from)?;
                events.push(self.event(
                    s.id,
                    EventPayload::SessionStatusChanged(SessionStatusChangedPayload {
                        from,
                        to: SessionStatus::Running,
                        reason: Some("runtime resumed".to_owned()),
                    }),
                )?);
            }
            s.assign_runtime(Some(rt.id), now);
            batch = batch.session(s, Precondition::Revision(stored.revision));
            let stored_turn = self.ports.turns.get(&turn.id).await?;
            if stored_turn.value.status == TurnStatus::WaitingForApproval {
                let mut t = stored_turn.value.clone();
                t.transition(TurnStatus::Running, now)
                    .map_err(PortError::from)?;
                batch = batch.turn(t, Precondition::Revision(stored_turn.revision));
            }
        }
        let events = events
            .into_iter()
            .map(|e| e.with_turn(turn.id))
            .collect::<Vec<_>>();
        batch = batch.append_events(session.id, events, AppendOptions::default());
        self.ports.uow.commit(batch).await?;
        Ok(execution_id)
    }

    /// Undo a launch that did not complete: the runtime ends, the lease is
    /// handed back, and a resume is re-offered.
    async fn abort_launch(
        &self,
        rt: &Runtime,
        token: &FencingToken,
        resume: bool,
        session: &SessionId,
    ) {
        if let Err(e) = self
            .finalize_runtime(&rt.id, &Finalize::Terminated("launch aborted".to_owned()))
            .await
        {
            tracing::warn!(component = "supervisor", error = %e, "runtime finalize after aborted launch failed");
        }
        let _ = self.ports.leases.release(token, self.now()).await;
        if resume {
            lock(&self.state).resumes.insert(*session);
        }
    }
}
