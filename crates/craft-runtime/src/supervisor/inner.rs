//! Shared state and record helpers of the supervisor. Everything here is
//! crate-private; the public surface is [`RuntimeSupervisor`](super::RuntimeSupervisor).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use craft_application::ports::{
    AppendOptions, IdGenerator, PortError, PortResult, Precondition, WriteBatch,
};
use craft_application::services::{
    ErrorKind, Ports, Principal, RecoveryService, ServiceError, TurnService,
};
use craft_domain::clock::Clock;
use craft_domain::entities::{ErrorInfo, FencingToken, Runtime, Worker};
use craft_domain::events::payloads::{ErrorPayload, ReasonPayload};
use craft_domain::events::{EventPayload, NewEvent};
use craft_domain::ids::{ExecutorId, RuntimeId, SessionId, TurnId, WorkerId};
use craft_execution::ProcessManager;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::config::SupervisorConfig;
use super::detached::detached_context;
use super::metrics::SupervisorMetrics;
use crate::worker::{
    CancelMode, EventFactory, GatewayConfig, HostEvent, StoreGateway, WorkerEndpoint,
};

/// A runtime this supervisor incarnation has handed to a worker.
#[derive(Debug, Clone)]
pub(super) struct ActiveRuntime {
    pub token: FencingToken,
    pub turn_id: TurnId,
    pub worker: WorkerId,
    pub assigned_at: DateTime<Utc>,
    pub stopping: Option<CancelMode>,
}

/// A turn waiting for a worker.
#[derive(Debug, Clone)]
pub(super) struct QueuedTurn {
    pub seq: u64,
    pub session: SessionId,
    pub turn: TurnId,
    pub ordinal: u64,
    pub queued_at: DateTime<Utc>,
}

#[derive(Default)]
pub(super) struct State {
    pub endpoints: BTreeMap<WorkerId, Arc<dyn WorkerEndpoint>>,
    pub active: HashMap<SessionId, ActiveRuntime>,
    pub queue: Vec<QueuedTurn>,
    pub resumes: BTreeSet<SessionId>,
    pub next_seq: u64,
    pub stopped: bool,
}

pub(super) struct FlushRequest(pub tokio::sync::oneshot::Sender<()>);

/// How a runtime record is finalized.
pub(super) enum Finalize {
    /// Orderly end (`runtime.terminated`).
    Terminated(String),
    /// Abnormal end; `emit` is false when the worker already published
    /// `runtime.failed`.
    Failed { error: ErrorInfo, emit: bool },
    /// Recovery impossible without a human (`runtime.failed`).
    Unrecoverable(ErrorInfo),
}

pub(super) struct SupInner {
    pub ports: Ports,
    pub config: SupervisorConfig,
    pub clock: Arc<dyn Clock>,
    pub factory: EventFactory,
    pub gateway: StoreGateway,
    pub turns: TurnService,
    pub recovery: RecoveryService,
    pub operator: Principal,
    pub metrics: SupervisorMetrics,
    pub process_manager: Option<Arc<ProcessManager>>,
    pub default_executor: ExecutorId,
    pub state: Mutex<State>,
    pub dispatch_lock: tokio::sync::Mutex<()>,
    pub activity: watch::Sender<u64>,
    pub events_tx: mpsc::Sender<HostEvent>,
    pub flush_tx: mpsc::Sender<FlushRequest>,
    pub root: CancellationToken,
    pub delayed: Mutex<JoinSet<()>>,
    pub marked: AtomicUsize,
}

impl fmt::Debug for SupInner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SupInner").finish_non_exhaustive()
    }
}

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Map an application-service error onto the port error the control traits
/// return.
pub(super) fn svc(e: ServiceError) -> PortError {
    let m = e.message().to_owned();
    match e.kind() {
        ErrorKind::NotFound => PortError::NotFound {
            entity: "service_resource",
            id: m,
        },
        ErrorKind::SessionConflict => PortError::Conflict {
            entity: "service",
            expected: "operation allowed in the current state".to_owned(),
            actual: m,
        },
        ErrorKind::Unavailable => PortError::Unavailable(m),
        _ => PortError::Other(m),
    }
}

impl SupInner {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        ports: Ports,
        config: SupervisorConfig,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
        metrics: SupervisorMetrics,
        process_manager: Option<Arc<ProcessManager>>,
        events_tx: mpsc::Sender<HostEvent>,
        flush_tx: mpsc::Sender<FlushRequest>,
    ) -> Self {
        let ctx = detached_context(ports.clone(), Arc::clone(&clock), Arc::clone(&ids));
        let factory = EventFactory::new(Arc::clone(&clock), Arc::clone(&ids));
        let gateway = StoreGateway::new(
            ports.clone(),
            factory.clone(),
            GatewayConfig {
                lease_ttl: config.lease_ttl,
                ..GatewayConfig::default()
            },
        );
        let (activity, _) = watch::channel(0);
        Self {
            ports,
            config,
            clock,
            factory,
            gateway,
            turns: TurnService::new(Arc::clone(&ctx)),
            recovery: RecoveryService::new(ctx),
            operator: Principal::system(),
            metrics,
            process_manager,
            default_executor: ExecutorId::new(),
            state: Mutex::new(State::default()),
            dispatch_lock: tokio::sync::Mutex::new(()),
            activity,
            events_tx,
            flush_tx,
            root: CancellationToken::new(),
            delayed: Mutex::new(JoinSet::new()),
            marked: AtomicUsize::new(0),
        }
    }

    pub(super) fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// Wake everyone waiting on [`RuntimeSupervisor::subscribe`](super::RuntimeSupervisor::subscribe).
    pub(super) fn bump(&self) {
        self.activity.send_modify(|v| *v = v.wrapping_add(1));
    }

    pub(super) fn event(&self, session: SessionId, payload: EventPayload) -> PortResult<NewEvent> {
        self.factory
            .event(self.factory.correlation(), session, payload)
    }

    pub(super) fn runtime_event(
        &self,
        rt: &Runtime,
        payload: EventPayload,
    ) -> PortResult<NewEvent> {
        Ok(self
            .event(rt.session_id, payload)?
            .with_runtime(rt.id, rt.generation))
    }

    pub(super) fn endpoint(&self, worker: &WorkerId) -> Option<Arc<dyn WorkerEndpoint>> {
        lock(&self.state).endpoints.get(worker).cloned()
    }

    pub(super) fn refresh_gauges(&self) {
        let (workers, active, queued) = {
            let st = lock(&self.state);
            (st.endpoints.len(), st.active.len(), st.queue.len())
        };
        self.metrics.set_workers(workers);
        self.metrics.set_active(active);
        self.metrics.set_queued(queued);
    }

    /// Remove the active entry of `session` and return the worker's slot.
    pub(super) async fn take_active(&self, session: &SessionId) -> Option<ActiveRuntime> {
        let ar = lock(&self.state).active.remove(session);
        if let Some(ar) = &ar {
            if let Err(e) = self.ports.workers.release_slot(&ar.worker).await {
                tracing::debug!(component = "supervisor", error = %e, "slot release failed");
            }
            let secs = (self.now() - ar.assigned_at).num_milliseconds() as f64 / 1000.0;
            self.metrics.execution_duration(secs);
        }
        self.refresh_gauges();
        ar
    }

    /// Run `attempt` until it stops losing optimistic races.
    pub(super) async fn retry<T, F, Fut>(&self, mut attempt: F) -> PortResult<T>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = PortResult<T>>,
    {
        let mut n = 0;
        loop {
            n += 1;
            match attempt().await {
                Err(e) if e.is_race() && n < 8 => tokio::task::yield_now().await,
                other => return other,
            }
        }
    }

    /// Finalize a runtime record (idempotent). Returns whether this call
    /// changed it.
    pub(super) async fn finalize_runtime(
        &self,
        id: &RuntimeId,
        how: &Finalize,
    ) -> PortResult<bool> {
        self.retry(|| async {
            let rt = match self.ports.runtimes.get(id).await {
                Ok(r) => r,
                Err(PortError::NotFound { .. }) => return Ok(false),
                Err(e) => return Err(e),
            };
            if rt.status.is_terminal() {
                return Ok(false);
            }
            let now = self.now();
            let mut next = rt.clone();
            let payload = match how {
                Finalize::Terminated(reason) => {
                    match rt.status {
                        craft_domain::state::RuntimeStatus::Starting => next
                            .mark_failed(ErrorInfo::new("runtime.start_aborted", reason), now)
                            .map_err(PortError::from)?,
                        _ => next.mark_terminated(now).map_err(PortError::from)?,
                    }
                    if next.status == craft_domain::state::RuntimeStatus::Failed {
                        EventPayload::RuntimeFailed(ErrorPayload {
                            error: ErrorInfo::new("runtime.start_aborted", reason),
                        })
                    } else {
                        EventPayload::RuntimeTerminated(ReasonPayload {
                            reason: Some(reason.clone()),
                        })
                    }
                }
                Finalize::Failed { error, emit } => {
                    next.mark_failed(error.clone(), now)
                        .map_err(PortError::from)?;
                    if !emit {
                        return self.commit_runtime(&rt, next, None).await.map(|()| true);
                    }
                    EventPayload::RuntimeFailed(ErrorPayload {
                        error: error.clone(),
                    })
                }
                Finalize::Unrecoverable(error) => {
                    next.mark_unrecoverable(error.clone(), now)
                        .map_err(PortError::from)?;
                    EventPayload::RuntimeFailed(ErrorPayload {
                        error: error.clone(),
                    })
                }
            };
            let event = self.runtime_event(&rt, payload)?;
            self.commit_runtime(&rt, next, Some(event))
                .await
                .map(|()| true)
        })
        .await
    }

    /// Commit a runtime replacement (generation-guarded), clear it from the
    /// session, and append `event`.
    async fn commit_runtime(
        &self,
        before: &Runtime,
        next: Runtime,
        event: Option<NewEvent>,
    ) -> PortResult<()> {
        let session = self.ports.sessions.get(&before.session_id).await?;
        let mut batch = WriteBatch::new().runtime(next, Some(before.generation));
        if session.value.current_runtime_id == Some(before.id) {
            let mut s = session.value.clone();
            s.assign_runtime(None, self.now());
            batch = batch.session(s, Precondition::Revision(session.revision));
        }
        if let Some(e) = event {
            batch = batch.append_events(before.session_id, vec![e], AppendOptions::default());
        }
        self.ports.uow.commit(batch).await.map(|_| ())
    }

    /// Candidate workers with a free slot, least loaded first (ties: earliest
    /// registered, then lowest id): deterministic and fair.
    pub(super) async fn worker_candidates(
        &self,
    ) -> PortResult<Vec<(Worker, Arc<dyn WorkerEndpoint>)>> {
        let endpoints: Vec<(WorkerId, Arc<dyn WorkerEndpoint>)> = lock(&self.state)
            .endpoints
            .iter()
            .map(|(k, v)| (*k, Arc::clone(v)))
            .collect();
        let mut out = Vec::new();
        for (id, ep) in endpoints {
            match self.ports.workers.get(&id).await {
                Ok(w) if w.status.accepts_assignments() && w.capacity.available() > 0 => {
                    out.push((w, ep));
                }
                Ok(_) => {}
                Err(PortError::NotFound { .. }) => {}
                Err(e) => return Err(e),
            }
        }
        out.sort_by_key(|(w, _)| (w.capacity.active_runtimes, w.registered_at, w.id));
        Ok(out)
    }

    /// Atomically reserve a slot on the best worker.
    pub(super) async fn reserve_worker(
        &self,
    ) -> PortResult<Option<(Worker, Arc<dyn WorkerEndpoint>)>> {
        for (w, ep) in self.worker_candidates().await? {
            match self.ports.workers.reserve_slot(&w.id).await {
                Ok(updated) => return Ok(Some((updated, ep))),
                Err(e) if e.is_race() => {}
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }

    /// Spawn a delayed task into the owned set.
    pub(super) fn spawn_delayed(self: &Arc<Self>, delay: Duration, session: SessionId) {
        let this = Arc::clone(self);
        lock(&self.delayed).spawn(async move {
            tokio::select! {
                () = this.root.cancelled() => {}
                () = tokio::time::sleep(delay) => {
                    lock(&this.state).resumes.insert(session);
                    this.dispatch().await;
                }
            }
        });
    }
}

/// Sessions whose work cannot start yet in this dispatch round.
#[derive(Default)]
pub(super) struct Skipped {
    pub sessions: HashSet<SessionId>,
}
