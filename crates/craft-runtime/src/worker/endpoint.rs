//! The control plane's view of a worker: [`WorkerEndpoint`], plus the events a
//! worker reports back ([`HostEvent`]).
//!
//! The supervisor never touches a `TurnRunner` or a Tokio task of a worker; it
//! only speaks this transport-agnostic interface. The in-process
//! [`WorkerHost`](super::WorkerHost) implements it directly; the future
//! out-of-process `craft-worker` implements it over the wire protocol.

use std::fmt::Debug;
use std::time::Duration;

use async_trait::async_trait;
use craft_application::ports::PortError;
use craft_domain::entities::{ErrorInfo, FencingToken};
use craft_domain::ids::{ApprovalId, SessionId, TurnId, WorkerId};

use crate::seam::{SteerMessage, TurnAssignment};

/// Why the control plane asks a running turn to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CancelMode {
    /// User interrupt: the turn ends `Interrupted` and stays resumable.
    Interrupt,
    /// Cancellation: the turn ends `Cancelled`.
    Cancel,
    /// Daemon/worker shutdown: nothing is finalized; the runtime is marked for
    /// recovery and the turn resumes after restart.
    Shutdown,
    /// The control plane declared this worker lost for the turn (another
    /// worker will take over): stop locally, write nothing.
    Abandon,
}

/// Result of [`WorkerEndpoint::stop_turn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopResult {
    /// The worker has no such turn (already ended): idempotent success.
    NotRunning,
    /// The runner honoured the cancellation within the grace period.
    Stopped,
    /// The runner ignored the cancellation and was terminated forcibly.
    Forced,
}

/// Why an assignment was not accepted. The assignment is handed back.
#[derive(Debug)]
pub enum AssignError {
    /// The intake queue is full or the worker is at capacity.
    Full(Box<TurnAssignment>),
    /// The worker is shut down or stopping.
    Closed(Box<TurnAssignment>),
    /// The worker already runs a turn of this session.
    Duplicate(Box<TurnAssignment>),
}

impl AssignError {
    /// Recover the assignment.
    #[must_use]
    pub fn into_assignment(self) -> TurnAssignment {
        match self {
            Self::Full(a) | Self::Closed(a) | Self::Duplicate(a) => *a,
        }
    }
}

/// Why a [`SteerMessage`] was not delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliverError {
    /// The worker has no running turn for the session.
    NotRunning,
    /// The runner's bounded inbox is full.
    Full,
    /// The turn is ending.
    Closed,
}

/// What a graceful worker shutdown did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HostShutdownReport {
    /// Turns that were running when shutdown began.
    pub turns_at_start: usize,
    /// Turns that stopped cooperatively or finished within the deadline.
    pub stopped: usize,
    /// Turns that had to be terminated forcibly after the deadline.
    pub aborted: usize,
    /// Owned tasks still alive afterwards (must be `0`).
    pub leaked_tasks: usize,
}

/// How a turn ended from the worker's point of view. Reported to the
/// supervisor **after** the worker persisted whatever it was allowed to.
#[derive(Debug, Clone, PartialEq)]
pub enum Settlement {
    /// `finish_turn(Completed)` was recorded.
    Completed,
    /// `finish_turn(Failed)` was recorded (non-retryable).
    Failed(ErrorInfo),
    /// `finish_turn(Interrupted)` was recorded.
    Interrupted,
    /// `finish_turn(Cancelled)` was recorded.
    Cancelled,
    /// The turn parked on a durable approval (nothing finalized).
    AwaitingApproval(ApprovalId),
    /// Incomplete side-effecting work: `runtime.failed` and
    /// `finish_turn(Interrupted)` were recorded; a human must decide.
    NeedsIntervention(String),
    /// The runner panicked: `runtime.failed` and `finish_turn(Failed)` were
    /// recorded.
    Panicked(ErrorInfo),
    /// Retryable failure: **nothing** was finalized and the lease is still
    /// held, so the supervisor may reschedule the turn or finalize it itself.
    RetryRequested(ErrorInfo),
    /// The lease was lost (fenced): the worker stopped the runner and wrote
    /// nothing further.
    LeaseLost,
    /// The worker shut down while the turn ran: nothing was finalized; the
    /// supervisor marks the runtime for recovery.
    ShutdownInterrupted,
    /// The supervisor told the worker to abandon the turn: nothing written.
    Abandoned,
    /// The end could not be persisted (store failure); the supervisor treats
    /// the runtime as lost and recovers it.
    PersistFailed(String),
}

/// A turn ended on a worker.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnReport {
    /// Worker that ran it.
    pub worker_id: WorkerId,
    /// Token the turn ran under.
    pub token: FencingToken,
    /// Turn.
    pub turn_id: TurnId,
    /// How it ended.
    pub settlement: Settlement,
}

/// Messages from a worker to the supervisor.
#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    /// A turn ended.
    TurnEnded(TurnReport),
}

/// The supervisor-facing interface of one worker.
#[async_trait]
pub trait WorkerEndpoint: Send + Sync + Debug {
    /// Identity the worker registered with.
    fn worker_id(&self) -> WorkerId;

    /// Hand over a turn. Never blocks: a full intake is
    /// [`AssignError::Full`]. The assignment must carry a token whose worker
    /// is [`worker_id`](Self::worker_id).
    fn assign(&self, assignment: TurnAssignment) -> Result<(), AssignError>;

    /// Ask the running turn of `session` to stop and wait (bounded) until it
    /// has. Idempotent.
    async fn stop_turn(&self, session: &SessionId, mode: CancelMode) -> StopResult;

    /// Deliver a message to the running turn of `session`.
    fn deliver(&self, session: &SessionId, message: SteerMessage) -> Result<(), DeliverError>;

    /// Sessions with a turn currently running (or queued in the intake).
    fn running_sessions(&self) -> Vec<SessionId>;

    /// Stop accepting work, stop every turn, wait at most `deadline`, then
    /// terminate stragglers. Idempotent.
    async fn shutdown(&self, deadline: Duration) -> HostShutdownReport;
}

/// Whether a port error from a worker-side write ends the turn's authority.
#[must_use]
pub fn is_lease_lost(error: &PortError) -> bool {
    super::fenced::is_fenced(error)
}
