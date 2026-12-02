//! Agentic memory of the sessions (WP12 T4): the control-plane
//! [`SessionMemory`] that the `memory` tool and the memory context
//! contributors of every session use, in-process or over the worker channel.
//!
//! It is composed from the daemon's [`AgenticMemoryService`] (access, limits,
//! revisions, `memory.*` events and scope resolution, WP12 T3), the SQLite
//! store (the memory repository and the FTS5 search index of migration 0021)
//! and the tool-call records (provenance and taint). With
//! `[memory] enabled = false` no session gets the tool or the index and no
//! memory is read or written by a session; the `memory.*` protocol methods
//! stay available to clients.

use std::sync::Arc;

use craft_application::ports::{MemoryRepository, SessionMemory};
use craft_application::services::{
    AgenticMemoryService, SessionMemoryConfig, SessionMemoryPorts, SessionMemoryService,
};
use craft_config::CraftConfig;
use craft_domain::clock::Clock;

use super::storage::Storage;

/// The sessions' memory, or `None` when `[memory] enabled = false`.
#[must_use]
pub fn build(
    config: &CraftConfig,
    storage: &Storage,
    clock: &Arc<dyn Clock>,
    service: &Arc<AgenticMemoryService>,
) -> Option<Arc<dyn SessionMemory>> {
    if !config.memory.enabled {
        tracing::info!("agentic memory is off for sessions ([memory] enabled = false)");
        return None;
    }
    let repository: Arc<dyn MemoryRepository> = Arc::new(storage.store.clone());
    Some(Arc::new(SessionMemoryService::new(
        SessionMemoryPorts {
            memory: Arc::clone(service) as _,
            callers: Arc::clone(service) as _,
            repository,
            search: Arc::new(storage.store.clone()),
            tool_executions: Arc::clone(&storage.ports.tool_executions),
            clock: Arc::clone(clock),
        },
        SessionMemoryConfig::default(),
    )))
}
