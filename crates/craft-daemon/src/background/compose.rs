//! The composition hook of background work: everything the daemon's
//! composition root needs, behind two functions so that the root carries a
//! single additive call (plus the process manager's configuration).

use std::sync::Arc;

use craft_application::ports::BackgroundStore;
use craft_application::services::ServiceContext;
use craft_config::{CraftConfig, CraftPaths};
use craft_execution::ManagerConfig;
use craft_observability::Redactor;

use super::BackgroundWork;
use crate::compose::execution::Execution;
use crate::compose::storage::Storage;

/// Directory of the durable per-process output logs.
#[must_use]
pub fn process_log_dir(paths: &CraftPaths) -> std::path::PathBuf {
    paths.data_dir().join("process-logs")
}

/// Live processes the manager accepts beyond the background-task limit
/// (foreground shell calls also run as managed processes).
const FOREGROUND_HEADROOM: usize = 32;

/// The process manager's configuration: durable bounded logs under the data
/// directory and a live-process limit that leaves room for foreground calls.
#[must_use]
pub fn manager_config(
    config: &CraftConfig,
    paths: &CraftPaths,
    redactor: &Arc<Redactor>,
) -> ManagerConfig {
    let bg = &config.execution.background;
    let mut m = ManagerConfig::with_redactor(Arc::clone(redactor));
    m.spill_dir = Some(process_log_dir(paths));
    m.spill_max_bytes = bg.max_log_bytes;
    m.max_live_processes = (bg.max_tasks_global as usize).saturating_add(FOREGROUND_HEADROOM);
    m
}

/// Build the background-work service over the daemon's store and process
/// manager. Nothing runs until `BackgroundWork::start`.
#[must_use]
pub fn compose(
    config: &CraftConfig,
    ctx: &Arc<ServiceContext>,
    storage: &Storage,
    execution: &Execution,
    redactor: &Arc<Redactor>,
) -> BackgroundWork {
    let store: Arc<dyn BackgroundStore> = Arc::new(storage.store.clone());
    BackgroundWork::new(
        Arc::clone(ctx),
        store,
        Arc::clone(&execution.process_manager),
        Arc::clone(redactor),
        config.execution.background.clone(),
    )
}
