//! Composition: building every subsystem from the configuration and wiring
//! them together. Each submodule builds one area; [`build`] runs them in the
//! one order in which every dependency already exists.
//!
//! ```text
//! storage ──▶ execution ──▶ supervisor ──▶ services ──▶ providers
//!                                              │            │
//!                                              ▼            ▼
//!                                            tools ──▶ worker (runner + gateway + host)
//!                                              │            │
//!                                              ▼            ▼
//!                                   mcp (adds tools)   process recorder / process control
//! ```
//!
//! The skills registry ([`skills`]) has no dependencies; it feeds the
//! runner's context engine and the server's `skill.list`.
//!
//! Nothing here listens, recovers or accepts work: that is
//! [`Daemon::start`](crate::Daemon::start).

pub mod agents;
pub mod checkpoints;
pub mod execution;
pub mod mcp;
pub mod providers;
pub mod runtime;
pub mod server;
pub mod skills;
pub mod stack;
pub mod storage;
pub mod tools;
pub mod workers;

use std::sync::Arc;

use craft_application::ports::{
    IdGenerator, InstructionActivationRepo, RandomIdGenerator, UsageRepo,
};
use craft_application::services::{
    AgenticMemoryService, Collaborators, ControlsConfig, MessagingLimits, ServiceContext,
    ServiceExtensions, ServiceLimits, Services,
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

use crate::adapters::{
    ExecutorInstructionFiles, ExecutorWorkspaceInspector, InstructionSettings,
    ManagedProcessControl, ProcessEventRecorder, RedactorSecretDetector, RegistryModelCatalog,
    SkillsAdapter,
};
use crate::error::DaemonError;
use craft_runtime::context::InstructionFiles;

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
    /// Agent Skills locations, trust and limits. The default has no user
    /// locations and trusts no workspace (see [`skills`]). The workspace
    /// trust decision is also the trust label of instruction files.
    pub skills: craft_skills::SkillsConfig,
    /// Operator-owned instruction locations (managed and user `CLAUDE.md`,
    /// user rules). The default has none, so embedders and tests never read
    /// the real home directory; the daemon binary fills them from the
    /// environment ([`crate::adapters::operator_sources_from_process_env`]).
    pub instruction_sources: craft_instructions::OperatorSources,
    /// Where configuration profiles (ADR 0031) are read from. The default
    /// has no files, so embedders and tests never read the real home
    /// directory: no profile is defined, and only the base defaults of the
    /// configuration (`agent.default_reasoning_effort`,
    /// `permissions.default_mode`) apply to new sessions. The daemon binary
    /// passes its own files, environment and `--profile`.
    pub config_profiles: crate::adapters::ProfileSources,
}

impl Default for ComposeOptions {
    fn default() -> Self {
        Self {
            worker_capacity: 4,
            redactor: None,
            metrics: None,
            runner_decorator: None,
            skills: craft_skills::SkillsConfig::default(),
            instruction_sources: craft_instructions::OperatorSources::default(),
            config_profiles: crate::adapters::ProfileSources::default(),
        }
    }
}

impl std::fmt::Debug for ComposeOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComposeOptions")
            .field("worker_capacity", &self.worker_capacity)
            .field("runner_decorator", &self.runner_decorator.is_some())
            .field("skills", &self.skills)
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
    /// Background shells and monitors (WP5).
    pub background: crate::background::BackgroundWork,
    /// Providers (kept for diagnostics).
    pub providers: providers::ProviderStack,
    /// Metrics registry served at `/metrics`.
    pub metrics: MetricsRegistry,
    /// The redactor every component shares.
    pub redactor: Arc<Redactor>,
    /// MCP servers (started by `Daemon::start`, stopped on shutdown).
    pub mcp: craft_mcp::McpManager,
    /// Installed Agent Skills (runner context and `skill.list`).
    pub skills: SkillsAdapter,
    /// Checkpoints and rewind (ADR 0021).
    pub rewind: Arc<craft_application::services::RewindService>,
    /// Agentic memory (WP12): the service behind `memory.*`, over the SQLite
    /// store, refusing secrets with the shared redactor.
    pub memory: Arc<AgenticMemoryService>,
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

    // One policy store for the broker (evaluation, grants from the broker
    // API) and the application (grants after `permission.approve`, the
    // policy listing): configured rule ids must be the same in both.
    let policies = tools::policy_store(config, &storage, clock.now())?;
    let ctx = Arc::new(
        ServiceContext::new(
            storage.ports.clone(),
            Collaborators {
                runtime_control: Arc::clone(&supervisor) as _,
                scheduler: Arc::clone(&supervisor) as _,
                workspace_ops: Arc::clone(&execution.workspace_ops),
                approval_policy: Arc::new(tools::policy_admin(config, &storage, policies.clone())),
            },
            Arc::clone(&clock),
            Arc::clone(&ids),
            ServiceLimits {
                delegation: agents::delegation_limits(config),
                delegation_timeouts: agents::delegation_timeouts(config),
                messaging: messaging_limits(&config.messaging),
                ..ServiceLimits::default()
            },
        )
        .with_agent_catalog(agents::catalog(config)?),
    );
    let checkpoints = checkpoints::build(&config.checkpoints, paths, &ctx, &storage)?;
    let providers = providers::build(config, &redactor, Some(&metrics)).await?;

    let skills = skills::build(&options.skills);
    // Instruction memory (WP12 T2): one adapter over the executors serves the
    // runner's contributor and `instructions.resolve`.
    let instruction_settings =
        InstructionSettings::from_config(&config.instructions, options.instruction_sources.clone());
    let instruction_files = Arc::new(ExecutorInstructionFiles::new(
        Arc::clone(&execution.executors),
        &config.execution,
        &redactor,
        instruction_settings.clone(),
        options.skills.trust.clone(),
    ));
    let activations: Arc<dyn InstructionActivationRepo> = Arc::new(storage.store.clone());
    let usage: Arc<dyn UsageRepo> = Arc::new(storage.store.clone());
    // Session controls: model catalog, usage records and workspace views.
    let services = Services::new(Arc::clone(&ctx))
        .with_extensions(ServiceExtensions {
            catalog: Arc::new(RegistryModelCatalog::new(&providers)),
            usage: Some(Arc::clone(&usage)),
            inspector: Arc::new(ExecutorWorkspaceInspector::new(
                Arc::clone(&execution.executor),
                Arc::clone(&redactor),
            )),
            controls: ControlsConfig {
                compaction_threshold: Some(runtime::context_config().compaction_threshold),
            },
        })
        // Configuration profiles: `profile` on `session.create`,
        // `session.set_profile`, `profile.list` (ADR 0031).
        .with_config_profiles(Arc::new(crate::adapters::ConfigProfileAdapter::new(
            options.config_profiles.clone(),
            config,
        )))
        // Replay and debugging: the replay-aware runner is installed by
        // `runtime::worker`, so executing replay modes are enabled here; export
        // bundles are sanitized with the shared redactor and stored as artifacts.
        .with_instructions(
            Arc::clone(&instruction_files) as _,
            Some(Arc::clone(&activations)),
            instruction_settings.enabled,
        )
        .with_debugging(
            Some(Arc::new(craft_replay::ReplayCapability)),
            Some(Arc::new(craft_replay::RedactingSanitizer::new(Arc::clone(
                &redactor,
            )))),
            Some(Arc::clone(&storage.artifacts) as _),
        )
        // Agent hub: feed, attention, preferences, activity and usage (ADR 0022).
        .with_hub_state(Arc::new(storage.store.clone()));

    // Agentic memory: entries in the daemon database; secrets refused with the
    // same redactor the logs use (it knows runtime-registered secrets).
    let memory = Arc::new(
        AgenticMemoryService::new(Arc::clone(&ctx), Arc::new(storage.store.clone()))
            .with_detector(Arc::new(RedactorSecretDetector::new(Arc::clone(&redactor)))),
    );

    // One fenced gateway for the worker(s) and the tools' live output.
    let gateway = runtime::store_gateway(
        &storage.ports,
        &services,
        &clock,
        &ids,
        supervisor_config.lease_ttl,
        activations,
    );
    // Background work (WP5): one hook, see `crate::background::compose`.
    let background = crate::background::compose(config, &ctx, &storage, &execution, &redactor);
    let tools = tools::build(
        config,
        &ctx,
        &storage,
        &execution,
        &redactor,
        &metrics,
        policies,
        Arc::new(services.replay.clone()),
        Arc::new(gateway.clone()),
        checkpoints.hook.clone(),
        instruction_settings
            .enabled
            .then(|| Arc::clone(&instruction_files) as Arc<dyn InstructionFiles>),
    )?;
    // Background tools (`run_in_background`, promotion, monitors) are
    // registered on the daemon's in-process tool runtime only: a
    // `craft-worker` process builds its stack without a process manager, so
    // `tool.background` and monitors work with in-process workers only.
    tools
        .runtime
        .register_background(background.host(), background.promotions());
    let mcp = mcp::build(config, &tools.registry, &redactor)?;

    let (worker, worker_pool) = match config.execution.workers.mode {
        WorkerMode::InProcess => {
            let worker = runtime::worker(runtime::WorkerParts {
                config,
                ports: &storage.ports,
                gateway,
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
                skills: Arc::new(skills.clone()),
            })
            .await?;
            (Some(worker), None)
        }
        WorkerMode::Process => {
            let pool = workers::pool(workers::PoolParts {
                config,
                paths,
                ports: &storage.ports,
                gateway,
                usage,
                clock: &clock,
                ids: &ids,
                stack_ports: &tools.ports,
                execution: &execution,
                supervisor: &supervisor,
                supervisor_config: &supervisor_config,
                skills: &options.skills,
                instructions: &instruction_settings,
            })?;
            (None, Some(pool))
        }
    };

    let process_control: Arc<dyn ProcessControl> = Arc::new(
        ManagedProcessControl::new(
            Arc::clone(&ctx),
            Arc::clone(&execution.process_manager),
            execution.admission.clone(),
        )
        .with_background(background.clone()),
    );
    let process_recorder = ProcessEventRecorder::start(
        Arc::clone(&ctx),
        execution.process_events,
        services.events.hub().clone(),
    );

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
        background,
        providers,
        metrics,
        redactor,
        mcp,
        skills,
        rewind: checkpoints.service,
        memory,
    })
}

/// The `[messaging]` guards as the application's limits (WP11).
fn messaging_limits(c: &craft_config::MessagingConfig) -> MessagingLimits {
    let d = MessagingLimits::default();
    MessagingLimits {
        max_body_bytes: usize::try_from(c.max_body_bytes).unwrap_or(d.max_body_bytes),
        rate_limit: c.rate_limit,
        rate_window: std::time::Duration::from_secs(c.rate_window_secs.max(1)),
        duplicate_window: std::time::Duration::from_secs(c.duplicate_window_secs),
        max_hops: c.max_hops,
        queue_cap: c.queue_cap,
        idle_watch_ttl: chrono::Duration::seconds(
            i64::try_from(c.idle_watch_ttl_secs)
                .unwrap_or(i64::MAX / 1000)
                .max(1),
        ),
        max_idle_watches: usize::try_from(c.max_idle_watches).unwrap_or(d.max_idle_watches),
        ..d
    }
}
