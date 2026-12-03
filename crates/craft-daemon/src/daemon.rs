//! [`Daemon`]: build, start, run and shut down one daemon instance.
//!
//! # Start
//!
//! [`DaemonBuilder::build`] (nothing is served yet):
//!
//! 1. create / validate the runtime directory (`0700`);
//! 2. take the exclusive instance lock (a second daemon stops here);
//! 3. verify the runtime directory belongs to the daemon's user;
//! 4. remove a dead socket, refuse a live or foreign one;
//! 5. resolve the configured API token reference (`[server.auth] token`);
//! 6. open storage (migrations) and compose every subsystem.
//!
//! [`Daemon::start`]:
//!
//! 7. startup recovery pass (`RuntimeSupervisor::recover_on_startup`, which
//!    runs `RecoveryService::recover`): fence what the previous incarnation
//!    left, keep pending approvals pending, mark interrupted side effects for
//!    intervention, resume what is safe;
//! 8. start the outbox relay, the approval sweeper, the delegation timeout
//!    sweeper and the scratch sweeper;
//! 9. open the durable API token store, import the configured token, bind
//!    and serve (unix socket, optional TCP);
//! 10. write the pid file (only now: its presence means "serving").
//!
//! # Shutdown
//!
//! Triggered by `SIGTERM` / `SIGINT`, by `system.shutdown`, or by the
//! embedder; all three run [`DaemonHandle::shutdown`], bounded by one deadline
//! (CLAUDE.md §8.2):
//!
//! 1. **server, drain**: stop accepting connections, refuse new requests,
//!    notify clients (`system.notice`, `shutting_down`). In-flight requests
//!    and subscriptions keep running;
//! 2. **supervisor**: stop assigning turns, cancel running turns and park
//!    them with their state persisted (`recovering`, never `completed`),
//!    then apply `[shutdown] process_policy` to managed processes; with
//!    `[execution.workers] mode = "process"` the worker processes are then
//!    waited for within the budget (stragglers are killed); then **MCP
//!    servers**: close connections, kill stdio servers that do not exit;
//! 3. **process recorder**: persist the process lifecycle reported so far;
//! 4. **relay flush**: deliver every committed event (the park and process
//!    events above) to the subscription hub;
//! 5. **server, close**: subscriptions write what is queued for them, then
//!    connections close (the writer flushes first); the socket is removed. A
//!    subscribed client therefore receives the events that describe the
//!    shutdown before its connection ends;
//! 6. **relay, sweeper and replay reconciler**: stop;
//! 7. **executors**: release;
//! 8. **storage**: WAL checkpoint, close;
//! 9. remove the pid file (and the socket if it is still there);
//! 10. release the instance lock.
//!
//! Managed processes and worker processes are handled inside the supervisor
//! step (2), before the flush, so that their final lifecycle events reach
//! subscribers too.
//!
//! A second signal during shutdown takes the fast path: every remaining step
//! gets a short grace instead of its share of the deadline. Durable state is
//! consistent after every step, so whatever is cut short is recovered by the
//! next start, and clients read what they missed from durable history.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use craft_application::services::{DelegationSweeperHandle, RelayHandle, SweeperHandle};
use craft_config::{CraftConfig, CraftPaths};
use craft_observability::{MetricsRegistry, Redactor};
use craft_runtime::supervisor::StartupReport;
use craft_server::{ConfigToken, DurableTokenStore, Server, ServerConfig, ServerHandle};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::compose::providers::ProviderStack;
use crate::compose::server::Listen;
use crate::compose::{self, ComposeOptions, Composition, RunnerDecorator};
use crate::error::DaemonError;
use crate::lifecycle::signals::spawn_signal_listener;
use crate::lifecycle::{
    DaemonLock, PidFile, PidInfo, ShutdownSignal, ShutdownUrgency, runtime_dir, socket,
};

/// Grace given to each remaining shutdown step once a second signal arrived.
const FAST_STEP_GRACE: Duration = Duration::from_millis(500);
/// Time reserved at the end of the deadline for closing storage.
const STORAGE_RESERVE: Duration = Duration::from_secs(2);
/// Upper bound for closing storage, whatever the deadline says: a WAL
/// checkpoint is not something to abandon half-way if it can be avoided.
const STORAGE_CLOSE_LIMIT: Duration = Duration::from_secs(10);

/// Configures a [`Daemon`].
#[derive(Debug)]
pub struct DaemonBuilder {
    config: CraftConfig,
    paths: CraftPaths,
    socket: Option<PathBuf>,
    listen: Listen,
    handle_signals: bool,
    compose: ComposeOptions,
}

impl DaemonBuilder {
    /// Listen on this unix socket instead of the configured one (`--socket`).
    #[must_use]
    pub fn socket(mut self, path: impl Into<PathBuf>) -> Self {
        self.socket = Some(path.into());
        self
    }

    /// Choose the TCP listener (`--listen`). Default: from the configuration.
    #[must_use]
    pub const fn listen(mut self, listen: Listen) -> Self {
        self.listen = listen;
        self
    }

    /// Install `SIGTERM` / `SIGINT` handlers when the daemon starts. The
    /// binary does; an embedder (and tests running several daemons in one
    /// process) usually does not. Default: `false`.
    #[must_use]
    pub const fn handle_signals(mut self, yes: bool) -> Self {
        self.handle_signals = yes;
        self
    }

    /// Concurrent turns of the in-process worker (default 4).
    #[must_use]
    pub const fn worker_capacity(mut self, capacity: u32) -> Self {
        self.compose.worker_capacity = capacity;
        self
    }

    /// Share the log pipeline's redactor, so secrets resolved at start are
    /// also scrubbed from logs.
    #[must_use]
    pub fn redactor(mut self, redactor: Arc<Redactor>) -> Self {
        self.compose.redactor = Some(redactor);
        self
    }

    /// Use this metrics registry (default: a fresh one with the catalog).
    #[must_use]
    pub fn metrics(mut self, metrics: MetricsRegistry) -> Self {
        self.compose.metrics = Some(metrics);
        self
    }

    /// Agent Skills locations, trust and limits (default: no user locations,
    /// no trusted workspace; see [`compose::skills`]).
    #[must_use]
    pub fn skills(mut self, config: craft_skills::SkillsConfig) -> Self {
        self.compose.skills = config;
        self
    }

    /// Operator-owned instruction locations (managed and user `CLAUDE.md`,
    /// user rules; default: none, see
    /// [`ComposeOptions::instruction_sources`](crate::compose::ComposeOptions)).
    #[must_use]
    pub fn instruction_sources(mut self, sources: craft_instructions::OperatorSources) -> Self {
        self.compose.instruction_sources = sources;
        self
    }

    /// Wrap the turn runner (embedding hook; see [`RunnerDecorator`]).
    #[must_use]
    pub fn runner_decorator(mut self, decorator: RunnerDecorator) -> Self {
        self.compose.runner_decorator = Some(decorator);
        self
    }

    /// Take the instance lock and compose the daemon. Nothing is served and
    /// no recovery has run when this returns.
    ///
    /// # Errors
    ///
    /// [`DaemonError::Lifecycle`] (lock held, unsafe runtime directory,
    /// occupied socket path), [`DaemonError::Config`], [`DaemonError::Storage`]
    /// or [`DaemonError::Compose`].
    pub async fn build(self) -> Result<Daemon, DaemonError> {
        // An embedder may hand over a configuration that never went through
        // the loader: validate it here, before anything is touched.
        let errors: Vec<String> = self
            .config
            .validate()
            .into_iter()
            .filter(|d| d.severity == craft_config::Severity::Error)
            .map(|d| format!("{}: {}", d.path, d.message))
            .collect();
        if !errors.is_empty() {
            return Err(DaemonError::Config(errors.join("; ")));
        }

        let runtime = self.paths.runtime_dir().to_path_buf();
        runtime_dir::prepare(&runtime)?;
        let lock = DaemonLock::acquire(&self.paths.lock_file())?;
        #[cfg(unix)]
        runtime_dir::verify_owner(&runtime, lock.owner_uid()?)?;

        let socket_path =
            compose::server::socket_path(&self.config, &self.paths, self.socket.as_ref());
        // Validate the listeners before anything durable is opened.
        let server_config =
            compose::server::config(&self.config, socket_path.clone(), self.listen)?;
        if socket::clear_stale_socket(&socket_path)? == socket::SocketState::StaleRemoved {
            tracing::info!(
                component = "daemon",
                socket = %socket_path.display(),
                "removed a stale socket left by a previous daemon"
            );
        }

        let composition = compose::build(&self.config, &self.paths, self.compose).await?;
        let config_tokens =
            compose::server::config_tokens(&self.config, &composition.redactor).await?;
        Ok(Daemon {
            config: self.config,
            paths: self.paths,
            socket_path,
            server_config,
            handle_signals: self.handle_signals,
            lock,
            composition,
            config_tokens,
        })
    }
}

/// A composed daemon that holds the instance lock and is not serving yet.
#[derive(Debug)]
pub struct Daemon {
    config: CraftConfig,
    paths: CraftPaths,
    socket_path: PathBuf,
    server_config: ServerConfig,
    handle_signals: bool,
    lock: DaemonLock,
    composition: Composition,
    /// Resolved `[server.auth] token` (imported when serving starts).
    config_tokens: Vec<ConfigToken>,
}

impl Daemon {
    /// Start configuring a daemon for `config` and `paths`.
    #[must_use]
    pub fn builder(config: CraftConfig, paths: CraftPaths) -> DaemonBuilder {
        DaemonBuilder {
            config,
            paths,
            socket: None,
            listen: Listen::default(),
            handle_signals: false,
            compose: ComposeOptions::default(),
        }
    }

    /// The providers that were (and were not) set up.
    #[must_use]
    pub fn providers(&self) -> &ProviderStack {
        &self.composition.providers
    }

    /// The shutdown deadline from `[shutdown] deadline_seconds`.
    #[must_use]
    pub const fn shutdown_deadline(&self) -> Duration {
        Duration::from_secs(self.config.shutdown.deadline_seconds)
    }

    /// Recover, start the background tasks, listen and write the pid file.
    ///
    /// # Errors
    ///
    /// When recovery fails, a listener cannot be bound or the pid file cannot
    /// be written. Everything already started is stopped again (bounded) and
    /// the lock is released.
    pub async fn start(self) -> Result<DaemonHandle, DaemonError> {
        let Self {
            config,
            paths,
            socket_path,
            server_config,
            handle_signals,
            lock,
            composition,
            config_tokens,
        } = self;
        let started_at = Utc::now();
        let signal = ShutdownSignal::new();
        let stop = CancellationToken::new();
        let deadline = Duration::from_secs(config.shutdown.deadline_seconds);
        let mut running = Running {
            composition: Some(composition),
            relay: None,
            sweeper: None,
            replays: None,
            delegation_sweeper: None,
            scratch_sweeper: None,
            server: None,
            pid: None,
            lock: Some(lock),
            socket_path: socket_path.clone(),
            signal: signal.clone(),
            stop: stop.clone(),
            tasks: Vec::new(),
        };

        match Self::bring_up(
            &mut running,
            server_config,
            config_tokens,
            &paths,
            started_at,
            handle_signals,
        )
        .await
        {
            Ok((startup, local_addr)) => {
                tracing::info!(
                    component = "daemon",
                    socket = %socket_path.display(),
                    tcp = ?local_addr,
                    pid = std::process::id(),
                    version = env!("CARGO_PKG_VERSION"),
                    "craft daemon is serving"
                );
                Ok(DaemonHandle {
                    inner: Arc::new(HandleInner {
                        socket_path,
                        pid_file: paths.pid_file(),
                        local_addr,
                        startup,
                        signal,
                        default_deadline: deadline,
                        state: Mutex::new(State::Running(Box::new(running))),
                    }),
                })
            }
            Err(e) => {
                tracing::error!(component = "daemon", error = %e, "startup failed; stopping");
                let _ = running.stop_all(FAST_STEP_GRACE * 4).await;
                Err(e)
            }
        }
    }

    async fn bring_up(
        running: &mut Running,
        server_config: ServerConfig,
        config_tokens: Vec<ConfigToken>,
        paths: &CraftPaths,
        started_at: chrono::DateTime<Utc>,
        handle_signals: bool,
    ) -> Result<(StartupReport, Option<SocketAddr>), DaemonError> {
        let Some(composition) = running.composition.as_ref() else {
            return Err(DaemonError::compose("the daemon", "nothing was composed"));
        };
        for skipped in &composition.providers.skipped {
            tracing::warn!(
                component = "daemon",
                provider = %skipped.name,
                reason = %skipped.reason,
                "configured provider is not usable"
            );
        }
        if !composition.providers.is_configured() {
            tracing::warn!(
                component = "daemon",
                "no provider is usable: sessions can be managed, turns will fail with a configuration error"
            );
        }

        // 6. recovery, before any client can start work. Background tasks
        // first: the previous incarnation's are marked lost (never
        // completed), so the supervisor's pass does not mistake their
        // processes for in-flight work of a turn.
        let lost = composition
            .background
            .recover()
            .await
            .map_err(|e| DaemonError::compose("background work recovery", e))?;
        if lost > 0 {
            tracing::info!(
                component = "daemon",
                background_tasks_lost = lost,
                "background tasks of the previous run marked lost"
            );
        }
        let startup = composition
            .supervisor
            .recover_on_startup()
            .await
            .map_err(|e| DaemonError::compose("startup recovery", e))?;
        tracing::info!(
            component = "daemon",
            sessions_scanned = startup.sessions_scanned,
            foreign_runtimes_fenced = startup.foreign_runtimes_fenced.len(),
            resumes_scheduled = startup.resumes_scheduled.len(),
            turns_requeued = startup.turns_requeued,
            processes_reconciled = startup.processes_reconciled,
            sessions_interrupted = startup.recovery.sessions_interrupted.len(),
            approvals_kept_pending = startup.recovery.approvals_kept_pending,
            "startup recovery finished"
        );

        // Delegations whose child finished while no reactor ran (the
        // outbox replays most of them; this settles the rest). Best effort:
        // a failure is retried by the next start.
        match composition
            .services
            .orchestration
            .reconcile_active_delegations()
            .await
        {
            Ok(settled) => tracing::info!(
                component = "daemon",
                delegations_settled = settled,
                "delegation reconciliation finished"
            ),
            Err(e) => tracing::warn!(
                component = "daemon",
                error = %e,
                "delegation reconciliation failed; retried at the next start"
            ),
        }

        // 8. owned background tasks (the relay also applies the settlement
        // follow-ups: child results, parent wake-ups, cascades, late steers).
        // MCP servers connect in the background; their tools appear in the
        // registry when each server is ready.
        composition.mcp.start_eager();
        running.relay = Some(composition.services.start_relay());
        running.sweeper = Some(composition.services.start_approval_sweeper());
        running.replays = Some(
            composition
                .services
                .replay
                .start_reconciler(craft_application::services::debug::RECONCILE_INTERVAL),
        );
        // Times out delegations past their wall-clock limit.
        running.delegation_sweeper = Some(composition.services.start_delegation_sweeper());
        // Removes the scratch directories of deleted and archived sessions
        // once they are stale (ADR 0030). First pass now, then periodically.
        if let Some((scratch, sweep)) = &composition.scratch {
            running.scratch_sweeper = Some(scratch.start_sweeper(
                Arc::clone(&composition.services.ctx.ports.sessions),
                *sweep,
            ));
        }
        composition.background.start();
        let swept = composition.background.sweep_logs().await;
        if swept > 0 {
            tracing::info!(
                component = "daemon",
                process_logs_removed = swept,
                "expired process logs removed"
            );
        }

        // 9. serve, with durable API tokens. The daemon runs the shutdown
        // sequence itself (the server's two phases around the supervisor).
        let tokens = DurableTokenStore::open(Arc::new(composition.store.clone()))
            .await
            .map_err(|e| DaemonError::compose("the API token store", e))?;
        let server = Server::builder()
            .services(composition.services.clone())
            .config(server_config)
            .token_store(Arc::new(tokens))
            .config_tokens(config_tokens)
            .managed_shutdown(true)
            .process_control(Arc::clone(&composition.process_control))
            .skill_catalog(Arc::new(composition.skills.clone()))
            .rewind_service(Arc::clone(&composition.rewind))
            .background_control(composition.background.control())
            .memory_service(Arc::clone(&composition.memory))
            .metrics_registry(composition.metrics.clone())
            .build()
            .map_err(|e| DaemonError::Server(e.to_string()))?
            .serve()
            .await
            .map_err(|e| DaemonError::Server(e.to_string()))?;
        let local_addr = server.local_addr();
        running.server = Some(server.clone());

        // 10. pid file, now that we are listening.
        running.pid = Some(PidFile::write(
            &paths.pid_file(),
            &PidInfo::current(started_at, &running.socket_path),
        )?);

        // `system.shutdown` only drains the server (managed shutdown): run the
        // ordered sequence.
        let signal = running.signal.clone();
        let stop = running.stop.clone();
        running.tasks.push(tokio::spawn(async move {
            tokio::select! {
                () = stop.cancelled() => {}
                _ = server.shutdown_requested() => {
                    tracing::info!(component = "daemon", "system.shutdown requested; shutting down");
                    signal.request_graceful();
                }
            }
        }));
        if handle_signals {
            let listener = spawn_signal_listener(running.signal.clone(), running.stop.clone())
                .map_err(|e| DaemonError::compose("signal handling", e))?;
            running.tasks.push(listener);
        }
        Ok((startup, local_addr))
    }

    /// Start, serve until a shutdown is requested (signal, `system.shutdown`
    /// or [`DaemonHandle::request_shutdown`]), then shut down within the
    /// configured deadline.
    ///
    /// # Errors
    ///
    /// See [`start`](Self::start).
    pub async fn run(self) -> Result<ShutdownReport, DaemonError> {
        let handle = self.start().await?;
        handle.shutdown_requested().await;
        Ok(handle.shutdown(handle.default_deadline()).await)
    }
}

/// What a shutdown did.
#[derive(Debug, Clone, Default)]
pub struct ShutdownReport {
    /// Every step finished within its budget and left nothing behind.
    pub clean: bool,
    /// A second signal (or an exhausted deadline) cut steps short.
    pub forced: bool,
    /// Wall time of the shutdown.
    pub elapsed: Duration,
    /// The server's report (`None`: it was never started).
    pub server: Option<craft_server::ShutdownReport>,
    /// The supervisor's report (`None`: the step was cut short).
    pub supervisor: Option<craft_runtime::supervisor::ShutdownReport>,
    /// The worker processes' report (`None`: in-process worker).
    pub workers: Option<crate::workers::PoolShutdownReport>,
    /// Whether the outbox relay stopped by itself.
    pub relay_graceful: bool,
    /// Whether the approval and delegation timeout sweepers stopped by
    /// themselves.
    pub sweeper_graceful: bool,
    /// Whether storage was checkpointed and closed in time.
    pub storage_closed: bool,
    /// Whether the pid file is gone.
    pub pid_file_removed: bool,
    /// Whether the unix socket is gone.
    pub socket_removed: bool,
}

/// Everything a started daemon owns. Stopped exactly once by [`Running::stop_all`].
struct Running {
    composition: Option<Composition>,
    relay: Option<RelayHandle>,
    sweeper: Option<SweeperHandle>,
    replays: Option<craft_application::services::debug::ReconcilerHandle>,
    delegation_sweeper: Option<DelegationSweeperHandle>,
    scratch_sweeper: Option<crate::adapters::ScratchSweeperHandle>,
    server: Option<ServerHandle>,
    pid: Option<PidFile>,
    lock: Option<DaemonLock>,
    socket_path: PathBuf,
    signal: ShutdownSignal,
    stop: CancellationToken,
    tasks: Vec<JoinHandle<()>>,
}

impl Running {
    /// Run `step` for at most `budget`; after a second signal, for at most
    /// [`FAST_STEP_GRACE`]. `None` when it was cut short.
    async fn bounded<T>(
        &self,
        name: &'static str,
        budget: Duration,
        step: impl Future<Output = T>,
    ) -> Option<T> {
        tokio::pin!(step);
        let outcome = tokio::select! {
            biased;
            () = self.signal.reached(ShutdownUrgency::Immediate) => {
                tokio::time::timeout(FAST_STEP_GRACE, &mut step).await.ok()
            }
            r = tokio::time::timeout(budget, &mut step) => r.ok(),
        };
        if outcome.is_none() {
            tracing::warn!(component = "daemon", step = name, "shutdown step cut short");
        }
        outcome
    }

    /// The server's close phase, bounded by `budget` (and by the server's own
    /// drain deadline).
    async fn close_server(
        &self,
        server: &ServerHandle,
        budget: Duration,
        report: &mut ShutdownReport,
        cut: &mut bool,
    ) {
        let drain = server.shared().config.shutdown_deadline;
        match self
            .bounded("server", budget, server.close(drain.min(budget)))
            .await
        {
            Some(r) => report.server = Some(r),
            None => *cut = true,
        }
    }

    async fn stop_all(&mut self, deadline: Duration) -> ShutdownReport {
        let started = Instant::now();
        let remaining = |reserve: Duration| {
            deadline
                .saturating_sub(started.elapsed())
                .saturating_sub(reserve)
                .max(Duration::from_millis(50))
        };
        let mut report = ShutdownReport::default();
        let mut cut = false;

        // 1. server, drain: stop accepting and refusing new requests; clients
        // stay connected and subscribed.
        let server = self.server.take();
        if let Some(server) = &server {
            let drained = server.begin_drain();
            tracing::debug!(
                component = "daemon",
                notified = drained.connections_notified,
                "server draining"
            );
        }

        if let Some(composition) = self.composition.take() {
            let Composition {
                store,
                supervisor,
                worker,
                worker_pool,
                executors,
                process_recorder,
                mcp,
                background,
                ..
            } = composition;

            // 1b. background work: stop watchers before processes are
            // terminated, so a shutdown is never reported as a task's end.
            let budget = remaining(STORAGE_RESERVE);
            if self
                .bounded(
                    "background work",
                    budget + FAST_STEP_GRACE,
                    background.shutdown(budget),
                )
                .await
                != Some(true)
            {
                cut = true;
            }

            // 2. supervisor: stop assigning, park running turns (persisted),
            // processes per policy.
            let budget = remaining(STORAGE_RESERVE);
            match self
                .bounded(
                    "supervisor",
                    budget + FAST_STEP_GRACE,
                    supervisor.shutdown(Some(budget)),
                )
                .await
            {
                Some(r) => report.supervisor = Some(r),
                None => cut = true,
            }
            // 2b. worker processes (asked to stop by the supervisor): wait
            // for them within the budget, kill stragglers (ADR 0018).
            if let Some(pool) = worker_pool {
                report.workers = Some(pool.shutdown(remaining(STORAGE_RESERVE)).await);
            }

            // 2c. MCP servers: close connections, kill stdio servers that do
            // not exit (no turn uses them any more).
            let budget = remaining(STORAGE_RESERVE);
            if self
                .bounded(
                    "mcp servers",
                    budget + FAST_STEP_GRACE,
                    mcp.shutdown(budget),
                )
                .await
                .is_none()
            {
                cut = true;
            }

            // 3. process lifecycle reported so far.
            let budget = remaining(STORAGE_RESERVE);
            if self
                .bounded(
                    "process recorder",
                    budget + FAST_STEP_GRACE,
                    process_recorder.shutdown(budget),
                )
                .await
                != Some(true)
            {
                cut = true;
            }

            // 4. relay flush: every committed event reaches the hub, and so
            // the subscribers that are still connected.
            if let Some(relay) = &self.relay {
                let budget = remaining(STORAGE_RESERVE);
                match self.bounded("relay flush", budget, relay.drain()).await {
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        tracing::warn!(component = "daemon", error = %e, "relay flush failed");
                    }
                    None => cut = true,
                }
            }

            // 5. server, close: flush subscriptions, close connections, remove
            // the socket.
            if let Some(server) = &server {
                self.close_server(server, remaining(STORAGE_RESERVE), &mut report, &mut cut)
                    .await;
            }

            // 6. relay, then sweeper.
            if let Some(relay) = self.relay.take() {
                let budget = remaining(STORAGE_RESERVE);
                report.relay_graceful = self
                    .bounded(
                        "outbox relay",
                        budget + FAST_STEP_GRACE,
                        relay.shutdown(budget),
                    )
                    .await
                    .is_some_and(|r| r.graceful);
            } else {
                report.relay_graceful = true;
            }
            if let Some(sweeper) = self.sweeper.take() {
                let budget = remaining(STORAGE_RESERVE);
                report.sweeper_graceful = self
                    .bounded(
                        "approval sweeper",
                        budget + FAST_STEP_GRACE,
                        sweeper.shutdown(budget),
                    )
                    .await
                    .unwrap_or(false);
            } else {
                report.sweeper_graceful = true;
            }
            if let Some(replays) = self.replays.take() {
                let budget = remaining(STORAGE_RESERVE);
                let _ = self
                    .bounded(
                        "replay reconciler",
                        budget + FAST_STEP_GRACE,
                        replays.shutdown(budget),
                    )
                    .await;
            }
            if let Some(sweeper) = self.delegation_sweeper.take() {
                let budget = remaining(STORAGE_RESERVE);
                let graceful = self
                    .bounded(
                        "delegation timeout sweeper",
                        budget + FAST_STEP_GRACE,
                        sweeper.shutdown(budget),
                    )
                    .await
                    .unwrap_or(false);
                report.sweeper_graceful &= graceful;
            }
            if let Some(sweeper) = self.scratch_sweeper.take() {
                let budget = remaining(STORAGE_RESERVE);
                let _ = self
                    .bounded(
                        "scratch sweeper",
                        budget + FAST_STEP_GRACE,
                        sweeper.shutdown(budget),
                    )
                    .await;
            }

            // 7. executors.
            let budget = remaining(STORAGE_RESERVE);
            if let Some(failures) = self
                .bounded("executors", budget, executors.shutdown_all())
                .await
            {
                for (id, error) in failures {
                    tracing::warn!(component = "daemon", executor = %id, error = %error, "executor shutdown failed");
                }
            }

            // 8. storage: checkpoint and close. Everything that writes has
            // stopped; what was cut short is dropped here, which aborts its
            // tasks before the pools close.
            drop(worker);
            drop(supervisor);
            report.storage_closed = tokio::time::timeout(
                remaining(Duration::ZERO).clamp(FAST_STEP_GRACE, STORAGE_CLOSE_LIMIT),
                store.close(),
            )
            .await
            .is_ok();
        } else {
            if let Some(server) = &server {
                self.close_server(server, remaining(STORAGE_RESERVE), &mut report, &mut cut)
                    .await;
            }
            report.relay_graceful = true;
            report.sweeper_graceful = true;
            report.storage_closed = true;
        }

        // 9. lifecycle files.
        self.stop.cancel();
        for task in self.tasks.drain(..) {
            task.abort();
            let _ = task.await;
        }
        report.pid_file_removed = match self.pid.take() {
            Some(mut pid) => {
                pid.remove();
                !pid.path().exists()
            }
            // Never written (startup failed before listening).
            None => true,
        };
        // The server removes its socket; a server that was cut short may not
        // have. We hold the lock, so the path is ours to clean.
        let _ = socket::clear_stale_socket(&self.socket_path);
        report.socket_removed = !self.socket_path.exists();

        // 10. the lock, last.
        if let Some(lock) = self.lock.take() {
            lock.release();
        }

        report.forced = cut || self.signal.urgency() == ShutdownUrgency::Immediate;
        report.elapsed = started.elapsed();
        report.clean = !report.forced
            && report.storage_closed
            && report.relay_graceful
            && report.sweeper_graceful
            && report.socket_removed
            && report
                .server
                .as_ref()
                .is_none_or(|s| s.tasks_remaining == 0)
            && report
                .supervisor
                .as_ref()
                .is_none_or(|s| !s.timed_out && s.leaked_tasks == 0)
            && report.workers.as_ref().is_none_or(|w| w.leaked_tasks == 0);
        tracing::info!(
            component = "daemon",
            clean = report.clean,
            forced = report.forced,
            elapsed_ms = u64::try_from(report.elapsed.as_millis()).unwrap_or(u64::MAX),
            "craft daemon stopped"
        );
        report
    }
}

impl Drop for Running {
    /// The abrupt path (the last handle was dropped without `shutdown`, or
    /// startup failed half-way): stop the tasks this struct owns. The
    /// subsystems stop their own tasks when they are dropped; nothing is
    /// persisted here.
    fn drop(&mut self) {
        self.stop.cancel();
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl std::fmt::Debug for Running {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Running")
            .field("socket_path", &self.socket_path)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
enum State {
    Running(Box<Running>),
    Stopped(ShutdownReport),
}

#[derive(Debug)]
struct HandleInner {
    socket_path: PathBuf,
    pid_file: PathBuf,
    local_addr: Option<SocketAddr>,
    startup: StartupReport,
    signal: ShutdownSignal,
    default_deadline: Duration,
    state: Mutex<State>,
}

/// A running daemon. Cheap to clone. Call [`shutdown`](Self::shutdown) to stop
/// it: dropping the last handle without doing so aborts the daemon's tasks
/// without the ordered shutdown (durable state stays consistent and the next
/// start recovers, but turns are not parked gracefully).
#[derive(Debug, Clone)]
pub struct DaemonHandle {
    inner: Arc<HandleInner>,
}

impl DaemonHandle {
    /// The unix socket clients connect to.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.inner.socket_path
    }

    /// The bound TCP address, when a TCP listener is open (the real port when
    /// `0` was requested).
    #[must_use]
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.inner.local_addr
    }

    /// The pid file written at start.
    #[must_use]
    pub fn pid_file(&self) -> &Path {
        &self.inner.pid_file
    }

    /// What the startup recovery pass did.
    #[must_use]
    pub fn startup_report(&self) -> &StartupReport {
        &self.inner.startup
    }

    /// The deadline from `[shutdown] deadline_seconds`.
    #[must_use]
    pub fn default_deadline(&self) -> Duration {
        self.inner.default_deadline
    }

    /// Ask for a shutdown, as a signal would (a second call asks for the fast
    /// path). Does not wait; see [`shutdown`](Self::shutdown).
    pub fn request_shutdown(&self) {
        self.inner.signal.request();
    }

    /// Resolve once a shutdown was requested by a signal, by
    /// `system.shutdown` or by [`request_shutdown`](Self::request_shutdown).
    pub async fn shutdown_requested(&self) {
        self.inner.signal.reached(ShutdownUrgency::Graceful).await;
    }

    /// Run the ordered shutdown within `deadline`. Idempotent: later calls
    /// (and concurrent ones) return the first report.
    pub async fn shutdown(&self, deadline: Duration) -> ShutdownReport {
        // Callers waiting on the lock must also see "shutdown requested".
        self.inner.signal.request_graceful();
        let mut state = self.inner.state.lock().await;
        match &mut *state {
            State::Stopped(report) => report.clone(),
            State::Running(running) => {
                let report = running.stop_all(deadline).await;
                *state = State::Stopped(report.clone());
                report
            }
        }
    }
}
