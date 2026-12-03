//! The execution stack, shared by the daemon's in-process worker and the
//! `craft-worker` process: permission broker, tool registry and runtime
//! (built-in and delegation tools), and the agent runner (provider router,
//! context engine with project instructions and Agent Skills, the agent
//! registry with the delegation agent types, span recording, the
//! replay-aware runner, workspace admission).
//!
//! The stack is built from a [`StackPorts`] bundle. The daemon passes ports
//! over its own storage and services; a worker process passes the remote
//! ports of the worker channel (`craft_runtime::worker::remote`), so the same
//! code runs on both sides and the worker never holds a storage handle
//! (ADR 0018). Every port the stack uses has a remote implementation; what a
//! worker process cannot use is listed in `docs/deployment/workers.md`.

use std::sync::Arc;

use craft_application::ports::{
    ArtifactStore, EventPublisher, FileMutationHook, IdGenerator, ProviderUsageSink, ReplayRecords,
    SessionMemory, SpanStore, ToolExecutionRepo, ToolHost, UnitOfWork, WorkspaceRepo,
};
use craft_application::services::MemoryVerifier;
use craft_config::CraftConfig;
use craft_domain::clock::Clock;
use craft_domain::ids::ExecutorId;
use craft_execution::{ExecutorRegistry, ProcessManager};
use craft_observability::{MetricsRegistry, Redactor, RetryPolicy};
use craft_permissions::{ApprovalSink, BrokerConfig, GrantLimits, PermissionBroker, PolicyStore};
use craft_runtime::agent::{AgentProfile, AgentRegistry, AgentRunner, RunnerConfig};
use craft_runtime::context::{
    ContextConfig, ContextEngine, ConversationSource, MemoryIndexContributor, ProjectInstructions,
    RecallConfig, RecallContributor, SkillProvider,
};
use craft_runtime::seam::TurnRunner;
use craft_runtime::spans::SpanRecordingToolHost;
use craft_tools::builtin::RegistryClaimProbe;
use craft_tools::delegation::{AgentType, DelegationBackend};
use craft_tools::{
    BuiltinConfig, ToolRegistry, ToolRuntime, ToolRuntimeDeps, register_builtins,
    register_delegation_tools, register_memory_tool,
};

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
    /// Policy rules (configured plus granted) and the sessions' permission
    /// modes. The daemon passes the one `StoredPolicyStore` the application
    /// also uses (grants, policy listing).
    pub policies: Arc<dyn PolicyStore>,
    /// Provider usage accounting.
    pub usage: Arc<dyn ProviderUsageSink>,
    /// Workspace records (admission before a turn runs).
    pub workspaces: Arc<dyn WorkspaceRepo>,
    /// Live tool output (`None`: not streamed).
    pub events: Option<Arc<dyn EventPublisher>>,
    /// The local trace store (tool invocation spans).
    pub spans: Arc<dyn SpanStore>,
    /// Replay plans and records (the replay-aware runner).
    pub replay: Arc<dyn ReplayRecords>,
    /// The control-plane operations behind the delegation tools.
    pub delegation: Arc<dyn DelegationBackend>,
    /// Checkpoints: pre-images recorded around file-mutating tool calls
    /// (`None`: `[checkpoints] enabled = false`).
    pub file_hook: Option<Arc<dyn FileMutationHook>>,
    /// Agentic memory of the sessions: the `memory` tool and the memory
    /// context contributors (`None`: memory is off or not composed; no
    /// session gets the tool or the index).
    pub memory: Option<Arc<dyn SessionMemory>>,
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

/// The grant limits shared by the broker and the application's policy
/// administration (`PolicyAdmin`).
#[must_use]
pub fn grant_limits() -> GrantLimits {
    GrantLimits::default()
}

/// The context engine's tunables. One function so that the engine and the
/// facts reported by `session.context` (compaction threshold) agree.
#[must_use]
pub fn context_config() -> ContextConfig {
    ContextConfig::default()
}

/// The agent types the `delegate` tool offers: the default agent and the
/// built-in types of the runner's registry (custom `.claude/agents` /
/// `.agents` definitions are not loaded yet).
///
/// # Errors
///
/// When the built-in agent types cannot be loaded.
pub fn delegation_agent_types() -> Result<Vec<AgentType>, DaemonError> {
    let builtin = AgentRegistry::builtin_agent_types()
        .map_err(|e| DaemonError::compose("the built-in agent types", e))?;
    let mut types = vec![AgentType {
        name: "default".to_owned(),
        description: "The session's own agent configuration (all tools the session allows)."
            .to_owned(),
    }];
    types.extend(builtin.into_iter().map(|p| AgentType {
        name: p.id.to_string(),
        description: p.description,
    }));
    Ok(types)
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
            grant_limits: grant_limits(),
            allow_bypass_mode: config.permissions.allow_bypass_mode,
            ..BrokerConfig::default()
        },
    ));

    let registry = Arc::new(ToolRegistry::new());
    register_builtins(&registry, &BuiltinConfig::default())
        .map_err(|e| DaemonError::compose("the built-in tools", e))?;
    register_delegation_tools(&registry, Arc::clone(&ports.delegation))
        .map_err(|e| DaemonError::compose("the delegation tools", e))?;
    // Every session gets the same memory tool (no per-agent narrowing).
    if let Some(memory) = &ports.memory {
        register_memory_tool(&registry, Arc::clone(memory), Arc::clone(&shared.clock))
            .map_err(|e| DaemonError::compose("the memory tool", e))?;
    }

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
    if let Some(hook) = &ports.file_hook {
        builder = builder.file_mutation_hook(Arc::clone(hook));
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

/// The default agent plus the built-in delegation agent types
/// (`general-purpose`, `explore`, `plan`).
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

/// Build the agent runner: tool invocations recorded as spans, replay
/// executions run by the replay-aware runner, everything wrapped in workspace
/// admission and the optional decorator. `skills` reads Agent Skills from
/// this host's file system (catalog and activated skills in the turn
/// context, the tools a skill declares).
///
/// # Errors
///
/// When the runner cannot be built.
#[allow(clippy::too_many_arguments)]
pub fn runner(
    config: &CraftConfig,
    providers: &ProviderStack,
    tools: Arc<dyn ToolHost>,
    ports: &StackPorts,
    execution: &StackExecution,
    shared: &StackShared,
    skills: Arc<dyn SkillProvider>,
    decorator: Option<&RunnerDecorator>,
) -> Result<Arc<dyn TurnRunner>, DaemonError> {
    let mut context = ContextEngine::default()
        .with_config(context_config())
        .with_contributor(Arc::new(ProjectInstructions::new(Arc::clone(
            &ports.conversation,
        ))))
        .with_skill_provider(skills);
    // Memory: the index in every request of every session; recall when
    // configured. Claim checks run here, through this host's executors.
    if let Some(memory) = &ports.memory {
        context =
            context.with_contributor(Arc::new(MemoryIndexContributor::new(Arc::clone(memory))));
        if config.memory.auto_recall {
            let verifier = MemoryVerifier::new(
                Arc::new(RegistryClaimProbe::new(Arc::clone(&execution.executors))),
                Arc::clone(&shared.clock),
            );
            context = context.with_contributor(Arc::new(RecallContributor::new(
                Arc::clone(memory),
                verifier,
                RecallConfig {
                    max_entries: config.memory.recall_entries(),
                    max_bytes: config.memory.recall_bytes(),
                },
            )));
        }
    }

    let mut runner_config = RunnerConfig::new(providers.default_model.clone());
    // The loop owns retries (durable attempt records); the router does not
    // retry (see `compose::providers`).
    runner_config.retry = RetryPolicy::from_config(&config.retry);
    runner_config.runtime_version = env!("CARGO_PKG_VERSION").to_owned();

    // Tool invocations are recorded as spans of the turn.
    let tools: Arc<dyn ToolHost> = Arc::new(SpanRecordingToolHost::new(
        tools,
        Arc::clone(&ports.spans),
        Arc::clone(&shared.clock),
    ));
    let agents = agent_registry(config, providers)?;
    let runner = AgentRunner::builder()
        .provider(Arc::clone(&providers.provider))
        .tools(Arc::clone(&tools))
        .conversation_source(Arc::clone(&ports.conversation))
        .context(context.clone())
        .agents(agents.clone())
        .clock(Arc::clone(&shared.clock))
        .id_generator(Arc::clone(&shared.ids))
        .config(runner_config.clone())
        .redactor(Arc::clone(&shared.redactor))
        .usage_sink(Arc::clone(&ports.usage))
        .metrics(shared.metrics.clone())
        .build()
        .map_err(|e| DaemonError::compose("the agent runner", e))?;
    // Replay executions run the same loop with recorded providers/tools
    // (craft-replay); every other turn goes to the normal runner unchanged.
    let replaying = craft_replay::ReplayTurnRunner::new(
        Arc::new(runner),
        craft_replay::ReplayRunnerParts {
            provider: Arc::clone(&providers.provider),
            tools,
            source: Arc::clone(&ports.conversation),
            context,
            agents,
            clock: Arc::clone(&shared.clock),
            ids: Arc::clone(&shared.ids),
            config: runner_config,
            redactor: Arc::clone(&shared.redactor),
            records: Arc::clone(&ports.replay),
            metrics: Some(shared.metrics.clone()),
        },
    );
    let admission = WorkspaceAdmission::new(
        Arc::clone(&ports.workspaces),
        Arc::clone(&execution.executor),
    );
    let mut runner: Arc<dyn TurnRunner> =
        Arc::new(AdmittingRunner::new(Arc::new(replaying), admission));
    if let Some(decorate) = decorator {
        runner = decorate(runner);
    }
    Ok(runner)
}
