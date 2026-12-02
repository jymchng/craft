//! Permissions and tools: the broker over the durable approval sink, the tool
//! registry with the built-in tools, and the `ToolRuntime` (the `ToolHost`).

use std::sync::Arc;

use craft_application::ports::{ConfigStore, ToolHost, UsageRepo};
use craft_application::services::ServiceContext;
use craft_config::CraftConfig;
use craft_domain::ids::UserId;
use craft_observability::{MetricsRegistry, Redactor};
use craft_permissions::{BrokerConfig, PermissionBroker};
use craft_tools::delegation::AgentType;
use craft_tools::{
    BuiltinConfig, ToolRegistry, ToolRuntime, ToolRuntimeDeps, register_builtins,
    register_delegation_tools,
};

use super::execution::Execution;
use super::storage::Storage;
use crate::adapters::{
    DurableApprovalSink, LogAuditSink, OrchestrationBackend, StoreEventPublisher,
    StoredPolicyStore, configured_rules, default_effect,
};
use crate::agent_definitions::FsAgentCatalog;
use crate::error::DaemonError;

/// The tool side of the daemon.
#[derive(Debug, Clone)]
pub struct Tools {
    /// What the agent loop calls.
    pub host: Arc<dyn ToolHost>,
    /// The registry (extensions register more tools here).
    pub registry: Arc<ToolRegistry>,
    /// The permission broker.
    pub broker: Arc<PermissionBroker>,
}

/// Build broker, registry and tool runtime.
///
/// # Errors
///
/// [`DaemonError::Config`] for an invalid `[[permissions.rules]]` entry;
/// [`DaemonError::Compose`] when a built-in tool or the runtime is refused.
pub fn build(
    config: &CraftConfig,
    ctx: &Arc<ServiceContext>,
    storage: &Storage,
    execution: &Execution,
    redactor: &Arc<Redactor>,
    metrics: &MetricsRegistry,
) -> Result<Tools, DaemonError> {
    let documents: Arc<dyn ConfigStore> = Arc::new(storage.store.clone());
    let rules = configured_rules(&config.permissions, UserId::new(), ctx.now())
        .map_err(DaemonError::Config)?;
    let broker = Arc::new(PermissionBroker::new(
        Arc::new(DurableApprovalSink::new(
            Arc::clone(ctx),
            Arc::clone(&documents),
        )),
        Arc::new(StoredPolicyStore::new(rules, documents)),
        Arc::new(LogAuditSink),
        Arc::clone(&ctx.clock),
        Arc::clone(redactor),
        BrokerConfig {
            default_policy: default_effect(&config.permissions),
            ..BrokerConfig::default()
        },
    ));

    let registry = Arc::new(ToolRegistry::new());
    register_builtins(&registry, &BuiltinConfig::default())
        .map_err(|e| DaemonError::compose("the built-in tools", e))?;
    let usage: Arc<dyn UsageRepo> = Arc::new(storage.store.clone());
    register_delegation_tools(
        &registry,
        Arc::new(OrchestrationBackend::new(
            Arc::clone(ctx),
            usage,
            delegation_agent_types(config)?,
        )),
    )
    .map_err(|e| DaemonError::compose("the delegation tools", e))?;

    let runtime = ToolRuntime::builder(ToolRuntimeDeps {
        registry: Arc::clone(&registry),
        broker: Arc::clone(&broker),
        executors: Arc::clone(&execution.executors),
        tool_executions: Arc::clone(&ctx.ports.tool_executions),
        uow: Arc::clone(&ctx.ports.uow),
        artifacts: Arc::clone(&storage.artifacts) as _,
    })
    .clock(Arc::clone(&ctx.clock))
    .redactor(Arc::clone(redactor))
    .metrics(Arc::new(metrics.clone()))
    .event_publisher(Arc::new(StoreEventPublisher::new(Arc::clone(
        &ctx.ports.events,
    ))))
    .build()
    .map_err(|e| DaemonError::compose("the tool runtime", e))?;
    runtime.register_process_manager(
        execution.executor_id,
        Arc::clone(&execution.process_manager),
    );

    Ok(Tools {
        host: Arc::new(runtime),
        registry,
        broker,
    })
}

/// The agent types the `delegate` tool's description lists: the default
/// agent, the built-in types and the user's definitions as found at startup.
/// The backend validates `subagent_type` against the catalog of the calling
/// session's workspace at call time, so project definitions
/// (`.claude/agents`) and later edits are accepted too.
fn delegation_agent_types(config: &CraftConfig) -> Result<Vec<AgentType>, DaemonError> {
    let catalog = FsAgentCatalog::new(super::agents::catalog_config(config)?);
    let mut types = vec![AgentType {
        name: "default".to_owned(),
        description: "The session's own agent configuration (all tools the session allows)."
            .to_owned(),
    }];
    types.extend(
        catalog
            .list_blocking(None)
            .agents
            .into_iter()
            .map(|a| AgentType {
                name: a.definition.id.to_string(),
                description: a.definition.description,
            }),
    );
    Ok(types)
}
