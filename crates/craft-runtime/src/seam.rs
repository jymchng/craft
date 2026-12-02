//! The contract between the worker host (supervisor side) and the agent loop.
//!
//! Neither side may redefine these types. The agent loop implements
//! [`TurnRunner`]; the worker host calls it with a fenced [`TurnAssignment`].

use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::WorkerGateway;
use craft_domain::entities::{FencingToken, SkillActivation};
use craft_domain::ids::{ApprovalId, ExecutionId, ExecutorId, TurnId, WorkspaceId};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Where the turn executes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRef {
    /// Workspace identity.
    pub workspace_id: WorkspaceId,
    /// Root directory as seen by the executor.
    pub root: PathBuf,
    /// Executor that owns the workspace.
    pub executor_id: ExecutorId,
}

/// One unit of work handed to a runner. The `token` fences every write the
/// runner makes through the gateway: a stale generation is rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnAssignment {
    /// Fencing token (session, runtime, generation, worker).
    pub token: FencingToken,
    /// Turn to execute.
    pub turn_id: TurnId,
    /// Logical execution this turn belongs to.
    pub execution_id: ExecutionId,
    /// Workspace to operate in.
    pub workspace: WorkspaceRef,
    /// `true` when continuing after a restart/approval wait: the runner must
    /// load its resume context (checkpoint + later events) and must NEVER
    /// re-execute side-effecting tool calls that already started.
    pub resume: bool,
    /// Skills the user explicitly activated for this turn (from the durable
    /// turn record, so a resumed turn sees the same activation).
    pub activated_skills: Vec<SkillActivation>,
}

/// How a turn ended from the runner's point of view. The worker host
/// translates this into durable state transitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnEnd {
    /// Turn finished normally.
    Completed,
    /// Turn failed; `retryable` is about the whole turn, not a tool.
    Failed {
        /// Stable error code.
        code: String,
        /// Sanitized message.
        message: String,
        /// Whether the supervisor may reschedule the turn.
        retryable: bool,
    },
    /// Stopped because the cancellation token fired with interrupt semantics.
    Interrupted,
    /// Stopped because queued/active work was cancelled.
    Cancelled,
    /// Parked on a durable approval; the supervisor resumes the turn later.
    AwaitingApproval {
        /// Approval the turn waits on.
        approval_id: ApprovalId,
    },
    /// Incomplete side-effecting work was found; a human must decide.
    NeedsIntervention {
        /// Why intervention is needed.
        reason: String,
    },
}

/// A message the control plane delivers to a *running* turn.
///
/// Messages are hints, never the source of truth: steering input and approval
/// decisions are already durable (items, approvals) when they are delivered,
/// so a runner that misses one recovers it from the transcript or from
/// [`WorkerGateway::get_approval`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerMessage {
    /// Steering text for the active turn (already recorded as a durable item).
    Input(String),
    /// An approval the turn may be waiting on was resolved; re-read it with
    /// [`WorkerGateway::get_approval`].
    ApprovalResolved(ApprovalId),
}

/// Why a [`SteerSender`] could not deliver a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteerError {
    /// The bounded inbox is full (the runner is not consuming); the message is
    /// dropped. It is durable elsewhere, so this is not data loss.
    Full,
    /// The turn has ended (inbox dropped).
    Closed,
}

/// Default capacity of a turn's steer inbox.
pub const STEER_INBOX_CAPACITY: usize = 32;

/// Receiving half of a turn's bounded steer channel (additive seam type).
#[derive(Debug)]
pub struct SteerInbox {
    rx: mpsc::Receiver<SteerMessage>,
}

impl SteerInbox {
    /// Next message, or `None` once the sender side is gone. Cancel-safe.
    pub async fn recv(&mut self) -> Option<SteerMessage> {
        self.rx.recv().await
    }

    /// A pending message, if any, without waiting.
    pub fn try_recv(&mut self) -> Option<SteerMessage> {
        self.rx.try_recv().ok()
    }

    /// An inbox that never yields (for runners driven without a supervisor).
    #[must_use]
    pub fn closed() -> Self {
        let (_tx, rx) = mpsc::channel(1);
        Self { rx }
    }
}

/// Sending half of a turn's steer channel; held by the worker host.
#[derive(Debug, Clone)]
pub struct SteerSender {
    tx: mpsc::Sender<SteerMessage>,
}

impl SteerSender {
    /// Deliver without blocking.
    pub fn try_send(&self, message: SteerMessage) -> Result<(), SteerError> {
        self.tx.try_send(message).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => SteerError::Full,
            mpsc::error::TrySendError::Closed(_) => SteerError::Closed,
        })
    }
}

/// A bounded steer channel (`capacity` is clamped to at least 1).
#[must_use]
pub fn steer_channel(capacity: usize) -> (SteerSender, SteerInbox) {
    let (tx, rx) = mpsc::channel(capacity.max(1));
    (SteerSender { tx }, SteerInbox { rx })
}

/// Runs one turn to its end. Implemented by the agent loop.
#[async_trait]
pub trait TurnRunner: Send + Sync + Debug {
    /// Execute (or resume) the assignment. Must honour `cancel` promptly and
    /// must publish every durable change through `gateway` only.
    async fn run(
        &self,
        assignment: TurnAssignment,
        gateway: Arc<dyn WorkerGateway>,
        cancel: CancellationToken,
    ) -> TurnEnd;

    /// Like [`run`](Self::run) but also receives the turn's [`SteerInbox`].
    ///
    /// The worker host always calls this method. The default implementation
    /// ignores the inbox and delegates to `run`, so existing runners keep
    /// working; a runner that supports live steering overrides it.
    async fn run_with_inbox(
        &self,
        assignment: TurnAssignment,
        gateway: Arc<dyn WorkerGateway>,
        cancel: CancellationToken,
        inbox: SteerInbox,
    ) -> TurnEnd {
        let _ = inbox;
        self.run(assignment, gateway, cancel).await
    }
}
