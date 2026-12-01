//! Runtimes, workers and execution leases: the persistence side of the
//! supervisor (ADR 0004).
//!
//! Ownership rules the implementations must enforce:
//!
//! * **Generations fence stale workers.** A runtime's `generation` only ever
//!   increases ([`RuntimeRepo::bump_generation`] is a compare-and-set). Any
//!   write that presents an older generation is rejected.
//! * **One live lease per session.** [`LeaseRepo::issue`] refuses to replace a
//!   live lease of another holder unless the new lease supersedes it (higher
//!   generation of the same runtime) -- stale workers can then never renew.
//! * **Expired leases cannot be renewed**; the holder must obtain a new one.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use craft_domain::entities::{ExecutionLease, FencingToken, ResourceUsage, Runtime, Worker};
use craft_domain::ids::{RuntimeId, SessionId, WorkerId};
use craft_domain::sequence::Generation;
use craft_domain::state::WorkerStatus;

use super::error::PortResult;
use super::page::{Page, PageRequest};

/// Runtimes (the execution machinery of a session).
#[async_trait]
pub trait RuntimeRepo: Send + Sync {
    /// Store a new runtime. At most one non-terminal runtime may exist per
    /// session ([`PortError::Conflict`](super::PortError::Conflict) otherwise).
    async fn create(&self, runtime: Runtime) -> PortResult<()>;

    /// Fetch by id.
    async fn get(&self, id: &RuntimeId) -> PortResult<Runtime>;

    /// The session's non-terminal runtime, if any.
    async fn current_for_session(&self, session: &SessionId) -> PortResult<Option<Runtime>>;

    /// Replace the runtime **iff** its stored generation equals
    /// `expected_generation` (fenced write); the new value may carry the same
    /// generation only.
    async fn update(&self, runtime: Runtime, expected_generation: Generation) -> PortResult<()>;

    /// Compare-and-set generation bump used by recovery: if the stored
    /// generation equals `expected`, apply [`Runtime::restart`] (replacing the
    /// worker, incrementing the generation) and return the updated runtime;
    /// otherwise another recoverer won the race and the call fails with a
    /// conflict carrying the current generation. Exactly one of N concurrent
    /// callers with the same `expected` succeeds.
    async fn bump_generation(
        &self,
        id: &RuntimeId,
        expected: Generation,
        new_worker: WorkerId,
    ) -> PortResult<Runtime>;

    /// Record a heartbeat; rejected when `generation` is not the current one.
    async fn record_heartbeat(
        &self,
        id: &RuntimeId,
        generation: Generation,
        now: DateTime<Utc>,
    ) -> PortResult<()>;

    /// Running runtimes whose last heartbeat (or start) is older than
    /// `deadline`: candidates for `runtime.stalled` / recovery.
    async fn list_stalled(&self, deadline: DateTime<Utc>) -> PortResult<Vec<Runtime>>;
}

/// Workers (execution-plane processes registered with the control plane).
#[async_trait]
pub trait WorkerRepo: Send + Sync {
    /// Register or re-register. A worker that is `Offline` may re-register
    /// (moving to `Registering`); re-registering a live worker is a conflict.
    async fn register(&self, worker: Worker) -> PortResult<()>;

    /// Fetch by id.
    async fn get(&self, id: &WorkerId) -> PortResult<Worker>;

    /// Apply [`Worker::heartbeat`] atomically. An `Offline` worker must
    /// re-register and gets a conflict.
    async fn heartbeat(
        &self,
        id: &WorkerId,
        now: DateTime<Utc>,
        usage: Option<ResourceUsage>,
        current_operation: Option<String>,
    ) -> PortResult<Worker>;

    /// Replace a worker whose status/health was changed through the domain
    /// methods (`mark_ready`, `drain`, `evaluate_health`, ...).
    async fn update(&self, worker: Worker) -> PortResult<()>;

    /// Atomically reserve a runtime slot ([`Worker::reserve_slot`]): of N
    /// concurrent reservations on a worker with `k` free slots exactly `k`
    /// succeed.
    async fn reserve_slot(&self, id: &WorkerId) -> PortResult<Worker>;

    /// Release a slot ([`Worker::release_slot`]).
    async fn release_slot(&self, id: &WorkerId) -> PortResult<Worker>;

    /// Workers, optionally by status, ordered by `(registered_at, id)`.
    async fn list(
        &self,
        status: Option<WorkerStatus>,
        page: &PageRequest,
    ) -> PortResult<Page<Worker>>;

    /// Workers whose last heartbeat is older than `deadline` and that are not
    /// already `Offline`.
    async fn list_stale(&self, deadline: DateTime<Utc>) -> PortResult<Vec<Worker>>;
}

/// Execution leases: which worker may act for a session's runtime.
#[async_trait]
pub trait LeaseRepo: Send + Sync {
    /// Store `lease` as the session's lease.
    ///
    /// Allowed when there is no lease, the stored lease is expired at `now`,
    /// the stored lease is `lease`'s own token (idempotent), or `lease`
    /// [supersedes](ExecutionLease::supersedes) it. Otherwise
    /// [`PortError::Conflict`](super::PortError::Conflict). If a runtime row
    /// exists, the token's generation must equal the runtime's current one.
    async fn issue(&self, lease: ExecutionLease, now: DateTime<Utc>) -> PortResult<()>;

    /// The session's stored lease (possibly expired).
    async fn get(&self, session: &SessionId) -> PortResult<Option<ExecutionLease>>;

    /// Fenced check used by every worker write: the token must match the
    /// stored lease and the lease must be live at `now`. Returns the lease.
    async fn validate(
        &self,
        token: &FencingToken,
        now: DateTime<Utc>,
    ) -> PortResult<ExecutionLease>;

    /// Renew after [`validate`](Self::validate); expired leases are refused.
    async fn renew(
        &self,
        token: &FencingToken,
        now: DateTime<Utc>,
        ttl: Duration,
    ) -> PortResult<ExecutionLease>;

    /// Release the lease (graceful hand-off). Validates the token first.
    async fn release(&self, token: &FencingToken, now: DateTime<Utc>) -> PortResult<()>;

    /// Leases that are expired at `now` (for `worker.lease.expired` sweeps).
    async fn list_expired(&self, now: DateTime<Utc>) -> PortResult<Vec<ExecutionLease>>;
}
