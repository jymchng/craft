//! Composition: building every subsystem from the configuration and wiring
//! them together. Each submodule builds one area; [`build`] runs them in the
//! one order in which every dependency already exists.
//!
//! ```text
//! storage ──▶ execution ──▶ supervisor ──▶ services ──▶ providers
//!                                              │            │
//!                                              ▼            ▼
//!                                            tools ──▶ worker (runner + gateway + host)
//!                                                           │
//!                                                           ▼
//!                                              process recorder / process control
//! ```
//!
//! Nothing here listens, recovers or accepts work: that is
//! [`Daemon::start`](crate::Daemon::start).

pub mod execution;
pub mod providers;
pub mod runtime;
pub mod server;
pub mod stack;
pub mod storage;
pub mod tools;
pub mod workers;

use std::sync::Arc;

use craft_application::ports::{IdGenerator, RandomIdGenerator, UsageRepo};
use craft_application::services::{
    Collaborators, DomainRulesOnly, ServiceContext, ServiceLimits, Services,
};
use craft_config::{CraftConfig, CraftPaths, WorkerMode};
use craft_domain::clock::{Clock, SystemClock};
use craft_execution::{ExecutorRegistry, ProcessManager};
use craft_observability::{MetricsRegistry, Redactor};
use craft_runtime::seam::TurnRunner;
use craft_runtime::supervisor::RuntimeSupervisor;
use craft_runtime::worker::WorkerHost;
use craft_server::ProcessControl;
use craft_storage::SqliteStore;

use crate::adapters::{ManagedProcessControl, ProcessEventRecorder};
use crate::error::DaemonError;

/// Wraps the turn runner the worker host drives. An embedding hook (tracing,
/// fault injection in tests); the daemon binary never sets one.
pub type RunnerDecorator = Arc<dyn Fn(Arc<dyn TurnRunner>) -> Arc<dyn TurnRunner> + Send + Sync>;

/// Knobs of the composition that are not part of the configuration file.
#[derive(Clone)]
pub struct ComposeOptions {
    /// Concurrent turns of the in-process worker.
    pub worker_capacity: u32,
    /// Shared secret redactor (the one the log pipeline uses). `None` builds
    /// one from `[observability.redaction]`.
    pub redactor: Option<Arc<Redactor>>,
    /// Shared metrics registry. `None` builds one with the catalog.
    pub metrics: Option<MetricsRegistry>,
    /// See [`RunnerDecorator`].
    pub runner_decorator: Option<RunnerDecorator>,
}

impl Default for ComposeOptions {
    fn default() -> Self {
        Self {
            worker_capacity: 4,
            redactor: None,
            metrics: None,
            runner_decorator: None,
        }
    }
}

impl std::fmt::Debug for ComposeOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComposeOptions")
            .field("worker_capacity", &self.worker_capacity)
            .field("runner_decorator", &self.runner_decorator.is_some())
            .finish_non_exhaustive()
    }
}

/// Every long-lived part of a composed daemon.
pub struct Composition {
    /// The SQLite store (closed last).
    pub store: SqliteStore,
    /// The application services the server is built over.
    pub services: Services,
    /// The runtime supervisor.
    pub supervisor: Arc<RuntimeSupervisor>,
    /// The in-process worker (`execution.workers.mode = "in-process"`).
    pub worker: Option<Arc<WorkerHost>>,
    /// The worker processes (`execution.workers.mode = "process"`).
    pub worker_pool: Option<crate::workers::WorkerPool>,
    /// Executors (shut down after the supervisor).
    pub executors: Arc<ExecutorRegistry>,
    /// Managed processes (shut down by the supervisor per policy).
    pub process_manager: Arc<ProcessManager>,
    /// Persists process lifecycle.
    pub process_recorder: ProcessEventRecorder,
    /// `process.*` mutations for the server.
    pub process_control: Arc<dyn ProcessControl>,
    /// Providers (kept for diagnostics).
    pub providers: providers::ProviderStack,
    /// Metrics registry served at `/metrics`.
    pub metrics: MetricsRegistry,
    /// The redactor every component shares.
    pub redactor: Arc<Redactor>,
}

impl std::fmt::Debug for Composition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Composition")
            .field("providers", &self.providers.registry.ids())
            .field("skipped_providers", &self.providers.skipped)
            .finish_non_exhaustive()
    }
}

/// Build every subsystem. The caller must already hold the instance lock:
/// opening the database runs migrations, and two daemons must never do that
/// (or anything after it) on the same data directory.
///
/// # Errors
///
/// See [`DaemonError`]. On error everything built so far is dropped, which
/// stops every task it owns.
pub async fn build(
    config: &CraftConfig,
    paths: &CraftPaths,
    options: ComposeOptions,
) -> Result<Composition, DaemonError> {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let ids: Arc<dyn IdGenerator> = Arc::new(RandomIdGenerator);
    let redactor = match options.redactor {
        Some(r) => r,
        None => Arc::new(
            Redactor::from_config(&config.observability.redaction)
                .map_err(|e| DaemonError::Config(format!("observability.redaction: {e}")))?,
        ),
    };
    let metrics = options
        .metrics
        .unwrap_or_else(MetricsRegistry::with_catalog);

    let storage = storage::open(config, paths, Arc::clone(&clock)).await?;
    let execution = execution::build(config, paths, &storage.ports, &redactor).await?;

    let supervisor_config = runtime::supervisor_config(config);
    let supervisor = runtime::supervisor(
        &storage.ports,
        &clock,
        &ids,
        &metrics,
        &execution.process_manager,
        supervisor_config.clone(),
    );

    let ctx = Arc::new(ServiceContext::new(
        storage.ports.clone(),
        Collaborators {
            runtime_control: Arc::clone(&supervisor) as _,
            scheduler: Arc::clone(&supervisor) as _,
            workspace_ops: Arc::clone(&execution.workspace_ops),
            approval_policy: Arc::new(DomainRulesOnly),
        },
        Arc::clone(&clock),
        Arc::clone(&ids),
        ServiceLimits::default(),
    ));
    let services = Services::new(Arc::clone(&ctx));

    let providers = providers::build(config, &redactor, Some(&metrics)).await?;
    let tools = tools::build(config, &ctx, &storage, &execution, &redactor, &metrics)?;

    let usage: Arc<dyn UsageRepo> = Arc::new(storage.store.clone());
    let (worker, worker_pool) = match config.execution.workers.mode {
        WorkerMode::InProcess => {
            let worker = runtime::worker(runtime::WorkerParts {
                config,
                ports: &storage.ports,
                services: &services,
                usage,
                clock: &clock,
                ids: &ids,
                redactor: &redactor,
                metrics: &metrics,
                providers: &providers,
                tools: tools.host,
                stack_ports: &tools.ports,
                execution: &execution,
                supervisor: &supervisor,
                supervisor_config: &supervisor_config,
                capacity: options.worker_capacity,
                runner_decorator: options.runner_decorator,
            })
            .await?;
            (Some(worker), None)
        }
        WorkerMode::Process => {
            let pool = workers::pool(workers::PoolParts {
                config,
                paths,
                ports: &storage.ports,
                services: &services,
                usage,
                clock: &clock,
                ids: &ids,
                stack_ports: &tools.ports,
                execution: &execution,
                supervisor: &supervisor,
                supervisor_config: &supervisor_config,
            })?;
            (None, Some(pool))
        }
    };

    let process_control: Arc<dyn ProcessControl> = Arc::new(ManagedProcessControl::new(
        Arc::clone(&ctx),
        Arc::clone(&execution.process_manager),
        execution.admission.clone(),
    ));
    let process_recorder = ProcessEventRecorder::start(Arc::clone(&ctx), execution.process_events);

    Ok(Composition {
        store: storage.store,
        services,
        supervisor,
        worker,
        worker_pool,
        executors: execution.executors,
        process_manager: execution.process_manager,
        process_recorder,
        process_control,
        providers,
        metrics,
        redactor,
    })
}
