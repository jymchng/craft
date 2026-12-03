//! Permissions and tools: the policy store shared with the application, the
//! broker over the durable approval sink, the tool registry with the built-in
//! and delegation tools, and the `ToolRuntime` (the `ToolHost`).
//!
//! The construction itself is shared with the worker process
//! ([`super::stack::tools`]); this module supplies the daemon's store-backed
//! ports, which the worker channel also serves to worker processes.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use craft_application::ports::{
    ConfigStore, FileMutationHook, ReplayRecords, ToolHost, UsageRepo, WorkerGateway,
};
use craft_application::services::{MessagingService, ServiceContext};
use craft_config::CraftConfig;
use craft_domain::ids::UserId;
use craft_observability::{MetricsRegistry, Redactor};
use craft_permissions::{ApprovalSink, PermissionBroker};
use craft_runtime::context::InstructionFiles;
use craft_tools::{ToolRegistry, ToolRuntime};

use super::execution::Execution;
use super::stack::{self, StackExecution, StackPorts, StackShared, grant_limits};
use super::storage::Storage;
use crate::adapters::{
    DurableApprovalSink, MessagingAdapter, OrchestrationBackend, PolicyAdmin,
    RepoConversationSource, StoreEventPublisher, StoreUsageSink, StoredPolicyStore,
    configured_rules,
};
use crate::error::DaemonError;

/// The tool side of the daemon.
#[derive(Debug, Clone)]
pub struct Tools {
    /// What the agent loop calls.
    pub host: Arc<dyn ToolHost>,
    /// The same runtime, for late registrations (background work).
    pub runtime: Arc<ToolRuntime>,
    /// The registry (extensions register more tools here).
    pub registry: Arc<ToolRegistry>,
    /// The permission broker.
    pub broker: Arc<PermissionBroker>,
    /// The ports the tool runtime and the runner use (store-backed). The
    /// worker channel serves the same instances to worker processes.
    pub ports: StackPorts,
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

/// Build broker, registry and tool runtime over `policies` (the store the
/// application's [`PolicyAdmin`] also uses) and the daemon's ports. `live` is
/// the fenced gateway the tools' live output (`tool.execution.output`) is
/// delivered through.
///
/// # Errors
///
/// [`DaemonError::Compose`] when a built-in tool or the runtime is refused.
#[allow(clippy::too_many_arguments)]
pub fn build(
    config: &CraftConfig,
    ctx: &Arc<ServiceContext>,
    storage: &Storage,
    execution: &Execution,
    redactor: &Arc<Redactor>,
    metrics: &MetricsRegistry,
    policies: StoredPolicyStore,
    replay: Arc<dyn ReplayRecords>,
    live: Arc<dyn WorkerGateway>,
    file_hook: Option<Arc<dyn FileMutationHook>>,
    instructions: Option<Arc<dyn InstructionFiles>>,
) -> Result<Tools, DaemonError> {
    let documents: Arc<dyn ConfigStore> = Arc::new(storage.store.clone());
    let approvals: Arc<dyn ApprovalSink> = Arc::new(DurableApprovalSink::new(
        Arc::clone(ctx),
        Arc::clone(&documents),
    ));
    let usage: Arc<dyn UsageRepo> = Arc::new(storage.store.clone());
    // One messaging service for both tool families, so they share the
    // per-sender guard windows.
    let messaging = MessagingService::new(Arc::clone(ctx));
    let ports = StackPorts {
        conversation: Arc::new(
            RepoConversationSource::new(ctx.ports.clone(), Arc::clone(&execution.executors))
                .with_instruction_activations(Arc::new(storage.store.clone())),
        ),
        tool_executions: Arc::clone(&ctx.ports.tool_executions),
        uow: Arc::clone(&ctx.ports.uow),
        artifacts: Arc::clone(&storage.artifacts) as _,
        approvals,
        policies: Arc::new(policies),
        usage: Arc::new(StoreUsageSink::new(Arc::clone(&usage))),
        workspaces: Arc::clone(&ctx.ports.workspaces),
        events: Some(Arc::new(
            StoreEventPublisher::new(Arc::clone(&ctx.ports.events)).with_live_path(live),
        )),
        spans: Arc::clone(&ctx.ports.spans),
        replay,
        delegation: Arc::new(
            OrchestrationBackend::new(
                Arc::clone(ctx),
                usage,
                stack::delegation_agent_types(config)?,
            )
            .with_messaging(messaging.clone()),
        ),
        messaging: Arc::new(MessagingAdapter::with_service(messaging)),
        file_hook,
        instructions,
    };
    let built = stack::tools(
        config,
        &ports,
        &StackExecution {
            executor: Arc::clone(&execution.executor),
            executor_id: execution.executor_id,
            executors: Arc::clone(&execution.executors),
            process_manager: Some(Arc::clone(&execution.process_manager)),
            scratch: execution.scratch.clone(),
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
        runtime: built.runtime,
        registry: built.registry,
        broker: built.broker,
        ports,
    })
}
