//! Agentic memory (WP12): the control-plane [`SessionMemory`] that the
//! `memory` tool and the memory context contributors of every session use,
//! in-process or over the worker channel.
//!
//! It is composed from the SQLite store (the memory repository and the FTS5
//! search index of migration 0021), the session and tool-call records, and a
//! [`MemoryService`] (access per scope, limits, revisions). The service is
//! supplied by a [`MemoryServiceFactory`]: the embedding passes one through
//! `ComposeOptions::memory_service` (WP12 T3 provides the production service;
//! tests use `craft_application::memory::BasicMemoryService`). Without a
//! service, or with `[memory] enabled = false`, no session gets the tool or
//! the index and no memory is read or written.

use std::sync::Arc;

use craft_application::ports::{MemoryRepository, MemoryService, SessionMemory};
use craft_application::services::{SessionMemoryConfig, SessionMemoryPorts, SessionMemoryService};
use craft_config::CraftConfig;
use craft_domain::clock::Clock;

use super::storage::Storage;

/// Builds the memory service over the daemon's repository and clock.
pub type MemoryServiceFactory =
    Arc<dyn Fn(Arc<dyn MemoryRepository>, Arc<dyn Clock>) -> Arc<dyn MemoryService> + Send + Sync>;

/// The sessions' memory, or `None` when memory is off or no service is
/// composed.
#[must_use]
pub fn build(
    config: &CraftConfig,
    storage: &Storage,
    clock: &Arc<dyn Clock>,
    factory: Option<&MemoryServiceFactory>,
) -> Option<Arc<dyn SessionMemory>> {
    if !config.memory.enabled {
        tracing::info!("agentic memory is disabled ([memory] enabled = false)");
        return None;
    }
    let Some(factory) = factory else {
        tracing::info!("agentic memory is not available: no memory service is composed");
        return None;
    };
    let repository: Arc<dyn MemoryRepository> = Arc::new(storage.store.clone());
    let memory = factory(Arc::clone(&repository), Arc::clone(clock));
    Some(Arc::new(SessionMemoryService::new(
        SessionMemoryPorts {
            memory,
            repository,
            search: Arc::new(storage.store.clone()),
            sessions: Arc::clone(&storage.ports.sessions),
            tool_executions: Arc::clone(&storage.ports.tool_executions),
            clock: Arc::clone(clock),
        },
        SessionMemoryConfig::default(),
    )))
}
