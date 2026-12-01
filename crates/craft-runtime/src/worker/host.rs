//! [`WorkerHost`]: the in-process worker.
//!
//! # Ownership (CLAUDE.md §8.1)
//!
//! | Task | Owner | Stops when |
//! |---|---|---|
//! | actor loop (intake + turn `JoinSet`) | `WorkerHost` (`JoinHandle`) | `shutdown` / root token |
//! | heartbeat loop (optional) | `WorkerHost` (`JoinHandle`) | root token |
//! | one task per running turn | the actor's `JoinSet` | turn ends, forced kill, or `abort_all` at the shutdown deadline |
//!
//! Turn tasks never outlive the actor, the actor never outlives `shutdown`;
//! [`HostShutdownReport::leaked_tasks`] proves it.
//!
//! # A turn's life
//!
//! 1. [`assign`](WorkerEndpoint::assign) registers a [`TurnHandle`] (cancel
//!    token = child of the root token, bounded steer inbox) and pushes the
//!    assignment into the **bounded** intake. Backpressure is an error, never
//!    a wait.
//! 2. The actor spawns the turn task into its `JoinSet`. The task drives
//!    `TurnRunner::run_with_inbox` under `catch_unwind` (panic isolation), with
//!    a *cancel -> grace -> forced drop* policy: once the cancel token fires the
//!    runner gets `cancel_grace` to return, then its future is dropped.
//! 3. The task maps the result onto durable transitions through the gateway
//!    **only** (see [`Settlement`]) and reports a [`HostEvent`].
//!
//! # Fencing
//!
//! The heartbeat renews the lease through the gateway. A fenced answer, or a
//! lease that could not be renewed for `lease_ttl` of the domain clock
//! (self-fencing, runtime-lifecycle §2.1), cancels the turn **at once** and
//! makes the host go quiet for it: nothing is written afterwards and the
//! settlement is [`Settlement::LeaseLost`].

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_application::ports::{PortError, TurnOutcome, WorkerGateway};
use craft_domain::clock::Clock;
use craft_domain::entities::{ErrorInfo, FencingToken, TokenUsage};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::ErrorPayload;
use craft_domain::ids::{ApprovalId, ExecutorId, SessionId, TurnId, WorkerId};
use futures::FutureExt;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use super::directory::{WorkerDirectory, WorkerSpec};
use super::endpoint::{
    AssignError, CancelMode, DeliverError, HostEvent, HostShutdownReport, Settlement, StopResult,
    TurnReport, WorkerEndpoint,
};
use super::envelope::EventFactory;
use super::fenced::is_fenced;
use crate::seam::{
    STEER_INBOX_CAPACITY, SteerError, SteerMessage, SteerSender, TurnAssignment, TurnEnd,
    TurnRunner, steer_channel,
};

/// Error code recorded when a turn needs a human decision.
pub const REQUIRES_INTERVENTION_CODE: &str =
    craft_application::services::REQUIRES_INTERVENTION_CODE;
/// Error code recorded when the turn runner panicked.
pub const RUNNER_PANIC_CODE: &str = "runtime.panic";

/// Tunables of a [`WorkerHost`].
#[derive(Debug, Clone)]
pub struct HostConfig {
    /// Display name.
    pub name: String,
    /// Worker software version.
    pub version: String,
    /// Maximum concurrent turns (the advertised capacity).
    pub capacity: u32,
    /// Executors the worker can drive.
    pub executor_ids: Vec<ExecutorId>,
    /// Period of the heartbeat loop.
    pub heartbeat_interval: Duration,
    /// Upper bound of one heartbeat call.
    pub heartbeat_timeout: Duration,
    /// Lease time-to-live; a turn whose lease could not be renewed for this
    /// long (domain clock) is self-fenced.
    pub lease_ttl: chrono::Duration,
    /// How long a cancelled runner may take to return before its future is
    /// dropped.
    pub cancel_grace: Duration,
    /// Bounded assignment intake (>= `capacity`).
    pub intake_capacity: usize,
    /// Bounded steer inbox per turn.
    pub steer_capacity: usize,
    /// Retries for transient store failures while persisting a turn's end.
    pub persist_retries: u32,
    /// Pause between those retries.
    pub persist_backoff: Duration,
    /// Spawn the heartbeat loop. Tests that drive time by hand disable it and
    /// call [`WorkerHost::heartbeat_once`].
    pub spawn_heartbeat: bool,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            name: "in-process-worker".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            capacity: 4,
            executor_ids: Vec::new(),
            heartbeat_interval: Duration::from_secs(10),
            heartbeat_timeout: Duration::from_secs(10),
            lease_ttl: chrono::Duration::seconds(45),
            cancel_grace: Duration::from_secs(10),
            intake_capacity: 16,
            steer_capacity: STEER_INBOX_CAPACITY,
            persist_retries: 3,
            persist_backoff: Duration::from_millis(10),
            spawn_heartbeat: true,
        }
    }
}

/// Everything a host is built from.
pub struct HostDeps {
    /// The turn runner (the agent loop, or a fake in tests).
    pub runner: Arc<dyn TurnRunner>,
    /// The worker's only way to the control plane.
    pub gateway: Arc<dyn WorkerGateway>,
    /// Registration and idle liveness.
    pub directory: Arc<dyn WorkerDirectory>,
    /// Where turn reports go (the supervisor's host-event channel).
    pub events_tx: mpsc::Sender<HostEvent>,
    /// Domain clock.
    pub clock: Arc<dyn Clock>,
    /// Envelope builder for worker-originated events.
    pub factory: EventFactory,
}

impl fmt::Debug for HostDeps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostDeps").finish_non_exhaustive()
    }
}

/// Per-turn state shared between the turn task, the heartbeat and the control
/// surface.
struct TurnHandle {
    session: SessionId,
    token: FencingToken,
    turn_id: TurnId,
    cancel: CancellationToken,
    kill: CancellationToken,
    mode: Mutex<Option<CancelMode>>,
    lease_lost: AtomicBool,
    forced: AtomicBool,
    steer: SteerSender,
    settled: watch::Sender<bool>,
    last_renewed: Mutex<DateTime<Utc>>,
    failed_beats: AtomicU32,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TurnHandle {
    /// Record why we stop (first reason wins) and fire the cancel token.
    fn request_stop(&self, mode: CancelMode) {
        {
            let mut m = lock(&self.mode);
            if m.is_none() {
                *m = Some(mode);
            }
        }
        self.cancel.cancel();
    }

    fn mode(&self) -> Option<CancelMode> {
        *lock(&self.mode)
    }

    fn mark_lease_lost(&self) {
        self.lease_lost.store(true, Ordering::SeqCst);
        self.cancel.cancel();
    }
}

struct Intake {
    assignment: TurnAssignment,
    handle: Arc<TurnHandle>,
    inbox: crate::seam::SteerInbox,
}

struct HostInner {
    worker_id: WorkerId,
    spec: WorkerSpec,
    config: HostConfig,
    runner: Arc<dyn TurnRunner>,
    gateway: Arc<dyn WorkerGateway>,
    directory: Arc<dyn WorkerDirectory>,
    events_tx: mpsc::Sender<HostEvent>,
    clock: Arc<dyn Clock>,
    factory: EventFactory,
    registry: Mutex<HashMap<SessionId, Arc<TurnHandle>>>,
    intake_tx: mpsc::Sender<Intake>,
    accepting: AtomicBool,
    root: CancellationToken,
    shutdown_deadline: Mutex<Duration>,
}

struct HostTasks {
    actor: JoinHandle<ActorReport>,
    heartbeat: Option<JoinHandle<()>>,
}

#[derive(Debug, Default, Clone, Copy)]
struct ActorReport {
    turns_at_start: usize,
    aborted: usize,
    leaked: usize,
}

/// The in-process worker. See the module documentation.
pub struct WorkerHost {
    inner: Arc<HostInner>,
    tasks: Mutex<Option<HostTasks>>,
}

impl fmt::Debug for WorkerHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerHost")
            .field("worker_id", &self.inner.worker_id)
            .field("running", &lock(&self.inner.registry).len())
            .finish_non_exhaustive()
    }
}

impl Drop for WorkerHost {
    /// A host dropped without `shutdown` must not leave tasks behind: cancel
    /// and abort everything it owns (turn tasks go with the actor's `JoinSet`).
    fn drop(&mut self) {
        self.inner.root.cancel();
        if let Some(tasks) = lock(&self.tasks).take() {
            tasks.actor.abort();
            if let Some(hb) = tasks.heartbeat {
                hb.abort();
            }
        }
    }
}

/// What a runner future produced.
enum RunnerOutcome {
    Ended(TurnEnd),
    Panicked(String),
    /// Cancelled and did not return within the grace period, or killed.
    Forced,
}

impl WorkerHost {
    /// Register the worker and start its owned tasks.
    pub async fn start(deps: HostDeps, config: HostConfig) -> Result<Self, PortError> {
        let spec = WorkerSpec {
            name: config.name.clone(),
            version: config.version.clone(),
            max_runtimes: config.capacity.max(1),
            executor_ids: config.executor_ids.clone(),
            existing_id: None,
        };
        let worker = deps.directory.register(spec.clone()).await?;
        let (intake_tx, intake_rx) = mpsc::channel(config.intake_capacity.max(1));
        let inner = Arc::new(HostInner {
            worker_id: worker.id,
            spec,
            config: config.clone(),
            runner: deps.runner,
            gateway: deps.gateway,
            directory: deps.directory,
            events_tx: deps.events_tx,
            clock: deps.clock,
            factory: deps.factory,
            registry: Mutex::new(HashMap::new()),
            intake_tx,
            accepting: AtomicBool::new(true),
            root: CancellationToken::new(),
            shutdown_deadline: Mutex::new(Duration::from_secs(30)),
        });
        let actor = tokio::spawn(actor_loop(Arc::clone(&inner), intake_rx));
        let heartbeat = config
            .spawn_heartbeat
            .then(|| tokio::spawn(heartbeat_loop(Arc::clone(&inner))));
        Ok(Self {
            inner,
            tasks: Mutex::new(Some(HostTasks { actor, heartbeat })),
        })
    }

    /// The registered identity.
    #[must_use]
    pub fn id(&self) -> WorkerId {
        self.inner.worker_id
    }

    /// One heartbeat round (idle heartbeat plus lease renewal of every running
    /// turn). The background loop calls this on its interval; tests call it
    /// directly.
    pub async fn heartbeat_once(&self) {
        heartbeat_tick(&self.inner).await;
    }

    /// Number of turns currently registered (queued in the intake or running).
    #[must_use]
    pub fn running(&self) -> usize {
        lock(&self.inner.registry).len()
    }
}

#[async_trait]
impl WorkerEndpoint for WorkerHost {
    fn worker_id(&self) -> WorkerId {
        self.inner.worker_id
    }

    fn assign(&self, assignment: TurnAssignment) -> Result<(), AssignError> {
        let inner = &self.inner;
        if !inner.accepting.load(Ordering::SeqCst) || inner.root.is_cancelled() {
            return Err(AssignError::Closed(Box::new(assignment)));
        }
        let (steer, inbox) = steer_channel(inner.config.steer_capacity);
        let (settled, _) = watch::channel(false);
        let handle = Arc::new(TurnHandle {
            session: assignment.token.session_id,
            token: assignment.token,
            turn_id: assignment.turn_id,
            cancel: inner.root.child_token(),
            kill: CancellationToken::new(),
            mode: Mutex::new(None),
            lease_lost: AtomicBool::new(false),
            forced: AtomicBool::new(false),
            steer,
            settled,
            last_renewed: Mutex::new(inner.clock.now()),
            failed_beats: AtomicU32::new(0),
        });
        {
            let mut reg = lock(&inner.registry);
            if reg.contains_key(&handle.session) {
                return Err(AssignError::Duplicate(Box::new(assignment)));
            }
            let capacity = usize::try_from(inner.config.capacity.max(1)).unwrap_or(usize::MAX);
            if reg.len() >= capacity {
                return Err(AssignError::Full(Box::new(assignment)));
            }
            reg.insert(handle.session, Arc::clone(&handle));
        }
        let session = handle.session;
        match inner.intake_tx.try_send(Intake {
            assignment,
            handle,
            inbox,
        }) {
            Ok(()) => Ok(()),
            Err(e) => {
                lock(&inner.registry).remove(&session);
                Err(match e {
                    mpsc::error::TrySendError::Full(i) => AssignError::Full(Box::new(i.assignment)),
                    mpsc::error::TrySendError::Closed(i) => {
                        AssignError::Closed(Box::new(i.assignment))
                    }
                })
            }
        }
    }

    async fn stop_turn(&self, session: &SessionId, mode: CancelMode) -> StopResult {
        let handle = lock(&self.inner.registry).get(session).cloned();
        let Some(handle) = handle else {
            return StopResult::NotRunning;
        };
        handle.request_stop(mode);
        if mode == CancelMode::Abandon {
            handle.kill.cancel();
        }
        let mut rx = handle.settled.subscribe();
        let wait = self.inner.config.cancel_grace + Duration::from_millis(250);
        if !wait_settled(&mut rx, wait).await {
            // Safety net: the task's own grace timer should have fired.
            handle.kill.cancel();
            let _ = wait_settled(&mut rx, self.inner.config.cancel_grace).await;
            return StopResult::Forced;
        }
        if handle.forced.load(Ordering::SeqCst) {
            StopResult::Forced
        } else {
            StopResult::Stopped
        }
    }

    fn deliver(&self, session: &SessionId, message: SteerMessage) -> Result<(), DeliverError> {
        let handle = lock(&self.inner.registry).get(session).cloned();
        let Some(handle) = handle else {
            return Err(DeliverError::NotRunning);
        };
        handle.steer.try_send(message).map_err(|e| match e {
            SteerError::Full => DeliverError::Full,
            SteerError::Closed => DeliverError::Closed,
        })
    }

    fn running_sessions(&self) -> Vec<SessionId> {
        let mut v: Vec<SessionId> = lock(&self.inner.registry).keys().copied().collect();
        v.sort();
        v
    }

    async fn shutdown(&self, deadline: Duration) -> HostShutdownReport {
        let inner = &self.inner;
        inner.accepting.store(false, Ordering::SeqCst);
        *lock(&inner.shutdown_deadline) = deadline;
        inner.root.cancel();
        let tasks = lock(&self.tasks).take();
        let Some(tasks) = tasks else {
            return HostShutdownReport::default();
        };
        let mut report = HostShutdownReport::default();
        let wait = deadline + inner.config.cancel_grace + Duration::from_secs(1);
        match tokio::time::timeout(wait, tasks.actor).await {
            Ok(Ok(a)) => {
                report.turns_at_start = a.turns_at_start;
                report.aborted = a.aborted;
                report.leaked_tasks += a.leaked;
                report.stopped = a.turns_at_start.saturating_sub(a.aborted);
            }
            Ok(Err(e)) => {
                tracing::error!(component = "worker_host", error = %e, "actor task failed");
                report.leaked_tasks += 1;
            }
            Err(_) => {
                tracing::error!(component = "worker_host", "actor did not stop in time");
                report.leaked_tasks += 1;
            }
        }
        if let Some(hb) = tasks.heartbeat
            && tokio::time::timeout(Duration::from_secs(1), hb)
                .await
                .is_err()
        {
            report.leaked_tasks += 1;
        }
        if let Err(e) = inner.directory.deregister(&inner.worker_id).await {
            tracing::warn!(component = "worker_host", error = %e, "deregistration failed");
        }
        report
    }
}

/// Wait until the turn's `settled` flag is set, at most `limit`.
async fn wait_settled(rx: &mut watch::Receiver<bool>, limit: Duration) -> bool {
    matches!(
        tokio::time::timeout(limit, rx.wait_for(|done| *done)).await,
        Ok(Ok(_))
    )
}

// ---- actor ----------------------------------------------------------------

async fn actor_loop(inner: Arc<HostInner>, mut intake: mpsc::Receiver<Intake>) -> ActorReport {
    let mut set: JoinSet<()> = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            () = inner.root.cancelled() => break,
            joined = set.join_next(), if !set.is_empty() => log_join(joined),
            next = intake.recv() => match next {
                Some(i) => spawn_turn(&inner, &mut set, i),
                None => break,
            },
        }
    }
    // Stop accepting; turns still in the intake start and immediately see the
    // cancelled token (they settle as `ShutdownInterrupted`).
    intake.close();
    while let Ok(i) = intake.try_recv() {
        spawn_turn(&inner, &mut set, i);
    }
    let mut report = ActorReport {
        turns_at_start: set.len(),
        ..ActorReport::default()
    };
    let deadline = *lock(&inner.shutdown_deadline);
    let drained = tokio::time::timeout(deadline, async {
        while let Some(joined) = set.join_next().await {
            log_join(Some(joined));
        }
    })
    .await;
    if drained.is_err() {
        report.aborted = set.len();
        let handles: Vec<Arc<TurnHandle>> = lock(&inner.registry).values().cloned().collect();
        for h in handles {
            h.kill.cancel();
        }
        set.abort_all();
        while let Some(joined) = set.join_next().await {
            log_join(Some(joined));
        }
        // Aborted turn tasks never reached their own cleanup.
        let orphans: Vec<Arc<TurnHandle>> = lock(&inner.registry).drain().map(|(_, h)| h).collect();
        for h in orphans {
            h.settled.send_replace(true);
        }
    }
    report.leaked = set.len();
    report
}

fn log_join(joined: Option<Result<(), tokio::task::JoinError>>) {
    if let Some(Err(e)) = joined {
        if e.is_panic() {
            tracing::error!(
                component = "worker_host",
                "turn task panicked outside the runner"
            );
        } else {
            tracing::debug!(component = "worker_host", "turn task aborted");
        }
    }
}

fn spawn_turn(inner: &Arc<HostInner>, set: &mut JoinSet<()>, intake: Intake) {
    let inner = Arc::clone(inner);
    set.spawn(async move {
        run_turn(inner, intake).await;
    });
}

// ---- one turn ------------------------------------------------------------

async fn run_turn(inner: Arc<HostInner>, intake: Intake) {
    let Intake {
        assignment,
        handle,
        inbox,
    } = intake;
    let span = tracing::info_span!(
        "turn",
        component = "worker_host",
        session_id = %handle.session,
        turn_id = %handle.turn_id,
        runtime_id = %handle.token.runtime_id,
        worker_id = %inner.worker_id,
        generation = handle.token.generation.get(),
    );
    async {
        let outcome = drive_runner(&inner, &handle, assignment, inbox).await;
        let settlement = settle(&inner, &handle, outcome).await;
        lock(&inner.registry).remove(&handle.session);
        report(&inner, &handle, settlement).await;
        handle.settled.send_replace(true);
    }
    .instrument(span)
    .await;
}

async fn drive_runner(
    inner: &Arc<HostInner>,
    handle: &Arc<TurnHandle>,
    assignment: TurnAssignment,
    inbox: crate::seam::SteerInbox,
) -> RunnerOutcome {
    let fut = AssertUnwindSafe(inner.runner.run_with_inbox(
        assignment,
        Arc::clone(&inner.gateway),
        handle.cancel.clone(),
        inbox,
    ))
    .catch_unwind();
    tokio::pin!(fut);
    let grace = inner.config.cancel_grace;
    let after_cancel = async {
        handle.cancel.cancelled().await;
        tokio::time::sleep(grace).await;
    };
    tokio::pin!(after_cancel);
    let outcome = tokio::select! {
        r = &mut fut => match r {
            Ok(end) => RunnerOutcome::Ended(end),
            Err(payload) => RunnerOutcome::Panicked(panic_message(&*payload)),
        },
        () = &mut after_cancel => RunnerOutcome::Forced,
        () = handle.kill.cancelled() => RunnerOutcome::Forced,
    };
    if matches!(outcome, RunnerOutcome::Forced) {
        handle.forced.store(true, Ordering::SeqCst);
    }
    // Dropping `fut` here terminates a runner that ignored cancellation.
    outcome
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    let text = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string panic payload".to_owned());
    text.chars().take(200).collect()
}

enum PersistError {
    Fenced,
    Failed(String),
}

async fn persist_finish(
    inner: &HostInner,
    handle: &TurnHandle,
    outcome: TurnOutcome,
) -> Result<(), PersistError> {
    let mut attempt = 0;
    loop {
        match inner
            .gateway
            .finish_turn(&handle.token, &handle.turn_id, outcome.clone())
            .await
        {
            Ok(()) => break,
            Err(e) if is_fenced(&e) => return Err(PersistError::Fenced),
            Err(e) if e.is_transient() && attempt < inner.config.persist_retries => {
                attempt += 1;
                tokio::time::sleep(inner.config.persist_backoff).await;
            }
            Err(e) => return Err(PersistError::Failed(e.to_string())),
        }
    }
    // Hand the lease back; a fenced/expired lease here is not an error.
    if let Err(e) = inner.gateway.release(&handle.token).await {
        tracing::debug!(component = "worker_host", error = %e, "lease release after finish failed");
    }
    Ok(())
}

async fn publish_runtime_failed(
    inner: &HostInner,
    handle: &TurnHandle,
    error: ErrorInfo,
) -> Result<(), PersistError> {
    let event = inner
        .factory
        .event(
            inner.factory.correlation(),
            handle.session,
            EventPayload::RuntimeFailed(ErrorPayload { error }),
        )
        .map_err(|e| PersistError::Failed(e.to_string()))?
        .with_turn(handle.turn_id)
        .with_runtime(handle.token.runtime_id, handle.token.generation);
    let mut attempt = 0;
    loop {
        match inner
            .gateway
            .publish_events(
                &handle.token,
                vec![event.clone()],
                craft_application::ports::AppendOptions::default(),
            )
            .await
        {
            Ok(_) => return Ok(()),
            Err(e) if is_fenced(&e) => return Err(PersistError::Fenced),
            Err(e) if e.is_transient() && attempt < inner.config.persist_retries => {
                attempt += 1;
                tokio::time::sleep(inner.config.persist_backoff).await;
            }
            Err(e) => return Err(PersistError::Failed(e.to_string())),
        }
    }
}

fn into_settlement(r: Result<(), PersistError>, on_ok: Settlement) -> Settlement {
    match r {
        Ok(()) => on_ok,
        Err(PersistError::Fenced) => Settlement::LeaseLost,
        Err(PersistError::Failed(m)) => Settlement::PersistFailed(m),
    }
}

/// Map the runner's result onto durable transitions (gateway only).
async fn settle(inner: &HostInner, handle: &TurnHandle, outcome: RunnerOutcome) -> Settlement {
    // Fenced: go quiet. Nothing is written for a turn we no longer own.
    if handle.lease_lost.load(Ordering::SeqCst) {
        return Settlement::LeaseLost;
    }
    let mode = handle
        .mode()
        .or_else(|| inner.root.is_cancelled().then_some(CancelMode::Shutdown));
    match outcome {
        RunnerOutcome::Panicked(text) => {
            tracing::error!(component = "worker_host", panic = %text, "turn runner panicked");
            let error = ErrorInfo::new(RUNNER_PANIC_CODE, "the turn runner panicked");
            if let Err(e) = publish_runtime_failed(inner, handle, error.clone()).await {
                return into_settlement(Err(e), Settlement::Panicked(error));
            }
            into_settlement(
                persist_finish(inner, handle, TurnOutcome::Failed(error.clone())).await,
                Settlement::Panicked(error),
            )
        }
        RunnerOutcome::Forced => match mode {
            Some(CancelMode::Abandon) => Settlement::Abandoned,
            Some(CancelMode::Shutdown) => Settlement::ShutdownInterrupted,
            Some(CancelMode::Cancel) => into_settlement(
                persist_finish(inner, handle, TurnOutcome::Cancelled).await,
                Settlement::Cancelled,
            ),
            // Lease-lost is handled above; a forced end without a recorded
            // reason is treated like an interrupt.
            Some(CancelMode::Interrupt) | None => into_settlement(
                persist_finish(inner, handle, TurnOutcome::Interrupted).await,
                Settlement::Interrupted,
            ),
        },
        RunnerOutcome::Ended(end) => settle_end(inner, handle, end, mode).await,
    }
}

async fn settle_end(
    inner: &HostInner,
    handle: &TurnHandle,
    end: TurnEnd,
    mode: Option<CancelMode>,
) -> Settlement {
    match end {
        TurnEnd::Completed => into_settlement(
            persist_finish(
                inner,
                handle,
                TurnOutcome::Completed {
                    usage: TokenUsage::default(),
                    cost_micro_usd: 0,
                },
            )
            .await,
            Settlement::Completed,
        ),
        TurnEnd::Failed {
            code,
            message,
            retryable,
        } => {
            let mut error = ErrorInfo::new(code, message);
            if retryable && mode.is_none() {
                error = error.retryable();
                return Settlement::RetryRequested(error);
            }
            into_settlement(
                persist_finish(inner, handle, TurnOutcome::Failed(error.clone())).await,
                Settlement::Failed(error),
            )
        }
        TurnEnd::Interrupted | TurnEnd::Cancelled => match mode {
            Some(CancelMode::Cancel) => into_settlement(
                persist_finish(inner, handle, TurnOutcome::Cancelled).await,
                Settlement::Cancelled,
            ),
            Some(CancelMode::Shutdown) => Settlement::ShutdownInterrupted,
            Some(CancelMode::Abandon) => Settlement::Abandoned,
            Some(CancelMode::Interrupt) | None => {
                let outcome = if end == TurnEnd::Cancelled && mode.is_none() {
                    TurnOutcome::Cancelled
                } else {
                    TurnOutcome::Interrupted
                };
                let settlement = if end == TurnEnd::Cancelled && mode.is_none() {
                    Settlement::Cancelled
                } else {
                    Settlement::Interrupted
                };
                into_settlement(persist_finish(inner, handle, outcome).await, settlement)
            }
        },
        TurnEnd::AwaitingApproval { approval_id } => {
            settle_parked(inner, handle, approval_id).await
        }
        TurnEnd::NeedsIntervention { reason } => {
            let error = ErrorInfo::new(REQUIRES_INTERVENTION_CODE, reason.clone());
            if let Err(e) = publish_runtime_failed(inner, handle, error).await {
                return into_settlement(Err(e), Settlement::NeedsIntervention(reason));
            }
            into_settlement(
                persist_finish(inner, handle, TurnOutcome::Interrupted).await,
                Settlement::NeedsIntervention(reason),
            )
        }
    }
}

/// The runner parked on an approval. The approval request itself (and the
/// `waiting_for_approval` states) was written by `request_approval`; verify it
/// is real and hand the lease back so the runtime can be released.
async fn settle_parked(
    inner: &HostInner,
    handle: &TurnHandle,
    approval_id: ApprovalId,
) -> Settlement {
    match inner
        .gateway
        .get_approval(&handle.token, &approval_id)
        .await
    {
        Ok(_) => {}
        Err(e) if is_fenced(&e) => return Settlement::LeaseLost,
        Err(e) => return Settlement::PersistFailed(e.to_string()),
    }
    if let Err(e) = inner.gateway.release(&handle.token).await {
        tracing::debug!(component = "worker_host", error = %e, "lease release while parking failed");
    }
    Settlement::AwaitingApproval(approval_id)
}

async fn report(inner: &HostInner, handle: &TurnHandle, settlement: Settlement) {
    tracing::debug!(component = "worker_host", ?settlement, "turn settled");
    let event = HostEvent::TurnEnded(TurnReport {
        worker_id: inner.worker_id,
        token: handle.token,
        turn_id: handle.turn_id,
        settlement,
    });
    // Bounded channel: a slow supervisor applies backpressure; a gone one
    // (receiver dropped) just means nobody is listening any more.
    if inner.events_tx.send(event).await.is_err() {
        tracing::debug!(component = "worker_host", "no supervisor is listening");
    }
}

// ---- heartbeat -------------------------------------------------------------

async fn heartbeat_loop(inner: Arc<HostInner>) {
    let mut ticker = tokio::time::interval(inner.config.heartbeat_interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            () = inner.root.cancelled() => break,
            _ = ticker.tick() => heartbeat_tick(&inner).await,
        }
    }
}

async fn heartbeat_tick(inner: &Arc<HostInner>) {
    // Idle liveness of the worker itself; re-register if declared offline.
    match tokio::time::timeout(
        inner.config.heartbeat_timeout,
        inner.directory.heartbeat(&inner.worker_id, None, None),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(PortError::Conflict { .. })) => {
            let mut spec = inner.spec.clone();
            spec.existing_id = Some(inner.worker_id);
            if let Err(e) = inner.directory.register(spec).await {
                tracing::warn!(component = "worker_host", error = %e, "re-registration failed");
            }
        }
        Ok(Err(e)) => {
            tracing::warn!(component = "worker_host", error = %e, "worker heartbeat failed");
        }
        Err(_) => tracing::warn!(component = "worker_host", "worker heartbeat timed out"),
    }
    let handles: Vec<Arc<TurnHandle>> = lock(&inner.registry).values().cloned().collect();
    futures::future::join_all(handles.iter().map(|h| beat(inner, h))).await;
}

async fn beat(inner: &HostInner, handle: &TurnHandle) {
    if handle.lease_lost.load(Ordering::SeqCst) {
        return;
    }
    let call = inner
        .gateway
        .heartbeat(&handle.token, None, Some("running turn".to_owned()));
    match tokio::time::timeout(inner.config.heartbeat_timeout, call).await {
        Ok(Ok(_)) => {
            *lock(&handle.last_renewed) = inner.clock.now();
            handle.failed_beats.store(0, Ordering::SeqCst);
        }
        Ok(Err(e)) if is_fenced(&e) => {
            tracing::warn!(
                component = "worker_host",
                session_id = %handle.session,
                "lease lost: cancelling the turn and going quiet"
            );
            handle.mark_lease_lost();
        }
        Ok(Err(_)) | Err(_) => {
            handle.failed_beats.fetch_add(1, Ordering::SeqCst);
            let since = inner.clock.now() - *lock(&handle.last_renewed);
            if since >= inner.config.lease_ttl {
                // Self-fencing: we cannot prove we still hold the lease.
                tracing::warn!(
                    component = "worker_host",
                    session_id = %handle.session,
                    "lease could not be renewed within its ttl: self-fencing"
                );
                handle.mark_lease_lost();
            }
        }
    }
}
