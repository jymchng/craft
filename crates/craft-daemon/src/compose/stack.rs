//! The execution stack, shared by the daemon's in-process worker and the
//! `craft-worker` process: permission broker, tool registry and runtime, and
//! the agent runner (provider router, context engine, admission).
//!
//! The stack is built from a [`StackPorts`] bundle. The daemon passes ports
//! over its own storage; a worker process passes the remote ports of the
//! worker channel (`craft_runtime::worker::remote`), so the same code runs on
//! both sides and the worker never holds a storage handle (ADR 0018).

use std::sync::Arc;

use craft_application::ports::{
    ArtifactStore, EventPublisher, IdGenerator, ProviderUsageSink, ToolExecutionRepo, ToolHost,
    UnitOfWork, WorkspaceRepo,
};
use craft_config::CraftConfig;
use craft_domain::clock::Clock;
use craft_domain::ids::ExecutorId;
use craft_execution::{ExecutorRegistry, ProcessManager};
use craft_observability::{MetricsRegistry, Redactor, RetryPolicy};
use craft_permissions::{ApprovalSink, BrokerConfig, PermissionBroker, PolicyStore};
use craft_runtime::agent::{AgentProfile, AgentRegistry, AgentRunner, RunnerConfig};
use craft_runtime::context::{ContextEngine, ConversationSource, ProjectInstructions};
use craft_runtime::seam::TurnRunner;
use craft_tools::{BuiltinConfig, ToolRegistry, ToolRuntime, ToolRuntimeDeps, register_builtins};

use super::RunnerDecorator;
use super::providers::ProviderStack;
use crate::adapters::{
    AdmittingRunner, LogAuditSink, WorkspaceAdmission, WorkspaceExecutor, default_effect,
};
use crate::error::DaemonError;

/// The ports the execution stack writes and reads through.
#[derive(Clone)]
pub struct StackPorts {
    /// Durable conversation reads (and project files).
    pub conversation: Arc<dyn ConversationSource>,
    /// Tool execution records (the tool runtime reads them back).
    pub tool_executions: Arc<dyn ToolExecutionRepo>,
    /// Atomic tool record + event commits.
    pub uow: Arc<dyn UnitOfWork>,
    /// Blob storage for tool outcomes and arguments.
    pub artifacts: Arc<dyn ArtifactStore>,
    /// The permission broker's durable approval sink.
    pub approvals: Arc<dyn ApprovalSink>,
    /// Policy rules (configured plus granted).
    pub policies: Arc<dyn PolicyStore>,
    /// Provider usage accounting.
    pub usage: Arc<dyn ProviderUsageSink>,
    /// Workspace records (admission before a turn runs).
    pub workspaces: Arc<dyn WorkspaceRepo>,
    /// Live tool output (`None`: not streamed).
    pub events: Option<Arc<dyn EventPublisher>>,
}

impl std::fmt::Debug for StackPorts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StackPorts").finish_non_exhaustive()
    }
}

/// The local resources the stack executes with.
#[derive(Clone)]
pub struct StackExecution {
    /// The local executor.
    pub executor: Arc<WorkspaceExecutor>,
    /// Its id.
    pub executor_id: ExecutorId,
    /// Registry the tool runtime resolves executors from.
    pub executors: Arc<ExecutorRegistry>,
    /// Managed background processes (`None`: not offered, e.g. in a worker
    /// process, whose processes the daemon could not control).
    pub process_manager: Option<Arc<ProcessManager>>,
}

impl std::fmt::Debug for StackExecution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StackExecution")
            .field("executor_id", &self.executor_id)
            .finish_non_exhaustive()
    }
}

/// Shared infrastructure.
#[derive(Clone)]
pub struct StackShared {
    /// Domain clock.
    pub clock: Arc<dyn Clock>,
    /// Id source.
    pub ids: Arc<dyn IdGenerator>,
    /// Secret redactor.
    pub redactor: Arc<Redactor>,
    /// Metrics registry.
    pub metrics: MetricsRegistry,
}

impl std::fmt::Debug for StackShared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StackShared").finish_non_exhaustive()
    }
}

/// The tool side of the stack.
#[derive(Debug, Clone)]
pub struct StackTools {
    /// What the agent loop calls.
    pub host: Arc<dyn ToolHost>,
    /// The registry (extensions register more tools here).
    pub registry: Arc<ToolRegistry>,
    /// The permission broker.
    pub broker: Arc<PermissionBroker>,
}

/// Build broker, registry and tool runtime over `ports`.
///
/// # Errors
///
/// [`DaemonError::Compose`] when a built-in tool or the runtime is refused.
pub fn tools(
    config: &CraftConfig,
    ports: &StackPorts,
    execution: &StackExecution,
    shared: &StackShared,
) -> Result<StackTools, DaemonError> {
    let broker = Arc::new(PermissionBroker::new(
        Arc::clone(&ports.approvals),
        Arc::clone(&ports.policies),
        Arc::new(LogAuditSink),
        Arc::clone(&shared.clock),
        Arc::clone(&shared.redactor),
        BrokerConfig {
            default_policy: default_effect(&config.permissions),
            ..BrokerConfig::default()
        },
    ));

    let registry = Arc::new(ToolRegistry::new());
    register_builtins(&registry, &BuiltinConfig::default())
        .map_err(|e| DaemonError::compose("the built-in tools", e))?;

    let mut builder = ToolRuntime::builder(ToolRuntimeDeps {
        registry: Arc::clone(&registry),
        broker: Arc::clone(&broker),
        executors: Arc::clone(&execution.executors),
        tool_executions: Arc::clone(&ports.tool_executions),
        uow: Arc::clone(&ports.uow),
        artifacts: Arc::clone(&ports.artifacts),
    })
    .clock(Arc::clone(&shared.clock))
    .redactor(Arc::clone(&shared.redactor))
    .metrics(Arc::new(shared.metrics.clone()));
    if let Some(events) = &ports.events {
        builder = builder.event_publisher(Arc::clone(events));
    }
    let runtime = builder
        .build()
        .map_err(|e| DaemonError::compose("the tool runtime", e))?;
    if let Some(pm) = &execution.process_manager {
        runtime.register_process_manager(execution.executor_id, Arc::clone(pm));
    }

    Ok(StackTools {
        host: Arc::new(runtime),
        registry,
        broker,
    })
}

/// The default agent profile: the built-in one, bound to the configured
/// default provider and model.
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

/// Build the agent runner (wrapped in workspace admission and the optional
/// decorator).
///
/// # Errors
///
/// When the runner cannot be built.
pub fn runner(
    config: &CraftConfig,
    providers: &ProviderStack,
    tools: Arc<dyn ToolHost>,
    ports: &StackPorts,
    execution: &StackExecution,
    shared: &StackShared,
    decorator: Option<&RunnerDecorator>,
) -> Result<Arc<dyn TurnRunner>, DaemonError> {
    let context = ContextEngine::default().with_contributor(Arc::new(ProjectInstructions::new(
        Arc::clone(&ports.conversation),
    )));

    let mut runner_config = RunnerConfig::new(providers.default_model.clone());
    // The loop owns retries (durable attempt records); the router does not
    // retry (see `compose::providers`).
    runner_config.retry = RetryPolicy::from_config(&config.retry);
    runner_config.runtime_version = env!("CARGO_PKG_VERSION").to_owned();

    let runner = AgentRunner::builder()
        .provider(Arc::clone(&providers.provider))
        .tools(tools)
        .conversation_source(Arc::clone(&ports.conversation))
        .context(context)
        .agents(AgentRegistry::new(default_profile(config, providers)?))
        .clock(Arc::clone(&shared.clock))
        .id_generator(Arc::clone(&shared.ids))
        .config(runner_config)
        .redactor(Arc::clone(&shared.redactor))
        .usage_sink(Arc::clone(&ports.usage))
        .metrics(shared.metrics.clone())
        .build()
        .map_err(|e| DaemonError::compose("the agent runner", e))?;
    let admission = WorkspaceAdmission::new(
        Arc::clone(&ports.workspaces),
        Arc::clone(&execution.executor),
    );
    let mut runner: Arc<dyn TurnRunner> =
        Arc::new(AdmittingRunner::new(Arc::new(runner), admission));
    if let Some(decorate) = decorator {
        runner = decorate(runner);
    }
    Ok(runner)
}
