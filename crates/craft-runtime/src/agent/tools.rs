//! Tool calls: persisting them, running a batch, feeding results back.
//!
//! Rules (PRD 01 §13.2, `docs/architecture/tool-execution.md`):
//!
//! * The assistant message and **one `ToolCall` item per call are durable
//!   before any tool runs**, each with a preallocated [`ToolExecutionId`], so
//!   a crash between "call persisted" and "tool started" is recoverable and
//!   `ToolHost::begin` is idempotent per id.
//! * Calls of one response run concurrently (bounded); results are appended to
//!   the transcript **in call order** (a result is only appended once every
//!   earlier call has one). The batch keeps driving the calls still running
//!   while it appends results: a call suspended inside a store transaction
//!   (the SQLite store has a single writer connection) must make progress, or
//!   the append waiting for that writer would never finish.
//! * `AwaitingApproval` parks the turn: the waiting state lives in the tool
//!   host's durable record, the runner checkpoints and returns
//!   `TurnEnd::AwaitingApproval`. `NeedsIntervention` stops the turn; a call is
//!   **never** re-executed by the loop.
//! * Tool output is untrusted data: it is stored as a `ToolResult` item and
//!   rendered only as a tool-result message. It cannot change the tool list or
//!   any permission, because neither is derived from model-visible text.

use std::collections::VecDeque;
use std::sync::Arc;

use craft_application::ports::{
    ToolCallRequest, ToolContent, ToolDisposition, ToolHostError, ToolInvocationContext,
    ToolOutcome, ToolOutcomeStatus, ToolPrincipal, ToolSpec, ToolWorkspace,
};
use craft_domain::entities::{ItemPayload, ToolCallPayload, ToolResultPayload};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{ItemCompletedPayload, ItemCreatedPayload};
use craft_domain::ids::{ApprovalId, ItemId, ToolExecutionId};
use craft_domain::state::ItemStatus;
use craft_observability::metrics::catalog;
use futures::StreamExt;
use serde_json::Value;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use super::model::ParsedCall;
use super::stop::{Flow, Stop};
use super::turn::{TurnRun, forced_deadline};
use crate::context::{ToolDirectory, call_id_for};

/// A persisted call waiting to run (or to be resumed).
#[derive(Debug, Clone)]
pub(crate) struct PendingCall {
    pub index: usize,
    pub id: ToolExecutionId,
    pub item_id: ItemId,
    /// Model-facing tool name.
    pub name: String,
    /// Arguments exactly as the model wrote them (for the host; the transcript
    /// holds a redacted copy).
    pub arguments: Value,
    /// Whether the tool is in the set offered this turn.
    pub offered: bool,
    /// `true`: call `begin`. `false`: a record may already exist, `resume`.
    pub fresh: bool,
}

#[derive(Debug)]
enum Slot {
    Pending,
    Done(ToolOutcome),
    Awaiting(ApprovalId),
    Intervention(String),
}

/// Cut `text` to `max_chars` characters, marking the cut.
fn cut_chars(text: &str, max_chars: usize) -> (String, bool) {
    if text.chars().count() <= max_chars {
        return (text.to_owned(), false);
    }
    let head: String = text.chars().take(max_chars).collect();
    (format!("{head}\n[output cut by the agent runtime]"), true)
}

impl TurnRun<'_> {
    /// Persist one `ToolCall` item per call (durable before anything runs).
    pub(crate) async fn persist_calls(
        &mut self,
        calls: Vec<ParsedCall>,
        specs: &[ToolSpec],
    ) -> Flow<Vec<PendingCall>> {
        if calls.len() > self.r.config.max_tool_calls_per_response {
            return Err(Stop::failed(
                "too_many_tool_calls",
                format!(
                    "the model requested {} tool calls in one response (limit {})",
                    calls.len(),
                    self.r.config.max_tool_calls_per_response
                ),
                false,
            ));
        }
        let dir = ToolDirectory::from_specs(specs);
        let mut pending = Vec::with_capacity(calls.len());
        let mut events = Vec::with_capacity(calls.len() * 2);
        for (index, call) in calls.into_iter().enumerate() {
            let id = ToolExecutionId::new();
            let tool_id = dir
                .id_for(&call.name)
                .map_err(|e| Stop::failed("internal_error", e.to_string(), false))?;
            let offered = specs.iter().any(|s| s.name == call.name);
            let payload = ItemPayload::ToolCall(ToolCallPayload {
                tool_execution_id: id,
                tool_id,
                arguments: self.r.redactor.redact_value(&call.arguments),
            });
            let item = self
                .io
                .insert_payload(payload, ItemStatus::Completed)
                .await?;
            events.push(EventPayload::ItemCreated(ItemCreatedPayload {
                item_id: item.id,
                ordinal: item.ordinal,
                kind: item.kind(),
                payload: item.payload.clone(),
            }));
            events.push(EventPayload::ItemCompleted(ItemCompletedPayload {
                item_id: item.id,
                payload: item.payload.clone(),
            }));
            pending.push(PendingCall {
                index,
                id,
                item_id: item.id,
                name: call.name,
                arguments: call.arguments,
                offered,
                fresh: true,
            });
            self.items.push(item);
        }
        self.io.publish(events).await?;
        Ok(pending)
    }

    fn tool_ctx(&self, cancel: &CancellationToken) -> ToolInvocationContext {
        let ws = &self.assignment.workspace;
        ToolInvocationContext {
            session_id: self.io.session_id,
            project_id: self.session.project_id,
            turn_id: self.io.turn_id,
            runtime_id: self.io.token.runtime_id,
            execution_id: Some(self.io.execution_id),
            agent_id: self.profile.id.clone(),
            workspace: ToolWorkspace {
                id: ws.workspace_id,
                root: ws.root.to_string_lossy().into_owned(),
                executor_id: Some(ws.executor_id),
            },
            principal: ToolPrincipal {
                actor: self.session.actor,
                approval_rule: self.session.approval_rule.clone(),
                approval_ttl: chrono::Duration::seconds(self.session.approval_ttl_secs),
                fencing: Some(self.io.token),
            },
            cancel: cancel.clone(),
            correlation_id: self.io.correlation_id,
            causation_id: Some(self.io.causation_id),
            trace: Some((self.io.trace_id, self.io.span_id)),
        }
    }

    /// Run a batch of persisted calls and append their results in call order.
    ///
    /// Returns `Ok(())` when every call has a result in the transcript;
    /// otherwise a [`Stop`] telling why the turn cannot continue.
    pub(crate) async fn run_tool_batch(
        &mut self,
        pending: Vec<PendingCall>,
        _specs: &[ToolSpec],
    ) -> Flow<()> {
        self.check_cancelled()?;
        let grace = self.r.config.cancel_grace;
        let batch_cancel = self.cancel.child_token();
        let mut slots: Vec<Slot> = pending.iter().map(|_| Slot::Pending).collect();

        let host = Arc::clone(&self.r.tools);
        let mut futs = Vec::new();
        for p in &pending {
            if !p.offered && p.fresh {
                // Not offered this turn: the host is never asked. The model
                // gets an error result and the allow-list stays authoritative.
                let outcome = ToolOutcome::text(
                    ToolOutcomeStatus::Denied,
                    format!("tool `{}` is not available to this agent", p.name),
                )
                .with_code("tool.not_available");
                slots[p.index] = Slot::Done(outcome);
                continue;
            }
            let host = Arc::clone(&host);
            let ctx = self.tool_ctx(&batch_cancel);
            let p = p.clone();
            let span = tracing::info_span!(
                "tool.call",
                tool = %p.name,
                tool_execution_id = %p.id,
                correlation_id = %self.io.correlation_id,
            );
            futs.push(
                async move {
                    let request = ToolCallRequest {
                        call_id: call_id_for(&p.id),
                        tool_name: p.name.clone(),
                        arguments: p.arguments.clone(),
                        tool_execution_id: Some(p.id),
                        item_id: Some(p.item_id),
                    };
                    let result = if p.fresh {
                        host.begin(request, ctx).await
                    } else {
                        match host.resume(p.id, ctx.clone()).await {
                            // The call item exists but the host never saw the
                            // call: nothing ran, so starting it is safe.
                            Err(ToolHostError::NotFound(_)) => {
                                if p.arguments
                                    .to_string()
                                    .contains(craft_observability::REDACTED)
                                {
                                    Ok(ToolDisposition::Rejected(
                                        ToolOutcome::text(
                                            ToolOutcomeStatus::Failed,
                                            "the call's arguments were not preserved across the \
                                         restart and cannot be re-run safely",
                                        )
                                        .with_code("tool.arguments_unavailable"),
                                    ))
                                } else {
                                    host.begin(request, ctx).await
                                }
                            }
                            other => other,
                        }
                    };
                    (p.index, p.name, result)
                }
                .instrument(span),
            );
        }

        let mut stream =
            futures::stream::iter(futs).buffer_unordered(self.r.config.max_parallel_tools.max(1));
        let batch_deadline = Instant::now() + self.r.config.tool_batch_timeout;
        let mut timed_out = false;
        let mut forced_out = false;
        let mut next_flush = 0usize;
        // Results that never needed the host (not offered) are ready now.
        self.flush_results(&pending, &mut slots, &mut next_flush)
            .await?;

        // Results that arrived while earlier results were being appended.
        let mut ready = VecDeque::new();
        let mut stream_done = false;
        loop {
            let next = if let Some(r) = ready.pop_front() {
                Some(r)
            } else if stream_done {
                None
            } else {
                tokio::select! {
                    biased;
                    () = forced_deadline(&batch_cancel, grace) => {
                        forced_out = true;
                        break;
                    }
                    () = tokio::time::sleep_until(batch_deadline), if !timed_out => {
                        timed_out = true;
                        batch_cancel.cancel();
                        continue;
                    }
                    r = stream.next() => r,
                }
            };
            let Some((index, tool_name, result)) = next else {
                break;
            };
            self.r
                .count(&catalog::TOOL_INVOCATIONS_TOTAL, &[tool_name.as_str()]);
            match result {
                Ok(ToolDisposition::Completed(o) | ToolDisposition::Rejected(o)) => {
                    if o.is_error {
                        self.r
                            .count(&catalog::TOOL_FAILURES_TOTAL, &[tool_name.as_str()]);
                    }
                    slots[index] = Slot::Done(o);
                }
                Ok(ToolDisposition::AwaitingApproval { approval_id, .. }) => {
                    slots[index] = Slot::Awaiting(approval_id);
                }
                Ok(ToolDisposition::NeedsIntervention { reason, .. }) => {
                    slots[index] = Slot::Intervention(reason);
                }
                Err(e) => {
                    // The call's state is unknown to us: never assume it ran
                    // or did not run. The supervisor may re-run the turn; the
                    // host's resume() is idempotent.
                    return Err(Stop::failed(
                        "tool_host_error",
                        self.r.redactor.redact_str(&e.to_string()).into_owned(),
                        true,
                    ));
                }
            }
            // Append what is in order now, and keep driving the calls still
            // running meanwhile: one of them may hold the store's writer in a
            // transaction, and the append needs that writer. Their results
            // are queued and handled next, in arrival order.
            let flush = self.flush_results(&pending, &mut slots, &mut next_flush);
            tokio::pin!(flush);
            loop {
                tokio::select! {
                    biased;
                    r = &mut flush => {
                        r?;
                        break;
                    }
                    r = stream.next(), if !stream_done => match r {
                        Some(r) => ready.push_back(r),
                        None => stream_done = true,
                    },
                }
            }
        }
        drop(stream);

        if forced_out {
            return if timed_out {
                Err(Stop::NeedsIntervention(
                    "a tool batch exceeded its time limit and did not stop when cancelled; \
                     its side effects are unknown"
                        .to_owned(),
                ))
            } else {
                Err(Stop::Interrupted)
            };
        }
        if let Some(reason) = slots.iter().find_map(|s| match s {
            Slot::Intervention(r) => Some(r.clone()),
            _ => None,
        }) {
            return Err(Stop::NeedsIntervention(reason));
        }
        if let Some((i, approval)) = slots.iter().enumerate().find_map(|(i, s)| match s {
            Slot::Awaiting(a) => Some((i, *a)),
            _ => None,
        }) {
            self.checkpoint_awaiting_approval(&pending[i], approval)
                .await?;
            return Err(Stop::AwaitingApproval(approval));
        }
        if timed_out {
            return Err(Stop::NeedsIntervention(
                "a tool batch exceeded its time limit".to_owned(),
            ));
        }
        self.check_cancelled()?;
        Ok(())
    }

    /// Append results for the contiguous prefix of finished calls.
    async fn flush_results(
        &mut self,
        pending: &[PendingCall],
        slots: &mut [Slot],
        next: &mut usize,
    ) -> Flow<()> {
        while *next < pending.len() {
            let Slot::Done(outcome) = &slots[*next] else {
                break;
            };
            let call = &pending[*next];
            let (clean, cut) = {
                let redacted = self.r.redactor.redact_str(&outcome.model_text);
                cut_chars(&redacted, self.r.config.tool_result_max_chars)
            };
            let artifact_id = outcome.content.iter().find_map(|c| match c {
                ToolContent::ArtifactRef { artifact, .. } => Some(artifact.artifact_id),
                _ => None,
            });
            let payload = ItemPayload::ToolResult(ToolResultPayload {
                tool_execution_id: call.id,
                output: clean,
                is_error: outcome.is_error,
                truncated: outcome.truncated || cut,
                artifact_id,
            });
            let item = self
                .io
                .insert_payload(payload, ItemStatus::Completed)
                .await?;
            self.io
                .publish(vec![
                    EventPayload::ItemCreated(ItemCreatedPayload {
                        item_id: item.id,
                        ordinal: item.ordinal,
                        kind: item.kind(),
                        payload: item.payload.clone(),
                    }),
                    EventPayload::ItemCompleted(ItemCompletedPayload {
                        item_id: item.id,
                        payload: item.payload.clone(),
                    }),
                ])
                .await?;
            if outcome.status == ToolOutcomeStatus::Succeeded {
                for path in &outcome.touched_paths {
                    self.touched.push(super::instructions::Touched {
                        path: path.clone(),
                        tool: call.name.clone(),
                        ordinal: item.ordinal.get(),
                    });
                }
            }
            self.items.push(item);
            *next += 1;
            self.checkpoint_after_tool().await?;
        }
        Ok(())
    }
}
