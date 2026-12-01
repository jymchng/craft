//! Worker registration and idle liveness.
//!
//! [`WorkerGateway`](craft_application::ports::WorkerGateway) is scoped to a
//! fencing token, i.e. to a turn. A worker also has a life outside any turn: it
//! registers, advertises capacity, heartbeats while idle and deregisters. That
//! is the [`WorkerDirectory`]; [`StoreWorkerDirectory`] implements it over
//! [`WorkerRepo`](craft_application::ports::WorkerRepo).

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::{PortError, PortResult, WorkerRepo};
use craft_domain::clock::Clock;
use craft_domain::entities::{ResourceUsage, Worker};
use craft_domain::ids::{ExecutorId, WorkerId};
use craft_domain::state::WorkerStatus;

/// What a worker presents when it registers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSpec {
    /// Display name.
    pub name: String,
    /// Worker software version.
    pub version: String,
    /// Maximum concurrent runtimes (>= 1).
    pub max_runtimes: u32,
    /// Executors the worker can drive.
    pub executor_ids: Vec<ExecutorId>,
    /// Existing identity when re-registering after being declared offline.
    pub existing_id: Option<WorkerId>,
}

/// Registration and liveness of a worker, independent of any turn.
#[async_trait]
pub trait WorkerDirectory: Send + Sync + fmt::Debug {
    /// Register (or re-register) and become `Ready`. Returns the stored worker.
    async fn register(&self, spec: WorkerSpec) -> PortResult<Worker>;

    /// Idle heartbeat. A conflict means the worker was declared `Offline` and
    /// must [`register`](Self::register) again.
    async fn heartbeat(
        &self,
        worker: &WorkerId,
        usage: Option<ResourceUsage>,
        current_operation: Option<String>,
    ) -> PortResult<()>;

    /// Graceful departure: the worker goes `Offline`.
    async fn deregister(&self, worker: &WorkerId) -> PortResult<()>;
}

/// [`WorkerDirectory`] over [`WorkerRepo`].
#[derive(Clone)]
pub struct StoreWorkerDirectory {
    workers: Arc<dyn WorkerRepo>,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for StoreWorkerDirectory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoreWorkerDirectory")
            .finish_non_exhaustive()
    }
}

impl StoreWorkerDirectory {
    /// New directory.
    #[must_use]
    pub fn new(workers: Arc<dyn WorkerRepo>, clock: Arc<dyn Clock>) -> Self {
        Self { workers, clock }
    }
}

#[async_trait]
impl WorkerDirectory for StoreWorkerDirectory {
    async fn register(&self, spec: WorkerSpec) -> PortResult<Worker> {
        let now = self.clock.now();
        let mut worker = Worker::register(
            spec.name,
            spec.version,
            spec.max_runtimes,
            spec.executor_ids,
            now,
        )
        .map_err(PortError::from)?;
        if let Some(id) = spec.existing_id {
            worker.id = id;
        }
        self.workers.register(worker.clone()).await?;
        worker.mark_ready().map_err(PortError::from)?;
        self.workers.update(worker.clone()).await?;
        Ok(worker)
    }

    async fn heartbeat(
        &self,
        worker: &WorkerId,
        usage: Option<ResourceUsage>,
        current_operation: Option<String>,
    ) -> PortResult<()> {
        self.workers
            .heartbeat(worker, self.clock.now(), usage, current_operation)
            .await
            .map(|_| ())
    }

    async fn deregister(&self, worker: &WorkerId) -> PortResult<()> {
        let mut w = self.workers.get(worker).await?;
        if w.status == WorkerStatus::Offline {
            return Ok(());
        }
        if w.status == WorkerStatus::Ready || w.status == WorkerStatus::Unhealthy {
            w.drain().map_err(PortError::from)?;
        }
        w.mark_offline().map_err(PortError::from)?;
        self.workers.update(w).await
    }
}
