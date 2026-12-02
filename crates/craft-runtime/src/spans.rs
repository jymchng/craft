//! Span recording hooks (PRD 04 §6.2): additive decorators that record the
//! local trace of a turn into the [`SpanStore`] without touching the agent
//! loop.
//!
//! * [`SpanRecordingGateway`] wraps the fenced [`WorkerGateway`]: the first
//!   event a turn publishes with a trace context opens the turn span
//!   (`agent.turn`, span id = the loop's turn span id); every provider
//!   invocation attempt written through the gateway records a child span
//!   (`provider.invocation`, kind `client`); `finish_turn` ends the turn span
//!   with the outcome. Tool invocations written through the gateway (replay
//!   results) record `tool.execution` spans.
//! * [`SpanRecordingToolHost`] wraps the [`ToolHost`]: every `begin` /
//!   `resume` records a `tool.execution` child span of the turn span, and an
//!   `approval.wait` child while the call waits for a decision.
//!
//! Spans of durable records use [`span_id_for`] of the record id, so a span
//! is recorded again (not duplicated) after a restart. Recording is
//! best-effort: a failed span write is logged and never fails the turn.
//! Attributes are names, statuses and counts only, never content.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use craft_application::ports::{
    AppendOptions, Clock, PortResult, ResumeContext, SpanStore, ToolCallRequest, ToolDisposition,
    ToolHost, ToolHostError, ToolInvocationContext, ToolOutcomeStatus, ToolScope, ToolSpec,
    TurnOutcome, WorkerGateway,
};
use craft_domain::entities::{
    ApprovalRequest, Checkpoint, ErrorInfo, ExecutionLease, FencingToken, Item, NewApprovalRequest,
    ProcessRecord, ProviderInvocation, ResourceUsage, SpanKind, SpanRecord, SpanStatus,
    ToolExecution, span_id_for,
};
use craft_domain::events::{Event, NewEvent};
use craft_domain::ids::{ApprovalId, ToolExecutionId, TurnId};
use craft_domain::state::{ProcessStatus, ProviderInvocationStatus, ToolExecutionStatus};
use craft_domain::trace::{SpanId, TraceId};
use serde_json::json;

/// Name of the turn span.
pub const TURN_SPAN: &str = "agent.turn";
/// Name of provider invocation spans.
pub const PROVIDER_SPAN: &str = "provider.invocation";
/// Name of tool execution spans.
pub const TOOL_SPAN: &str = "tool.execution";
/// Name of approval wait spans.
pub const APPROVAL_SPAN: &str = "approval.wait";

/// Bound of the in-memory turn -> span map (entries leave on `finish_turn`).
const MAX_OPEN_TURNS: usize = 4096;

async fn record(spans: &dyn SpanStore, span: SpanRecord) {
    let (trace, id) = (span.trace_id, span.span_id);
    if let Err(e) = spans.record(span).await {
        tracing::warn!(%trace, span = %id, error = %e, "span not recorded");
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The span of a provider invocation attempt, if the record carries a trace
/// context.
#[must_use]
pub fn provider_span(inv: &ProviderInvocation) -> Option<SpanRecord> {
    let trace = inv.trace_id?;
    let mut s = SpanRecord::start(
        trace,
        span_id_for(inv.id.as_uuid()),
        inv.span_id,
        PROVIDER_SPAN,
        inv.started_at,
    );
    s.kind = SpanKind::Client;
    s.session_id = Some(inv.session_id);
    s.execution_id = Some(inv.execution_id);
    s.turn_id = inv.turn_id;
    s.provider_invocation_id = Some(inv.id);
    s.attributes
        .insert("provider".into(), json!(inv.provider_id.as_str()));
    s.attributes
        .insert("model".into(), json!(inv.model_id.as_str()));
    s.attributes.insert("attempt".into(), json!(inv.attempt));
    if let Some(t) = inv.time_to_first_token_ms {
        s.attributes
            .insert("time_to_first_token_ms".into(), json!(t));
    }
    if let Some(h) = inv.http_status {
        s.attributes.insert("http_status".into(), json!(h));
    }
    if let Some(u) = inv.usage.effective() {
        s.attributes.insert(
            "tokens".into(),
            json!(u.input_tokens.saturating_add(u.output_tokens)),
        );
    }
    match inv.status {
        ProviderInvocationStatus::Completed => {
            s.end(
                SpanStatus::Ok,
                None,
                inv.completed_at.unwrap_or(inv.started_at),
            );
        }
        ProviderInvocationStatus::Failed => {
            s.end(
                SpanStatus::Error,
                inv.error.clone(),
                inv.completed_at.unwrap_or(inv.started_at),
            );
        }
        ProviderInvocationStatus::Cancelled => {
            s.end(
                SpanStatus::Unset,
                None,
                inv.completed_at.unwrap_or(inv.started_at),
            );
            s.attributes.insert("cancelled".into(), json!(true));
        }
        _ => {}
    }
    Some(s)
}

/// The span of a tool invocation record, if it carries a trace context.
#[must_use]
pub fn tool_span(t: &ToolExecution) -> Option<SpanRecord> {
    let trace = t.trace_id?;
    let mut s = SpanRecord::start(
        trace,
        span_id_for(t.id.as_uuid()),
        t.span_id,
        TOOL_SPAN,
        t.started_at.unwrap_or(t.requested_at),
    );
    s.session_id = Some(t.session_id);
    s.execution_id = t.execution_id;
    s.turn_id = Some(t.turn_id);
    s.agent_id.clone_from(&t.agent_id);
    s.tool_execution_id = Some(t.id);
    s.attributes
        .insert("tool".into(), json!(t.tool_id.as_str()));
    s.attributes
        .insert("side_effect_class".into(), json!(t.side_effect_class));
    if let Some(b) = &t.execution_backend {
        s.attributes.insert("backend".into(), json!(b));
    }
    let end = t.completed_at.unwrap_or(t.requested_at);
    match t.status {
        ToolExecutionStatus::Completed => s.end(SpanStatus::Ok, None, end),
        ToolExecutionStatus::Failed | ToolExecutionStatus::Denied => {
            s.end(SpanStatus::Error, t.error.clone(), end);
        }
        ToolExecutionStatus::Cancelled => s.end(SpanStatus::Unset, None, end),
        _ => {}
    }
    Some(s)
}

/// [`WorkerGateway`] decorator recording turn and provider spans.
pub struct SpanRecordingGateway {
    inner: Arc<dyn WorkerGateway>,
    spans: Arc<dyn SpanStore>,
    clock: Arc<dyn Clock>,
    open: Mutex<HashMap<TurnId, (TraceId, SpanId)>>,
}

impl std::fmt::Debug for SpanRecordingGateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpanRecordingGateway")
            .finish_non_exhaustive()
    }
}

impl SpanRecordingGateway {
    /// Wrap `inner`.
    #[must_use]
    pub fn new(
        inner: Arc<dyn WorkerGateway>,
        spans: Arc<dyn SpanStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            inner,
            spans,
            clock,
            open: Mutex::new(HashMap::new()),
        }
    }

    async fn observe_events(&self, events: &[Event]) {
        for ev in events {
            let env = &ev.envelope;
            let (Some(turn), Some(trace), Some(span)) = (env.turn_id, env.trace_id, env.span_id)
            else {
                continue;
            };
            let fresh = {
                let mut open = lock(&self.open);
                if open.contains_key(&turn) || open.len() >= MAX_OPEN_TURNS {
                    false
                } else {
                    open.insert(turn, (trace, span));
                    true
                }
            };
            if fresh {
                let mut s = SpanRecord::start(trace, span, None, TURN_SPAN, env.timestamp);
                s.session_id = Some(env.session_id);
                s.execution_id = env.execution_id;
                s.turn_id = Some(turn);
                if let Some(r) = env.runtime_id {
                    s.attributes
                        .insert("runtime_id".into(), json!(r.to_string()));
                }
                record(self.spans.as_ref(), s).await;
            }
        }
    }
}

#[async_trait]
impl WorkerGateway for SpanRecordingGateway {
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
        let out = self.inner.publish_events(token, events, options).await?;
        self.observe_events(&out).await;
        Ok(out)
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
        let span = provider_span(&invocation);
        self.inner
            .put_provider_invocation(token, invocation, expected_status)
            .await?;
        if let Some(s) = span {
            record(self.spans.as_ref(), s).await;
        }
        Ok(())
    }

    async fn put_tool_execution(
        &self,
        token: &FencingToken,
        tool: ToolExecution,
        expected_status: Option<ToolExecutionStatus>,
    ) -> PortResult<()> {
        let span = tool_span(&tool);
        self.inner
            .put_tool_execution(token, tool, expected_status)
            .await?;
        if let Some(s) = span {
            record(self.spans.as_ref(), s).await;
        }
        Ok(())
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
        let (status, error) = match &outcome {
            TurnOutcome::Completed { .. } => (SpanStatus::Ok, None),
            TurnOutcome::Failed(e) => (SpanStatus::Error, Some(e.clone())),
            TurnOutcome::Interrupted | TurnOutcome::Cancelled => (SpanStatus::Unset, None),
        };
        let label = match &outcome {
            TurnOutcome::Completed { .. } => "completed",
            TurnOutcome::Failed(_) => "failed",
            TurnOutcome::Interrupted => "interrupted",
            TurnOutcome::Cancelled => "cancelled",
        };
        self.inner.finish_turn(token, turn, outcome).await?;
        let open = lock(&self.open).remove(turn);
        if let Some((trace, span)) = open {
            let now = self.clock.now();
            let mut s = SpanRecord::start(trace, span, None, TURN_SPAN, now);
            s.session_id = Some(token.session_id);
            s.turn_id = Some(*turn);
            s.attributes.insert("outcome".into(), json!(label));
            s.end(status, error, now);
            record(self.spans.as_ref(), s).await;
        }
        Ok(())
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

/// [`ToolHost`] decorator recording tool and approval-wait spans.
pub struct SpanRecordingToolHost {
    inner: Arc<dyn ToolHost>,
    spans: Arc<dyn SpanStore>,
    clock: Arc<dyn Clock>,
    waiting: Mutex<HashMap<ToolExecutionId, ApprovalId>>,
}

impl std::fmt::Debug for SpanRecordingToolHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpanRecordingToolHost")
            .field("inner", &self.inner)
            .finish_non_exhaustive()
    }
}

impl SpanRecordingToolHost {
    /// Wrap `inner`.
    #[must_use]
    pub fn new(inner: Arc<dyn ToolHost>, spans: Arc<dyn SpanStore>, clock: Arc<dyn Clock>) -> Self {
        Self {
            inner,
            spans,
            clock,
            waiting: Mutex::new(HashMap::new()),
        }
    }

    async fn after(
        &self,
        id: Option<ToolExecutionId>,
        tool_name: Option<&str>,
        ctx: &ToolInvocationContext,
        started: chrono::DateTime<chrono::Utc>,
        result: &Result<ToolDisposition, ToolHostError>,
    ) {
        let (Some(id), Some((trace, parent))) = (id, ctx.trace) else {
            return;
        };
        let now = self.clock.now();
        let mut s = SpanRecord::start(
            trace,
            span_id_for(id.as_uuid()),
            Some(parent),
            TOOL_SPAN,
            started,
        );
        s.session_id = Some(ctx.session_id);
        s.execution_id = ctx.execution_id;
        s.turn_id = Some(ctx.turn_id);
        s.agent_id = Some(ctx.agent_id.clone());
        s.tool_execution_id = Some(id);
        if let Some(n) = tool_name {
            s.attributes.insert("tool".into(), json!(n));
        }
        let previous = lock(&self.waiting).remove(&id);
        if let Some(aid) = previous {
            // The wait is over (whatever the outcome).
            let mut w = SpanRecord::start(
                trace,
                span_id_for(aid.as_uuid()),
                Some(s.span_id),
                APPROVAL_SPAN,
                now,
            );
            w.session_id = Some(ctx.session_id);
            w.turn_id = Some(ctx.turn_id);
            w.end(SpanStatus::Ok, None, now);
            record(self.spans.as_ref(), w).await;
        }
        match result {
            Ok(ToolDisposition::Completed(o) | ToolDisposition::Rejected(o)) => {
                let status = match o.status {
                    ToolOutcomeStatus::Succeeded => SpanStatus::Ok,
                    ToolOutcomeStatus::Cancelled => SpanStatus::Unset,
                    _ => SpanStatus::Error,
                };
                let err = (status == SpanStatus::Error).then(|| {
                    ErrorInfo::new(
                        o.error_code
                            .clone()
                            .unwrap_or_else(|| "tool.failed".to_owned()),
                        "tool invocation did not succeed",
                    )
                });
                s.attributes.insert("outcome".into(), json!(o.status));
                s.end(status, err, now);
            }
            Ok(ToolDisposition::AwaitingApproval { approval_id, .. }) => {
                lock(&self.waiting).insert(id, *approval_id);
                let mut w = SpanRecord::start(
                    trace,
                    span_id_for(approval_id.as_uuid()),
                    Some(s.span_id),
                    APPROVAL_SPAN,
                    now,
                );
                w.session_id = Some(ctx.session_id);
                w.execution_id = ctx.execution_id;
                w.turn_id = Some(ctx.turn_id);
                w.attributes
                    .insert("approval_id".into(), json!(approval_id.to_string()));
                record(self.spans.as_ref(), w).await;
            }
            Ok(ToolDisposition::NeedsIntervention { .. }) => {
                s.attributes
                    .insert("outcome".into(), json!("needs_intervention"));
                s.end(
                    SpanStatus::Error,
                    Some(ErrorInfo::new(
                        "tool.needs_intervention",
                        "the call needs a human decision",
                    )),
                    now,
                );
            }
            Err(_) => {
                s.end(
                    SpanStatus::Error,
                    Some(ErrorInfo::new("tool.host_error", "the tool host failed")),
                    now,
                );
            }
        }
        record(self.spans.as_ref(), s).await;
    }
}

#[async_trait]
impl ToolHost for SpanRecordingToolHost {
    fn definitions(&self, scope: &ToolScope) -> Vec<ToolSpec> {
        self.inner.definitions(scope)
    }

    async fn begin(
        &self,
        call: ToolCallRequest,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        let started = self.clock.now();
        let id = call.tool_execution_id;
        let name = call.tool_name.clone();
        let result = self.inner.begin(call, ctx.clone()).await;
        self.after(id, Some(&name), &ctx, started, &result).await;
        result
    }

    async fn resume(
        &self,
        tool_execution_id: ToolExecutionId,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        let started = self.clock.now();
        let result = self.inner.resume(tool_execution_id, ctx.clone()).await;
        self.after(Some(tool_execution_id), None, &ctx, started, &result)
            .await;
        result
    }
}
