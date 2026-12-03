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
    EphemeralSink, IdGenerator, InstructionActivationRepo, ToolHost, UsageRepo, WorkerGateway,
};
use craft_application::services::{Ports, Services};
use craft_config::CraftConfig;
use craft_domain::clock::Clock;
use craft_execution::ProcessManager;
use craft_observability::{MetricsRegistry, Redactor};
use craft_runtime::context::SkillProvider;
use craft_runtime::spans::SpanRecordingGateway;
use craft_runtime::supervisor::{
    RuntimeSupervisor, SupervisorConfig, SupervisorDeps, SupervisorMetrics,
};
use craft_runtime::worker::{
    EventFactory, GatewayConfig, HostConfig, HostDeps, StoreGateway, StoreWorkerDirectory,
    WorkerHost,
};

use super::execution::Execution;
use super::providers::ProviderStack;
use super::stack::{self, StackExecution, StackPorts, StackShared};
use crate::adapters::UsageAccountingGateway;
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
    /// The fenced gateway (see [`store_gateway`]).
    pub gateway: StoreGateway,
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
    /// The ports the runner reads and writes through (store-backed).
    pub stack_ports: &'a StackPorts,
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

/// The fenced [`StoreGateway`] over the application ports, with the
/// application's subscription hub as its live-delivery sink.
///
/// This is the single place the gateway is constructed. The same value (its
/// clones share one ephemeral router and one fence cache) backs both the
/// worker ([`build_gateway`]) and the tool layer's live output
/// (`StoreEventPublisher::with_live_path`), so tool output is fenced and
/// sequenced exactly like the agent loop's own stream updates.
#[must_use]
pub fn store_gateway(
    ports: &Ports,
    services: &Services,
    clock: &Arc<dyn Clock>,
    ids: &Arc<dyn IdGenerator>,
    lease_ttl: chrono::Duration,
    activations: Arc<dyn InstructionActivationRepo>,
) -> StoreGateway {
    // Ephemeral stream frames (`item.delta`, `tool.execution.output`, ...) go
    // to live subscribers through the subscription hub; they are never
    // written to the event store (ADR 0015).
    let sink: Arc<dyn EphemeralSink> = services.events.hub().clone();
    StoreGateway::new(
        ports.clone(),
        EventFactory::new(Arc::clone(clock), Arc::clone(ids)),
        GatewayConfig {
            lease_ttl,
            ..GatewayConfig::default()
        },
    )
    .with_ephemeral_sink(sink)
    .with_instruction_activations(activations)
}

/// The worker's only way to the control plane: `gateway` (see
/// [`store_gateway`]), with turn and provider spans recorded into the local
/// trace store and turn usage accounting. The worker channel serves the same
/// decorated gateway to worker processes.
#[must_use]
pub fn build_gateway(
    gateway: StoreGateway,
    ports: &Ports,
    clock: &Arc<dyn Clock>,
    usage: Arc<dyn UsageRepo>,
) -> Arc<dyn WorkerGateway> {
    let traced = SpanRecordingGateway::new(
        Arc::new(gateway),
        Arc::clone(&ports.spans),
        Arc::clone(clock),
    );
    Arc::new(UsageAccountingGateway::new(Arc::new(traced), usage))
}

pub use super::stack::context_config;

/// Build the agent runner ([`stack::runner`]), the fenced gateway and the
/// in-process worker host, and make the worker schedulable (step 4 of the
/// construction order).
///
/// # Errors
///
/// When the runner cannot be built or the worker cannot register.
pub async fn worker(parts: WorkerParts<'_>) -> Result<Arc<WorkerHost>, DaemonError> {
    let runner = stack::runner(
        parts.config,
        parts.providers,
        parts.tools,
        parts.stack_ports,
        &StackExecution {
            executor: Arc::clone(&parts.execution.executor),
            executor_id: parts.execution.executor_id,
            executors: Arc::clone(&parts.execution.executors),
            process_manager: Some(Arc::clone(&parts.execution.process_manager)),
            scratch: parts.execution.scratch.clone(),
        },
        &StackShared {
            clock: Arc::clone(parts.clock),
            ids: Arc::clone(parts.ids),
            redactor: Arc::clone(parts.redactor),
            metrics: parts.metrics.clone(),
        },
        parts.skills,
        parts.runner_decorator.as_ref(),
    )?;

    let factory = EventFactory::new(Arc::clone(parts.clock), Arc::clone(parts.ids));
    let gateway = build_gateway(parts.gateway, parts.ports, parts.clock, parts.usage);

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
