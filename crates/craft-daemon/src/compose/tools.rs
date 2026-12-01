//! Permissions and tools: the broker over the durable approval sink, the tool
//! registry with the built-in tools, and the `ToolRuntime` (the `ToolHost`).
//!
//! The construction itself is shared with the worker process
//! ([`super::stack::tools`]); this module supplies the daemon's store-backed
//! ports.

use std::sync::Arc;

use craft_application::ports::{ConfigStore, ToolHost};
use craft_application::services::ServiceContext;
use craft_config::CraftConfig;
use craft_domain::ids::UserId;
use craft_observability::{MetricsRegistry, Redactor};
use craft_permissions::{ApprovalSink, PermissionBroker, PolicyStore};
use craft_tools::ToolRegistry;

use super::execution::Execution;
use super::stack::{self, StackExecution, StackPorts, StackShared};
use super::storage::Storage;
use crate::adapters::{
    DurableApprovalSink, RepoConversationSource, StoreEventPublisher, StoreUsageSink,
    StoredPolicyStore, configured_rules,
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
    /// The ports the tool runtime and the runner use (store-backed). The
    /// worker channel serves the same instances to worker processes.
    pub ports: StackPorts,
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
    let approvals: Arc<dyn ApprovalSink> = Arc::new(DurableApprovalSink::new(
        Arc::clone(ctx),
        Arc::clone(&documents),
    ));
    let policies: Arc<dyn PolicyStore> = Arc::new(StoredPolicyStore::new(rules, documents));
    let ports = StackPorts {
        conversation: Arc::new(RepoConversationSource::new(
            ctx.ports.clone(),
            Arc::clone(&execution.executors),
        )),
        tool_executions: Arc::clone(&ctx.ports.tool_executions),
        uow: Arc::clone(&ctx.ports.uow),
        artifacts: Arc::clone(&storage.artifacts) as _,
        approvals,
        policies,
        usage: Arc::new(StoreUsageSink::new(Arc::new(storage.store.clone()))),
        workspaces: Arc::clone(&ctx.ports.workspaces),
        events: Some(Arc::new(StoreEventPublisher::new(Arc::clone(
            &ctx.ports.events,
        )))),
    };
    let built = stack::tools(
        config,
        &ports,
        &StackExecution {
            executor: Arc::clone(&execution.executor),
            executor_id: execution.executor_id,
            executors: Arc::clone(&execution.executors),
            process_manager: Some(Arc::clone(&execution.process_manager)),
        },
        &StackShared {
            clock: Arc::clone(&ctx.clock),
            ids: Arc::clone(&ctx.ids),
            redactor: Arc::clone(redactor),
            metrics: metrics.clone(),
        },
    )?;
    Ok(Tools {
        host: built.host,
        registry: built.registry,
        broker: built.broker,
        ports,
    })
}
