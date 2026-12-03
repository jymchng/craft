//! Provider usage accounting: [`StoreUsageSink`] and
//! [`UsageAccountingGateway`].
//!
//! The agent loop reports the usage of every provider attempt to a
//! `ProviderUsageSink`; `StoreUsageSink` persists it through `UsageRepo`
//! (idempotent per invocation).
//!
//! `TurnEnd::Completed` carries no usage, so the worker host finishes a turn
//! with zero tokens. `UsageAccountingGateway` closes that gap at the one place
//! every worker write passes through: when a turn is finished as completed
//! with empty usage, it substitutes the turn's recorded totals. A failed
//! totals read never blocks the turn from finishing: the turn completes with
//! the usage it was given and the per-attempt records remain authoritative.

use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::{
    AppendOptions, PortResult, ProviderUsageSink, ResumeContext, TurnOutcome, UsageRepo,
    WorkerGateway,
};
use craft_domain::entities::{
    ApprovalRequest, Checkpoint, ExecutionLease, FencingToken, Item, NewApprovalRequest,
    ProcessRecord, ProviderInvocation, ResourceUsage, TokenUsage, ToolExecution, UsageRecord,
    UsageTotals,
};
use craft_domain::events::{Event, NewEvent};
use craft_domain::ids::{ApprovalId, ProviderInvocationId, SessionId, TurnId};
use craft_domain::state::{ProcessStatus, ProviderInvocationStatus, ToolExecutionStatus};

/// `ProviderUsageSink` over the durable usage records.
#[derive(Clone)]
pub struct StoreUsageSink {
    usage: Arc<dyn UsageRepo>,
}

impl std::fmt::Debug for StoreUsageSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreUsageSink").finish_non_exhaustive()
    }
}

impl StoreUsageSink {
    /// Persist usage through `usage`.
    #[must_use]
    pub fn new(usage: Arc<dyn UsageRepo>) -> Self {
        Self { usage }
    }
}

#[async_trait]
impl ProviderUsageSink for StoreUsageSink {
    async fn record_usage(
        &self,
        record: UsageRecord,
        invocation: Option<ProviderInvocationId>,
    ) -> PortResult<()> {
        self.usage.record(record, invocation).await.map(|_| ())
    }

    async fn session_totals(&self, session: &SessionId) -> PortResult<UsageTotals> {
        self.usage.totals_for_session(session).await
    }
}

/// A `WorkerGateway` decorator that fills in a completed turn's usage from the
/// usage records. Every other call is passed through unchanged, fencing
/// included.
#[derive(Clone)]
pub struct UsageAccountingGateway {
    inner: Arc<dyn WorkerGateway>,
    usage: Arc<dyn UsageRepo>,
}

impl std::fmt::Debug for UsageAccountingGateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageAccountingGateway")
            .finish_non_exhaustive()
    }
}

impl UsageAccountingGateway {
    /// Decorate `inner`, reading totals from `usage`.
    #[must_use]
    pub fn new(inner: Arc<dyn WorkerGateway>, usage: Arc<dyn UsageRepo>) -> Self {
        Self { inner, usage }
    }
}

#[async_trait]
impl WorkerGateway for UsageAccountingGateway {
    async fn heartbeat(
        &self,
        token: &FencingToken,
        usage: Option<ResourceUsage>,
        current_operation: Option<String>,
    ) -> PortResult<ExecutionLease> {
        self.inner.heartbeat(token, usage, current_operation).await
    }

    async fn load_resume_context(&self, token: &FencingToken) -> PortResult<ResumeContext> {
        self.inner.load_resume_context(token).await
    }

    async fn publish_events(
        &self,
        token: &FencingToken,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        self.inner.publish_events(token, events, options).await
    }

    async fn put_item(&self, token: &FencingToken, item: Item) -> PortResult<()> {
        self.inner.put_item(token, item).await
    }

    async fn put_provider_invocation(
        &self,
        token: &FencingToken,
        invocation: ProviderInvocation,
        expected_status: Option<ProviderInvocationStatus>,
    ) -> PortResult<()> {
        self.inner
            .put_provider_invocation(token, invocation, expected_status)
            .await
    }

    async fn put_tool_execution(
        &self,
        token: &FencingToken,
        tool: ToolExecution,
        expected_status: Option<ToolExecutionStatus>,
    ) -> PortResult<()> {
        self.inner
            .put_tool_execution(token, tool, expected_status)
            .await
    }

    async fn put_process(
        &self,
        token: &FencingToken,
        process: ProcessRecord,
        expected_status: Option<ProcessStatus>,
    ) -> PortResult<()> {
        self.inner
            .put_process(token, process, expected_status)
            .await
    }

    async fn save_checkpoint(
        &self,
        token: &FencingToken,
        checkpoint: Checkpoint,
    ) -> PortResult<()> {
        self.inner.save_checkpoint(token, checkpoint).await
    }

    async fn request_approval(
        &self,
        token: &FencingToken,
        request: NewApprovalRequest,
    ) -> PortResult<ApprovalRequest> {
        self.inner.request_approval(token, request).await
    }

    async fn get_approval(
        &self,
        token: &FencingToken,
        id: &ApprovalId,
    ) -> PortResult<ApprovalRequest> {
        self.inner.get_approval(token, id).await
    }

    async fn finish_turn(
        &self,
        token: &FencingToken,
        turn: &TurnId,
        outcome: TurnOutcome,
    ) -> PortResult<()> {
        let outcome = match outcome {
            TurnOutcome::Completed {
                usage,
                cost_micro_usd,
            } if usage == TokenUsage::default() && cost_micro_usd == 0 => {
                match self.usage.totals_for_turn(turn).await {
                    Ok(totals) => TurnOutcome::Completed {
                        usage: totals.tokens,
                        cost_micro_usd: totals.cost_micro_usd,
                    },
                    Err(e) => {
                        tracing::warn!(
                            component = "daemon",
                            turn_id = %turn,
                            error = %e,
                            "turn usage totals unavailable; finishing the turn without them"
                        );
                        TurnOutcome::Completed {
                            usage,
                            cost_micro_usd,
                        }
                    }
                }
            }
            other => other,
        };
        self.inner.finish_turn(token, turn, outcome).await
    }

    async fn release(&self, token: &FencingToken) -> PortResult<()> {
        self.inner.release(token).await
    }

    async fn record_instruction_activations(
        &self,
        token: &FencingToken,
        activations: Vec<craft_application::ports::InstructionActivation>,
        events: Vec<NewEvent>,
    ) -> PortResult<Vec<Event>> {
        self.inner
            .record_instruction_activations(token, activations, events)
            .await
    }
}
