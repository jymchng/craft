//! The contract between the worker host (supervisor side) and the agent loop.
//!
//! Neither side may redefine these types. The agent loop implements
//! [`TurnRunner`]; the worker host calls it with a fenced [`TurnAssignment`].

use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::WorkerGateway;
use craft_domain::entities::FencingToken;
use craft_domain::ids::{ApprovalId, ExecutionId, ExecutorId, TurnId, WorkspaceId};
use serde::{Deserialize, Serialize};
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
}
