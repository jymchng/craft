//! The runtime: supervisor (control plane), fenced gateway, agent runner and
//! the in-process worker host (execution plane).
//!
//! # Construction order (no cycle, no late binding)
//!
//! The application services need the supervisor (`TurnScheduler`,
//! `RuntimeControl`) and the supervisor needs the application ports. That
//! looks circular but is not: the supervisor is built from the **ports** alone
//! (for its own use of services it builds a detached context whose out-calls
//! are inert, see `craft_runtime::supervisor::detached_context`). So:
//!
//! 1. [`supervisor`]: from ports, clock, ids, metrics, process manager;
//! 2. the application `Services`, with the supervisor as collaborator;
//! 3. broker and tools (the durable approval sink needs the services);
//! 4. [`worker`]: runner, gateway and host; the host is registered with the
//!    supervisor last, and only then the startup recovery pass runs.
//!
//! Nothing is global and nothing is patched in after construction.

use std::sync::Arc;

use craft_application::ports::{
    EphemeralSink, IdGenerator, ReplayRecords, ToolHost, UsageRepo, WorkerGateway,
};
use craft_application::services::{Ports, Services};
use craft_config::CraftConfig;
use craft_domain::clock::Clock;
use craft_execution::ProcessManager;
use craft_observability::{MetricsRegistry, Redactor, RetryPolicy};
use craft_runtime::agent::{AgentProfile, AgentRegistry, AgentRunner, RunnerConfig};
use craft_runtime::context::{
    ContextConfig, ContextEngine, ConversationSource, ProjectInstructions, SkillProvider,
};
use craft_runtime::seam::TurnRunner;
use craft_runtime::spans::{SpanRecordingGateway, SpanRecordingToolHost};
use craft_runtime::supervisor::{
    RuntimeSupervisor, SupervisorConfig, SupervisorDeps, SupervisorMetrics,
};
use craft_runtime::worker::{
    EventFactory, GatewayConfig, HostConfig, HostDeps, StoreGateway, StoreWorkerDirectory,
    WorkerHost,
};

use super::execution::Execution;
use super::providers::ProviderStack;
use crate::adapters::{
    AdmittingRunner, RepoConversationSource, StoreUsageSink, UsageAccountingGateway,
};
use crate::error::DaemonError;

/// Supervisor settings from `[server.background]` and `[shutdown]`.
#[must_use]
pub fn supervisor_config(config: &CraftConfig) -> SupervisorConfig {
    SupervisorConfig::from_config(&config.server.background, &config.shutdown)
}

/// Build the supervisor (step 1 of the construction order). Spawns its owned
/// tasks; they stop in `RuntimeSupervisor::shutdown`.
#[must_use]
pub fn supervisor(
    ports: &Ports,
    clock: &Arc<dyn Clock>,
    ids: &Arc<dyn IdGenerator>,
    metrics: &MetricsRegistry,
    process_manager: &Arc<ProcessManager>,
    config: SupervisorConfig,
) -> Arc<RuntimeSupervisor> {
    RuntimeSupervisor::new(
        SupervisorDeps {
            ports: ports.clone(),
            clock: Arc::clone(clock),
            ids: Arc::clone(ids),
            metrics: SupervisorMetrics::new(metrics),
            process_manager: Some(Arc::clone(process_manager)),
        },
        config,
    )
}

/// What [`worker`] needs.
pub struct WorkerParts<'a> {
    /// Loaded configuration.
    pub config: &'a CraftConfig,
    /// Application ports.
    pub ports: &'a Ports,
    /// Application services (the gateway's live-delivery sink lives there).
    pub services: &'a Services,
    /// Usage records (not part of [`Ports`]).
    pub usage: Arc<dyn UsageRepo>,
    /// Domain clock.
    pub clock: &'a Arc<dyn Clock>,
    /// Envelope id source.
    pub ids: &'a Arc<dyn IdGenerator>,
    /// Secret redactor shared by every component.
    pub redactor: &'a Arc<Redactor>,
    /// Metrics registry.
    pub metrics: &'a MetricsRegistry,
    /// Providers.
    pub providers: &'a ProviderStack,
    /// The tool host.
    pub tools: Arc<dyn ToolHost>,
    /// Executors and admission.
    pub execution: &'a Execution,
    /// The supervisor the worker reports to.
    pub supervisor: &'a Arc<RuntimeSupervisor>,
    /// Supervisor settings (lease TTL and heartbeat must agree).
    pub supervisor_config: &'a SupervisorConfig,
    /// Concurrent turns of the in-process worker.
    pub capacity: u32,
    /// Optional wrapper around the turn runner (embedding hook).
    pub runner_decorator: Option<super::RunnerDecorator>,
    /// Agent Skills (catalog and activated skills in the turn context).
    pub skills: Arc<dyn SkillProvider>,
}

impl std::fmt::Debug for WorkerParts<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerParts")
            .field("capacity", &self.capacity)
            .finish_non_exhaustive()
    }
}

/// The default agent profile: the built-in one, bound to the configured
/// default provider and model.
/// The default agent plus the built-in delegation agent types (`general-purpose`,
/// `explore`, `plan`).
fn agent_registry(
    config: &CraftConfig,
    providers: &ProviderStack,
) -> Result<AgentRegistry, DaemonError> {
    let mut registry = AgentRegistry::new(default_profile(config, providers)?);
    for profile in AgentRegistry::builtin_agent_types()
        .map_err(|e| DaemonError::compose("the built-in agent types", e))?
    {
        registry.insert(profile);
    }
    Ok(registry)
}

fn default_profile(
    config: &CraftConfig,
    providers: &ProviderStack,
) -> Result<AgentProfile, DaemonError> {
    let mut profile = AgentRegistry::builtin_default_profile()
        .map_err(|e| DaemonError::compose("the default agent profile", e))?;
    if providers.is_configured() {
        profile = profile.with_model(providers.default_model.clone());
    }
    if let Some(name) = config.agent.default_provider.as_deref()
        && let Ok(id) = craft_domain::names::ProviderId::new(name)
        && providers.registry.get(&id).is_some()
    {
        profile = profile.with_provider(id);
    }
    Ok(profile)
}

/// Build the worker's only way to the control plane: the fenced
/// [`StoreGateway`], decorated with turn usage accounting.
///
/// This is the single place the gateway is constructed. `services` is passed
/// so that the live-delivery sink (the application's subscription hub) can be
/// attached here without touching any caller.
#[must_use]
pub fn build_gateway(
    ports: &Ports,
    services: &Services,
    factory: &EventFactory,
    lease_ttl: chrono::Duration,
    usage: Arc<dyn UsageRepo>,
) -> Arc<dyn WorkerGateway> {
    // Ephemeral stream frames (`item.delta`, ...) go to live subscribers
    // through the subscription hub; they are never written to the event store
    // (ADR 0015).
    let sink: Arc<dyn EphemeralSink> = services.events.hub().clone();
    let clock = services.ctx.clock.clone();
    let store_gateway = StoreGateway::new(
        ports.clone(),
        factory.clone(),
        GatewayConfig {
            lease_ttl,
            ..GatewayConfig::default()
        },
    )
    .with_ephemeral_sink(sink);
    // Turn and provider spans are recorded into the local trace store.
    let traced =
        SpanRecordingGateway::new(Arc::new(store_gateway), Arc::clone(&ports.spans), clock);
    Arc::new(UsageAccountingGateway::new(Arc::new(traced), usage))
}

/// Build the agent runner, the fenced gateway and the in-process worker host,
/// and make the worker schedulable (step 4 of the construction order).
///
/// The context engine's tunables. One function so that the engine and the
/// facts reported by `session.context` (compaction threshold) agree.
#[must_use]
pub fn context_config() -> ContextConfig {
    ContextConfig::default()
}

/// # Errors
///
/// When the runner cannot be built or the worker cannot register.
pub async fn worker(parts: WorkerParts<'_>) -> Result<Arc<WorkerHost>, DaemonError> {
    let source: Arc<dyn ConversationSource> = Arc::new(RepoConversationSource::new(
        parts.ports.clone(),
        Arc::clone(&parts.execution.executors),
    ));
    let context = ContextEngine::default()
        .with_config(context_config())
        .with_contributor(Arc::new(ProjectInstructions::new(Arc::clone(&source))))
        .with_skill_provider(Arc::clone(&parts.skills));

    let mut runner_config = RunnerConfig::new(parts.providers.default_model.clone());
    // The loop owns retries (durable attempt records); the router does not
    // retry (see `compose::providers`).
    runner_config.retry = RetryPolicy::from_config(&parts.config.retry);
    runner_config.runtime_version = env!("CARGO_PKG_VERSION").to_owned();

    // Tool invocations are recorded as spans of the turn.
    let tools: Arc<dyn ToolHost> = Arc::new(SpanRecordingToolHost::new(
        parts.tools,
        Arc::clone(&parts.ports.spans),
        Arc::clone(parts.clock),
    ));
    let agents = agent_registry(parts.config, parts.providers)?;
    let runner = AgentRunner::builder()
        .provider(Arc::clone(&parts.providers.provider))
        .tools(Arc::clone(&tools))
        .conversation_source(Arc::clone(&source))
        .context(context.clone())
        .agents(agents.clone())
        .clock(Arc::clone(parts.clock))
        .id_generator(Arc::clone(parts.ids))
        .config(runner_config.clone())
        .redactor(Arc::clone(parts.redactor))
        .usage_sink(Arc::new(StoreUsageSink::new(Arc::clone(&parts.usage))))
        .metrics(parts.metrics.clone())
        .build()
        .map_err(|e| DaemonError::compose("the agent runner", e))?;
    // Replay executions run the same loop with recorded providers/tools
    // (craft-replay); every other turn goes to the normal runner unchanged.
    let records: Arc<dyn ReplayRecords> = Arc::new(parts.services.replay.clone());
    let replaying = craft_replay::ReplayTurnRunner::new(
        Arc::new(runner),
        craft_replay::ReplayRunnerParts {
            provider: Arc::clone(&parts.providers.provider),
            tools,
            source,
            context,
            agents,
            clock: Arc::clone(parts.clock),
            ids: Arc::clone(parts.ids),
            config: runner_config,
            redactor: Arc::clone(parts.redactor),
            records,
            metrics: Some(parts.metrics.clone()),
        },
    );
    let mut runner: Arc<dyn TurnRunner> = Arc::new(AdmittingRunner::new(
        Arc::new(replaying),
        parts.execution.admission.clone(),
    ));
    if let Some(decorate) = &parts.runner_decorator {
        runner = decorate(runner);
    }

    let factory = EventFactory::new(Arc::clone(parts.clock), Arc::clone(parts.ids));
    let gateway = build_gateway(
        parts.ports,
        parts.services,
        &factory,
        parts.supervisor_config.lease_ttl,
        parts.usage,
    );

    let host = WorkerHost::start(
        HostDeps {
            runner,
            gateway,
            directory: Arc::new(StoreWorkerDirectory::new(
                Arc::clone(&parts.ports.workers),
                Arc::clone(parts.clock),
            )),
            events_tx: parts.supervisor.host_events(),
            clock: Arc::clone(parts.clock),
            factory,
        },
        HostConfig {
            name: "in-process".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            capacity: parts.capacity.max(1),
            executor_ids: vec![parts.execution.executor_id],
            heartbeat_interval: parts.supervisor_config.heartbeat_interval,
            heartbeat_timeout: parts.supervisor_config.heartbeat_interval,
            lease_ttl: parts.supervisor_config.lease_ttl,
            intake_capacity: usize::try_from(parts.capacity.max(1))
                .unwrap_or(usize::MAX)
                .saturating_mul(4),
            ..HostConfig::default()
        },
    )
    .await
    .map_err(|e| DaemonError::compose("the in-process worker", e))?;
    let host = Arc::new(host);
    parts
        .supervisor
        .register_worker(Arc::clone(&host) as _)
        .await;
    Ok(host)
}
