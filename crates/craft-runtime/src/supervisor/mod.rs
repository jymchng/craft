//! The runtime supervisor (control plane): scheduling, leases, monitoring,
//! recovery and graceful shutdown (PRD 01 §7, ADR 0004).
//!
//! [`RuntimeSupervisor`] implements the application's
//! [`TurnScheduler`] and [`RuntimeControl`] ports. It owns **no durable state**:
//! everything it decides is written through the application ports, so a
//! supervisor restarted on the same store continues where the old one stopped
//! ([`RuntimeSupervisor::recover_on_startup`]).
//!
//! It never depends on the client that started a turn, and it never executes a
//! turn itself: it hands fenced assignments to workers through the
//! transport-agnostic [`WorkerEndpoint`].
//!
//! See `docs/architecture/runtime-supervision.md` for the diagrams and
//! `docs/operations/recovery.md` for the operator view.

mod config;
mod control;
mod detached;
mod dispatch;
mod inner;
mod metrics;
mod monitor;
mod recovery;
mod settle;
mod shutdown;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use craft_application::ports::{IdGenerator, PortResult};
use craft_application::services::{ControlAck, Ports, RuntimeControl, SteerInput, TurnScheduler};
use craft_domain::clock::Clock;
use craft_domain::entities::ApprovalRequest;
use craft_domain::ids::{RuntimeId, SessionId, TurnId, WorkerId};
use craft_execution::ProcessManager;
use tokio::sync::{mpsc, watch};

pub use config::SupervisorConfig;
pub use detached::detached_context;
pub use metrics::SupervisorMetrics;
pub use monitor::MonitorReport;
pub use recovery::StartupReport;
pub use shutdown::ShutdownReport;

use inner::{FlushRequest, SupInner, lock};
use shutdown::Tasks;

use crate::worker::{HostEvent, WorkerEndpoint};

/// What the supervisor is built from.
pub struct SupervisorDeps {
    /// The application ports (the same store the services use).
    pub ports: Ports,
    /// Domain clock (a `ManualClock` in tests).
    pub clock: Arc<dyn Clock>,
    /// Envelope id source.
    pub ids: Arc<dyn IdGenerator>,
    /// Metrics (best effort).
    pub metrics: SupervisorMetrics,
    /// Managed-process supervision, when the daemon runs one.
    pub process_manager: Option<Arc<ProcessManager>>,
}

impl std::fmt::Debug for SupervisorDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SupervisorDeps").finish_non_exhaustive()
    }
}

/// The control-plane supervisor. Cheap to share: wrap in an `Arc` and hand it
/// to the application services as `Collaborators::scheduler` and
/// `Collaborators::runtime_control`.
pub struct RuntimeSupervisor {
    inner: Arc<SupInner>,
    tasks: Mutex<Option<Tasks>>,
}

impl std::fmt::Debug for RuntimeSupervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let st = lock(&self.inner.state);
        f.debug_struct("RuntimeSupervisor")
            .field("workers", &st.endpoints.len())
            .field("active", &st.active.len())
            .field("queued", &st.queue.len())
            .finish_non_exhaustive()
    }
}

impl RuntimeSupervisor {
    /// Build the supervisor and start its owned tasks (the host-event consumer
    /// and, if configured, the monitoring loop). Both stop in
    /// [`shutdown`](Self::shutdown).
    #[must_use]
    pub fn new(deps: SupervisorDeps, config: SupervisorConfig) -> Arc<Self> {
        let (events_tx, events_rx) = mpsc::channel(config.host_event_capacity.max(1));
        let (flush_tx, flush_rx) = mpsc::channel(4);
        let spawn_monitor = config.spawn_monitor;
        let inner = Arc::new(SupInner::new(
            deps.ports,
            config,
            deps.clock,
            deps.ids,
            deps.metrics,
            deps.process_manager,
            events_tx,
            flush_tx,
        ));
        let consumer = tokio::spawn(consumer_loop(Arc::clone(&inner), events_rx, flush_rx));
        let monitor = spawn_monitor.then(|| tokio::spawn(monitor_loop(Arc::clone(&inner))));
        Arc::new(Self {
            inner,
            tasks: Mutex::new(Some(Tasks { consumer, monitor })),
        })
    }

    /// The channel workers report to. Give a clone to every
    /// [`WorkerHost`](crate::worker::WorkerHost) (`HostDeps::events_tx`).
    #[must_use]
    pub fn host_events(&self) -> mpsc::Sender<HostEvent> {
        self.inner.events_tx.clone()
    }

    /// Make a worker schedulable. The worker must already be registered in the
    /// store (the host does that when it starts).
    pub async fn register_worker(&self, endpoint: Arc<dyn WorkerEndpoint>) {
        lock(&self.inner.state)
            .endpoints
            .insert(endpoint.worker_id(), endpoint);
        self.inner.refresh_gauges();
        self.inner.dispatch().await;
    }

    /// Stop scheduling onto a worker (its running turns are not touched; use
    /// the monitor or [`shutdown`](Self::shutdown) for that).
    pub fn unregister_worker(&self, worker: &WorkerId) {
        lock(&self.inner.state).endpoints.remove(worker);
        self.inner.refresh_gauges();
    }

    /// Run the startup recovery pass (AC-008): fence what the previous
    /// incarnation left behind, classify in-flight work, keep pending approvals
    /// pending, reconcile processes, re-offer queued turns and resume what is
    /// safe to resume. Idempotent.
    pub async fn recover_on_startup(&self) -> PortResult<StartupReport> {
        let report = self.inner.recover_on_startup().await;
        self.inner.bump();
        report
    }

    /// One monitoring pass at the current clock time (the background loop
    /// calls this; tests call it with a `ManualClock`).
    pub async fn monitor_once(&self) -> PortResult<MonitorReport> {
        let report = self.inner.monitor_once().await;
        self.inner.bump();
        report
    }

    /// Run a dispatch round now (normally triggered by events).
    pub async fn dispatch(&self) {
        self.inner.dispatch().await;
    }

    /// A counter that changes whenever supervisor state may have changed
    /// (dispatch round, applied report, monitor pass, recovery). Lets callers
    /// wait for a condition without sleeping.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.inner.activity.subscribe()
    }

    /// Turns waiting for a worker.
    #[must_use]
    pub fn queued(&self) -> usize {
        lock(&self.inner.state).queue.len()
    }

    /// Sessions with a runtime currently handed to a worker.
    #[must_use]
    pub fn active_sessions(&self) -> Vec<SessionId> {
        let mut v: Vec<SessionId> = lock(&self.inner.state).active.keys().copied().collect();
        v.sort();
        v
    }

    /// Sessions waiting to be resumed on a replacement runtime.
    #[must_use]
    pub fn pending_resumes(&self) -> Vec<SessionId> {
        lock(&self.inner.state).resumes.iter().copied().collect()
    }

    /// Graceful shutdown with a deadline (`None`: the configured one).
    ///
    /// Idempotent. When the deadline expires the remaining work is forced and
    /// the report says `timed_out`. After it returns, every task the
    /// supervisor owns has stopped (`leaked_tasks == 0`).
    pub async fn shutdown(&self, deadline: Option<Duration>) -> ShutdownReport {
        let deadline = deadline.unwrap_or(self.inner.config.shutdown_deadline);
        let mut report = ShutdownReport::default();
        let graceful = {
            let inner = Arc::clone(&self.inner);
            let report_ref = &mut report;
            tokio::time::timeout(deadline, inner.shutdown_sequence(deadline, report_ref))
                .await
                .is_ok()
        };
        report.timed_out = !graceful;
        if report.timed_out {
            // Best effort within a short grace: persist what is still tracked.
            let stragglers: Vec<_> = lock(&self.inner.state)
                .active
                .iter()
                .map(|(s, a)| (*s, a.clone()))
                .collect();
            for (session, ar) in stragglers {
                let _ = tokio::time::timeout(
                    Duration::from_secs(1),
                    self.inner
                        .mark_runtime_for_recovery(session, &ar, "shutdown_deadline"),
                )
                .await;
            }
        }
        report.runtimes_marked_for_recovery =
            self.inner.marked.load(std::sync::atomic::Ordering::SeqCst);
        let tasks = lock(&self.tasks).take();
        if let Some(tasks) = tasks {
            report.leaked_tasks += self.inner.stop_tasks(tasks).await;
        }
        self.inner.bump();
        report
    }
}

impl Drop for RuntimeSupervisor {
    /// A supervisor dropped without `shutdown` must not leave tasks behind.
    /// This is the abrupt path: nothing is persisted (use `shutdown` for that).
    fn drop(&mut self) {
        self.inner.root.cancel();
        if let Some(tasks) = lock(&self.tasks).take() {
            tasks.consumer.abort();
            if let Some(m) = tasks.monitor {
                m.abort();
            }
        }
        lock(&self.inner.delayed).abort_all();
    }
}

async fn consumer_loop(
    inner: Arc<SupInner>,
    mut events: mpsc::Receiver<HostEvent>,
    mut flush: mpsc::Receiver<FlushRequest>,
) {
    loop {
        tokio::select! {
            biased;
            Some(FlushRequest(ack)) = flush.recv() => {
                while let Ok(ev) = events.try_recv() {
                    inner.handle_host_event(ev).await;
                }
                let _ = ack.send(());
            }
            () = inner.root.cancelled() => {
                while let Ok(ev) = events.try_recv() {
                    inner.handle_host_event(ev).await;
                }
                break;
            }
            ev = events.recv() => match ev {
                Some(ev) => inner.handle_host_event(ev).await,
                None => break,
            },
        }
    }
}

async fn monitor_loop(inner: Arc<SupInner>) {
    let mut ticker = tokio::time::interval(inner.config.monitor_interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            () = inner.root.cancelled() => break,
            _ = ticker.tick() => {
                if let Err(e) = inner.monitor_once().await {
                    tracing::warn!(component = "supervisor", error = %e, "monitoring pass failed");
                }
                inner.bump();
            }
        }
    }
}

#[async_trait]
impl TurnScheduler for RuntimeSupervisor {
    async fn enqueue(&self, session: &SessionId, turn: &TurnId) -> PortResult<()> {
        self.inner.enqueue_turn(session, turn).await
    }

    async fn withdraw(&self, session: &SessionId, turn: &TurnId) -> PortResult<()> {
        self.inner.withdraw_turn(session, turn);
        Ok(())
    }
}

#[async_trait]
impl RuntimeControl for RuntimeSupervisor {
    async fn interrupt_turn(
        &self,
        session: &SessionId,
        turn: &TurnId,
        _reason: Option<&str>,
    ) -> PortResult<ControlAck> {
        self.inner.interrupt(session, turn).await
    }

    async fn cancel_work(
        &self,
        session: &SessionId,
        _reason: Option<&str>,
    ) -> PortResult<ControlAck> {
        self.inner.cancel(session).await
    }

    async fn terminate_runtime(
        &self,
        session: &SessionId,
        runtime: &RuntimeId,
        reason: Option<&str>,
    ) -> PortResult<ControlAck> {
        self.inner.terminate(session, runtime, reason).await
    }

    async fn deliver_input(
        &self,
        session: &SessionId,
        turn: &TurnId,
        input: &SteerInput,
    ) -> PortResult<ControlAck> {
        Ok(self.inner.deliver_input(session, turn, &input.text))
    }

    async fn notify_approval_resolved(
        &self,
        session: &SessionId,
        approval: &ApprovalRequest,
    ) -> PortResult<()> {
        self.inner.approval_resolved(session, approval).await
    }
}
