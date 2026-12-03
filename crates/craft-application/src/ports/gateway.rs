//! Runtime-facing ports: the narrow interfaces the execution plane and the
//! permission broker use to reach the control plane.
//!
//! These are traits only. The control plane implements them with application
//! services over the repository ports; a remote worker implements them over the
//! wire protocol. Because the execution plane sees **only** these traits and
//! domain types, it can never become the owner of durable session state
//! (CLAUDE.md §6.1).
//!
//! ADR 0007 notes that `craft-permissions` defines its own small
//! `ApprovalSink` so that it does not depend on this crate; the trait below is
//! the control-plane-side shape that adapter delegates to.

use async_trait::async_trait;
use craft_domain::entities::{
    ApprovalRequest, Checkpoint, ErrorInfo, ExecutionLease, FencingToken, Item, NewApprovalRequest,
    PermissionDecisionRecord, ProcessRecord, ProviderInvocation, ResourceUsage, TokenUsage,
    ToolExecution, UsageRecord, UsageTotals,
};
use craft_domain::events::{Event, NewEvent};
use craft_domain::ids::{ApprovalId, ProviderInvocationId, SessionId, ToolExecutionId, TurnId};
use craft_domain::sequence::Sequence;
use craft_domain::state::{ProcessStatus, ProviderInvocationStatus, ToolExecutionStatus};
use tokio_util::sync::CancellationToken;

use super::error::PortResult;
use super::event_store::AppendOptions;

/// How a turn ended, reported by the worker through the gateway.
#[derive(Debug, Clone, PartialEq)]
pub enum TurnOutcome {
    /// Finished successfully.
    Completed {
        /// Tokens used by the turn.
        usage: TokenUsage,
        /// Cost in micro-US-dollars.
        cost_micro_usd: u64,
    },
    /// Failed.
    Failed(ErrorInfo),
    /// Stopped before completion (may be re-queued by recovery).
    Interrupted,
    /// Cancelled on request.
    Cancelled,
}

/// What a worker needs to resume a session after (re)assignment.
#[derive(Debug, Clone, PartialEq)]
pub struct ResumeContext {
    /// Latest valid checkpoint, if any.
    pub checkpoint: Option<Checkpoint>,
    /// Durable events after the checkpoint's sequence (or from the start),
    /// up to the head at read time.
    pub events_after: Vec<Event>,
    /// Head sequence at read time.
    pub head: Option<Sequence>,
}

/// Permission broker -> persistence/approval workflow.
///
/// A requested approval is durable: it survives client disconnects and daemon
/// restarts, and a deadline always resolves it (to `Expired`, which the broker
/// must treat as a denial).
#[async_trait]
pub trait ApprovalSink: Send + Sync {
    /// Record the policy decision that was reached for an action
    /// (`permission.evaluated`), without any approval.
    async fn record_evaluation(
        &self,
        session: &SessionId,
        tool_execution: Option<ToolExecutionId>,
        decision: PermissionDecisionRecord,
    ) -> PortResult<()>;

    /// Persist a new pending approval and emit `permission.requested`.
    async fn request_approval(&self, request: NewApprovalRequest) -> PortResult<ApprovalRequest>;

    /// Wait until the approval is resolved (approved, rejected, expired or
    /// cancelled) and return it. Returns the current state if already
    /// resolved. Cancellation of `cancel` returns
    /// [`PortError::Other`](super::PortError::Other) without changing the
    /// approval.
    async fn await_resolution(
        &self,
        id: &ApprovalId,
        cancel: &CancellationToken,
    ) -> PortResult<ApprovalRequest>;

    /// Withdraw a pending approval (its turn was cancelled).
    async fn cancel_approval(&self, id: &ApprovalId) -> PortResult<()>;
}

/// Fenced entry point from the execution plane to the control plane.
///
/// **Every** method validates the [`FencingToken`] against the session's
/// current execution lease and runtime generation *in the same atomic step as
/// the write*. A worker whose lease expired or whose runtime generation was
/// superseded gets [`PortError::Conflict`](super::PortError::Conflict) and
/// changes nothing; it must stop (ADR 0004). The gateway never lets a worker
/// choose event sequences or write records of another session.
#[async_trait]
pub trait WorkerGateway: Send + Sync {
    /// Heartbeat: renews the lease and records liveness. Returns the renewed
    /// lease.
    async fn heartbeat(
        &self,
        token: &FencingToken,
        usage: Option<ResourceUsage>,
        current_operation: Option<String>,
    ) -> PortResult<ExecutionLease>;

    /// What the worker needs to resume (checkpoint + events after it).
    async fn load_resume_context(&self, token: &FencingToken) -> PortResult<ResumeContext>;

    /// Append durable events produced by the worker (fenced). Sequence numbers
    /// are allocated by the store.
    async fn publish_events(
        &self,
        token: &FencingToken,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>>;

    /// Create or update a transcript item. The store applies the item's own
    /// monotonic rules: a settled (final) item is never replaced by an older
    /// state.
    async fn put_item(&self, token: &FencingToken, item: Item) -> PortResult<()>;

    /// Create or update a provider invocation attempt (`expected_status =
    /// None` creates).
    async fn put_provider_invocation(
        &self,
        token: &FencingToken,
        invocation: ProviderInvocation,
        expected_status: Option<ProviderInvocationStatus>,
    ) -> PortResult<()>;

    /// Create or update a tool execution (`expected_status = None` creates).
    /// A terminal record is never replaced.
    async fn put_tool_execution(
        &self,
        token: &FencingToken,
        tool: ToolExecution,
        expected_status: Option<ToolExecutionStatus>,
    ) -> PortResult<()>;

    /// Create or update a managed process record (`expected_status = None`
    /// creates).
    async fn put_process(
        &self,
        token: &FencingToken,
        process: ProcessRecord,
        expected_status: Option<ProcessStatus>,
    ) -> PortResult<()>;

    /// Store a checkpoint taken by the worker.
    async fn save_checkpoint(&self, token: &FencingToken, checkpoint: Checkpoint)
    -> PortResult<()>;

    /// Ask for an approval on behalf of the runtime's turn.
    async fn request_approval(
        &self,
        token: &FencingToken,
        request: NewApprovalRequest,
    ) -> PortResult<ApprovalRequest>;

    /// Current state of an approval (workers poll or are woken by events).
    async fn get_approval(
        &self,
        token: &FencingToken,
        id: &ApprovalId,
    ) -> PortResult<ApprovalRequest>;

    /// Report the outcome of a turn: updates the turn, session status and
    /// emits the terminal events atomically.
    async fn finish_turn(
        &self,
        token: &FencingToken,
        turn: &TurnId,
        outcome: TurnOutcome,
    ) -> PortResult<()>;

    /// Hand the lease back (graceful shutdown / drain).
    async fn release(&self, token: &FencingToken) -> PortResult<()>;

    /// Record on-demand instruction activations of the token's session
    /// (fenced, idempotent per session and path) and then append `events`
    /// (the `instructions.loaded` notifications). Returns the appended
    /// events. The activation rows are the authority; the events tell
    /// clients (`Loaded docs/CLAUDE.md`).
    ///
    /// The default answers [`PortError::Unsupported`](super::PortError::Unsupported):
    /// a gateway without an activation store keeps activations for the
    /// current turn only.
    async fn record_instruction_activations(
        &self,
        token: &FencingToken,
        activations: Vec<super::InstructionActivation>,
        events: Vec<NewEvent>,
    ) -> PortResult<Vec<Event>> {
        let _ = (token, activations, events);
        Err(super::PortError::Unsupported(
            "this gateway does not record instruction activations".to_owned(),
        ))
    }
}

/// Durable publication plus best-effort live fan-out.
///
/// Publication order is *persist first*: [`publish`](Self::publish) returns
/// only after the events are committed (and enqueued in the outbox);
/// [`notify_committed`](Self::notify_committed) is invoked **only** with
/// committed events (typically by the outbox relay) and may be lossy, because
/// a subscriber that misses a notification recovers from durable history.
#[async_trait]
pub trait EventPublisher: Send + Sync {
    /// Persist `events` (atomic sequence allocation, fencing, idempotency per
    /// `options`) and then notify live subscribers. Fan-out failures never fail
    /// the call.
    async fn publish(
        &self,
        session: &SessionId,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>>;

    /// Wake live subscribers for already-committed events. Best effort,
    /// at-least-once when driven from the outbox; subscribers de-duplicate by
    /// `(session_id, sequence)`.
    async fn notify_committed(&self, events: &[Event]);
}

/// Where provider usage is reported to.
#[async_trait]
pub trait ProviderUsageSink: Send + Sync {
    /// Record usage of one provider attempt. Idempotent per `invocation`.
    async fn record_usage(
        &self,
        record: UsageRecord,
        invocation: Option<ProviderInvocationId>,
    ) -> PortResult<()>;

    /// Aggregate usage of a session (for budget checks).
    async fn session_totals(&self, session: &SessionId) -> PortResult<UsageTotals>;
}
