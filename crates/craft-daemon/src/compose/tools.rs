//! Permissions and tools: the broker over the durable approval sink, the tool
//! registry with the built-in tools, and the `ToolRuntime` (the `ToolHost`).

use std::sync::Arc;

use chrono::{DateTime, Utc};
use craft_application::ports::{ConfigStore, ToolHost, UsageRepo};
use craft_application::services::ServiceContext;
use craft_config::CraftConfig;
use craft_domain::ids::UserId;
use craft_observability::{MetricsRegistry, Redactor};
use craft_permissions::{BrokerConfig, GrantLimits, PermissionBroker};
use craft_runtime::agent::AgentRegistry;
use craft_tools::delegation::AgentType;
use craft_tools::{
    BuiltinConfig, ToolRegistry, ToolRuntime, ToolRuntimeDeps, register_builtins,
    register_delegation_tools,
};

use super::execution::Execution;
use super::storage::Storage;
use crate::adapters::{
    DurableApprovalSink, LogAuditSink, OrchestrationBackend, PolicyAdmin, StoreEventPublisher,
    StoredPolicyStore, configured_rules, default_effect,
};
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

/// The grant limits shared by the broker and [`PolicyAdmin`].
fn grant_limits() -> GrantLimits {
    GrantLimits::default()
}

/// The policy store: `[[permissions.rules]]` plus persisted grants, and the
/// sessions' durable permission modes.
///
/// # Errors
///
/// [`DaemonError::Config`] for an invalid `[[permissions.rules]]` entry.
pub fn policy_store(
    config: &CraftConfig,
    storage: &Storage,
    now: DateTime<Utc>,
) -> Result<StoredPolicyStore, DaemonError> {
    let documents: Arc<dyn ConfigStore> = Arc::new(storage.store.clone());
    let rules =
        configured_rules(&config.permissions, UserId::new(), now).map_err(DaemonError::Config)?;
    Ok(StoredPolicyStore::new(rules, documents).with_sessions(Arc::clone(&storage.ports.sessions)))
}

/// The application's door to `policies` (grants, listing, bypass switch).
#[must_use]
pub fn policy_admin(
    config: &CraftConfig,
    storage: &Storage,
    policies: StoredPolicyStore,
) -> PolicyAdmin {
    PolicyAdmin::new(
        policies,
        Arc::new(storage.store.clone()),
        grant_limits(),
        config.permissions.allow_bypass_mode,
    )
}

/// Build broker, registry and tool runtime over `policies`.
///
/// # Errors
///
/// [`DaemonError::Compose`] when a built-in tool or the runtime is refused.
pub fn build(
    config: &CraftConfig,
    ctx: &Arc<ServiceContext>,
    storage: &Storage,
    execution: &Execution,
    redactor: &Arc<Redactor>,
    metrics: &MetricsRegistry,
    policies: StoredPolicyStore,
) -> Result<Tools, DaemonError> {
    let documents: Arc<dyn ConfigStore> = Arc::new(storage.store.clone());
    let broker = Arc::new(PermissionBroker::new(
        Arc::new(DurableApprovalSink::new(
            Arc::clone(ctx),
            Arc::clone(&documents),
        )),
        Arc::new(policies),
        Arc::new(LogAuditSink),
        Arc::clone(&ctx.clock),
        Arc::clone(redactor),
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
    let usage: Arc<dyn UsageRepo> = Arc::new(storage.store.clone());
    register_delegation_tools(
        &registry,
        Arc::new(OrchestrationBackend::new(
            Arc::clone(ctx),
            usage,
            delegation_agent_types()?,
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

/// The agent types the `delegate` tool offers: the default agent and the
/// built-in types of the runner's registry (custom `.claude/agents` / `.agents`
/// definitions are not loaded yet).
fn delegation_agent_types() -> Result<Vec<AgentType>, DaemonError> {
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
