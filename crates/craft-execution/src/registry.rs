//! Executor registry.
//!
//! Tools resolve an executor through the registry and use only the
//! [`Executor`] abstraction. An executor registered later (container, ssh, or
//! one provided by an extension) therefore works with tools unchanged
//! (AC-016), as long as it declares the capabilities the tool needs.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};

use craft_domain::ids::ExecutorId;
use serde::{Deserialize, Serialize};

use crate::error::{Capability, ExecutionError, Result};
use crate::executor::{
    CommandExecutor, Executor, ExecutorCapabilities, ExecutorKind, FileSystem, ProcessBackend,
    Snapshotter, WorkspaceProvisioner,
};

/// Summary of a registered executor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutorSummary {
    /// Identity.
    pub id: ExecutorId,
    /// Backend family.
    pub kind: ExecutorKind,
    /// Declared capabilities.
    pub capabilities: ExecutorCapabilities,
    /// Whether it is the default executor.
    pub is_default: bool,
}

#[derive(Default)]
struct Inner {
    executors: HashMap<ExecutorId, Arc<dyn Executor>>,
    default: Option<ExecutorId>,
}

/// Registry of executors by id, with an explicit default.
///
/// Nothing is chosen implicitly: the default must be set with
/// [`ExecutorRegistry::set_default`] or [`ExecutorRegistry::register_default`].
#[derive(Default)]
pub struct ExecutorRegistry {
    inner: RwLock<Inner>,
}

impl std::fmt::Debug for ExecutorRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.inner.read().unwrap_or_else(PoisonError::into_inner);
        f.debug_struct("ExecutorRegistry")
            .field("executors", &inner.executors.len())
            .field("default", &inner.default)
            .finish()
    }
}

impl ExecutorRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register an executor.
    ///
    /// # Errors
    /// `AlreadyExists` for a duplicate id; `InvalidState` if the executor's
    /// declared capabilities disagree with its accessors.
    pub fn register(&self, executor: Arc<dyn Executor>) -> Result<ExecutorId> {
        executor.check_consistency()?;
        let id = *executor.id();
        let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        if inner.executors.contains_key(&id) {
            return Err(ExecutionError::AlreadyExists {
                path: format!("executor {id}"),
            });
        }
        inner.executors.insert(id, executor);
        Ok(id)
    }

    /// Register an executor and make it the default.
    ///
    /// # Errors
    /// As [`ExecutorRegistry::register`].
    pub fn register_default(&self, executor: Arc<dyn Executor>) -> Result<ExecutorId> {
        let id = self.register(executor)?;
        self.set_default(&id)?;
        Ok(id)
    }

    /// Choose the default executor.
    ///
    /// # Errors
    /// `NotFound` when `id` is not registered.
    pub fn set_default(&self, id: &ExecutorId) -> Result<()> {
        let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        if !inner.executors.contains_key(id) {
            return Err(ExecutionError::NotFound {
                path: format!("executor {id}"),
            });
        }
        inner.default = Some(*id);
        Ok(())
    }

    /// Remove an executor. If it was the default, there is no default
    /// afterwards.
    ///
    /// # Errors
    /// `NotFound`.
    pub fn unregister(&self, id: &ExecutorId) -> Result<Arc<dyn Executor>> {
        let mut inner = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        let removed = inner
            .executors
            .remove(id)
            .ok_or_else(|| ExecutionError::NotFound {
                path: format!("executor {id}"),
            })?;
        if inner.default == Some(*id) {
            inner.default = None;
        }
        Ok(removed)
    }

    /// Look an executor up by id.
    ///
    /// # Errors
    /// `NotFound`.
    pub fn get(&self, id: &ExecutorId) -> Result<Arc<dyn Executor>> {
        self.inner
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .executors
            .get(id)
            .cloned()
            .ok_or_else(|| ExecutionError::NotFound {
                path: format!("executor {id}"),
            })
    }

    /// The default executor.
    ///
    /// # Errors
    /// `InvalidState` when no default has been set.
    pub fn default_executor(&self) -> Result<Arc<dyn Executor>> {
        let inner = self.inner.read().unwrap_or_else(PoisonError::into_inner);
        let id = inner
            .default
            .ok_or_else(|| ExecutionError::InvalidState("no default executor is set".to_owned()))?;
        inner
            .executors
            .get(&id)
            .cloned()
            .ok_or_else(|| ExecutionError::InvalidState("default executor vanished".to_owned()))
    }

    /// Summaries of all executors, default first then by id.
    #[must_use]
    pub fn list(&self) -> Vec<ExecutorSummary> {
        let inner = self.inner.read().unwrap_or_else(PoisonError::into_inner);
        let mut out: Vec<ExecutorSummary> = inner
            .executors
            .values()
            .map(|e| ExecutorSummary {
                id: *e.id(),
                kind: e.kind(),
                capabilities: e.capabilities(),
                is_default: inner.default == Some(*e.id()),
            })
            .collect();
        out.sort_by_key(|s| (!s.is_default, s.id));
        out
    }

    /// Shut every executor down (idempotent). Errors are collected, not
    /// short-circuited, so one failing backend cannot leak another's
    /// resources.
    pub async fn shutdown_all(&self) -> Vec<(ExecutorId, ExecutionError)> {
        let executors: Vec<Arc<dyn Executor>> = self
            .inner
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .executors
            .values()
            .cloned()
            .collect();
        let mut errors = Vec::new();
        for executor in executors {
            if let Err(e) = executor.shutdown().await {
                errors.push((*executor.id(), e));
            }
        }
        errors
    }
}

/// Convenience accessors for tools: turn a missing capability into
/// [`ExecutionError::Unsupported`].
pub trait ExecutorExt {
    /// Command execution or `Unsupported`.
    ///
    /// # Errors
    /// `Unsupported(Commands)`.
    fn require_commands(&self) -> Result<&dyn CommandExecutor>;
    /// File access or `Unsupported`.
    ///
    /// # Errors
    /// `Unsupported(Files)`.
    fn require_files(&self) -> Result<&dyn FileSystem>;
    /// Process backend or `Unsupported`.
    ///
    /// # Errors
    /// `Unsupported(Processes)`.
    fn require_processes(&self) -> Result<&dyn ProcessBackend>;
    /// Workspace provisioning or `Unsupported`.
    ///
    /// # Errors
    /// `Unsupported(Workspaces)`.
    fn require_workspaces(&self) -> Result<&dyn WorkspaceProvisioner>;
    /// Snapshots or `Unsupported`.
    ///
    /// # Errors
    /// `Unsupported(Snapshots)`.
    fn require_snapshots(&self) -> Result<&dyn Snapshotter>;
}

impl<T: Executor + ?Sized> ExecutorExt for T {
    fn require_commands(&self) -> Result<&dyn CommandExecutor> {
        self.commands()
            .ok_or(ExecutionError::unsupported(Capability::Commands))
    }

    fn require_files(&self) -> Result<&dyn FileSystem> {
        self.files()
            .ok_or(ExecutionError::unsupported(Capability::Files))
    }

    fn require_processes(&self) -> Result<&dyn ProcessBackend> {
        self.processes()
            .ok_or(ExecutionError::unsupported(Capability::Processes))
    }

    fn require_workspaces(&self) -> Result<&dyn WorkspaceProvisioner> {
        self.workspaces()
            .ok_or(ExecutionError::unsupported(Capability::Workspaces))
    }

    fn require_snapshots(&self) -> Result<&dyn Snapshotter> {
        self.snapshots()
            .ok_or(ExecutionError::unsupported(Capability::Snapshots))
    }
}
