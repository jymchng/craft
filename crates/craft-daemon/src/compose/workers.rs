//! `execution.workers.mode = "process"`: the control-plane services served to
//! worker processes over the worker channel, and the pool that spawns and
//! supervises them (ADR 0018).
//!
//! The services are the **same instances** the in-process worker would use:
//! the fenced gateway from [`super::runtime::build_gateway`] and the
//! store-backed [`StackPorts`] of the tool composition (including the shared
//! policy store, the replay records and the delegation backend). A worker
//! process gets nothing else.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use craft_application::ports::{IdGenerator, UsageRepo};
use craft_application::services::Ports;
use craft_config::{CraftConfig, CraftPaths};
use craft_domain::clock::Clock;
use craft_runtime::supervisor::{RuntimeSupervisor, SupervisorConfig};
use craft_runtime::worker::remote::{ControlServices, EndpointConfig, WorkerSettings};
use craft_runtime::worker::{HostConfig, StoreGateway, StoreWorkerDirectory};

use super::execution::Execution;
use super::runtime::build_gateway;
use super::stack::StackPorts;
use crate::error::DaemonError;
use crate::workers::{PoolParams, WorkerPool};

/// Name of the worker executable.
pub const WORKER_BINARY_NAME: &str = "craft-worker";
/// Upper bound of one worker call to the control plane.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// What [`pool`] needs.
pub struct PoolParts<'a> {
    /// Loaded configuration.
    pub config: &'a CraftConfig,
    /// Resolved directories.
    pub paths: &'a CraftPaths,
    /// Application ports.
    pub ports: &'a Ports,
    /// The fenced gateway (see [`super::runtime::store_gateway`]).
    pub gateway: StoreGateway,
    /// Usage records.
    pub usage: Arc<dyn UsageRepo>,
    /// Domain clock.
    pub clock: &'a Arc<dyn Clock>,
    /// Envelope id source.
    pub ids: &'a Arc<dyn IdGenerator>,
    /// The store-backed ports served to workers.
    pub stack_ports: &'a StackPorts,
    /// The daemon's executor (workers register theirs under the same id).
    pub execution: &'a Execution,
    /// Where workers become schedulable.
    pub supervisor: &'a Arc<RuntimeSupervisor>,
    /// Heartbeat and lease settings.
    pub supervisor_config: &'a SupervisorConfig,
    /// The daemon's Agent Skills configuration, handed to every worker.
    pub skills: &'a craft_skills::SkillsConfig,
    /// The daemon's instruction settings, handed to every worker.
    pub instructions: &'a crate::adapters::InstructionSettings,
}

impl std::fmt::Debug for PoolParts<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PoolParts").finish_non_exhaustive()
    }
}

/// `craft-worker` next to the running executable.
fn default_worker_binary() -> Result<PathBuf, DaemonError> {
    let exe = std::env::current_exe()
        .map_err(|e| DaemonError::compose("the worker pool", format!("own executable: {e}")))?;
    let dir = exe.parent().ok_or_else(|| {
        DaemonError::compose("the worker pool", "own executable has no directory")
    })?;
    Ok(dir.join(WORKER_BINARY_NAME))
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Build the control services and start the worker processes.
///
/// # Errors
///
/// The configuration cannot be handed over, the worker binary is missing, or
/// the worker socket cannot be bound.
pub fn pool(parts: PoolParts<'_>) -> Result<WorkerPool, DaemonError> {
    let workers = parts.config.execution.workers.clone();
    let gateway = build_gateway(parts.gateway, parts.ports, parts.clock, parts.usage);
    let services = Arc::new(ControlServices {
        ports: parts.ports.clone(),
        clock: Arc::clone(parts.clock),
        gateway,
        directory: Arc::new(StoreWorkerDirectory::new(
            Arc::clone(&parts.ports.workers),
            Arc::clone(parts.clock),
        )),
        conversation: Arc::clone(&parts.stack_ports.conversation),
        artifacts: Arc::clone(&parts.stack_ports.artifacts),
        approvals: Arc::clone(&parts.stack_ports.approvals),
        policies: Arc::clone(&parts.stack_ports.policies),
        usage: Arc::clone(&parts.stack_ports.usage),
        replay: Some(Arc::clone(&parts.stack_ports.replay)),
        delegation: Some(Arc::clone(&parts.stack_ports.delegation)),
        messaging: Some(Arc::clone(&parts.stack_ports.messaging)),
        file_hook: parts.stack_ports.file_hook.clone(),
    });
    let binary = match &workers.binary {
        Some(b) => b.clone(),
        None => default_worker_binary()?,
    };
    let cancel_grace = HostConfig::default()
        .cancel_grace
        .min(parts.supervisor_config.worker_shutdown_timeout);
    let lease_ttl_ms =
        u64::try_from(parts.supervisor_config.lease_ttl.num_milliseconds()).unwrap_or(u64::MAX);
    let settings = WorkerSettings {
        config: serde_json::to_value(parts.config)
            .map_err(|e| DaemonError::compose("the worker configuration", e))?,
        executor_id: parts.execution.executor_id,
        managed_root: parts.paths.data_dir().join("workspaces"),
        scratch_root: parts
            .execution
            .scratch
            .as_ref()
            .map(|s| s.dirs().root().to_path_buf()),
        name: String::new(),
        capacity: workers.capacity.max(1),
        heartbeat_interval_ms: millis(parts.supervisor_config.heartbeat_interval),
        lease_ttl_ms,
        cancel_grace_ms: millis(cancel_grace),
        call_timeout_ms: millis(CALL_TIMEOUT),
        reconnect_window_ms: workers.reconnect_window_seconds.saturating_mul(1000),
        skills: serde_json::to_value(parts.skills)
            .map_err(|e| DaemonError::compose("the worker skills configuration", e))?,
        instructions: serde_json::to_value(parts.instructions)
            .map_err(|e| DaemonError::compose("the worker instruction settings", e))?,
    };
    WorkerPool::start(PoolParams {
        workers,
        config: parts.config.clone(),
        runtime_dir: parts.paths.runtime_dir().to_path_buf(),
        log_dir: parts.paths.log_dir(),
        binary,
        services,
        registry: Arc::clone(parts.supervisor) as _,
        settings,
        endpoint: EndpointConfig {
            stop_timeout: cancel_grace + Duration::from_secs(2),
            assign_timeout: Duration::from_secs(10),
            shutdown_margin: Duration::from_secs(3),
        },
    })
}
