//! Resuming a turn after a restart or an approval wait (PRD 01 §7.4).
//!
//! The runner rebuilds its state from the durable transcript and the tool
//! host's records, never from memory:
//!
//! | Found | Action |
//! |---|---|
//! | assistant item `Created`/`InProgress` | mark `Interrupted` (partial text kept); streaming responses are not resumable, a **new** request follows |
//! | provider attempt not terminal | close it as failed (`provider.interrupted`); the new request is its retry (separate attempt record) |
//! | `ToolCall` item without `ToolResult` | `ToolHost::resume(id)`: a completed call returns its stored outcome (never run twice), an interrupted side-effecting call is `NeedsIntervention`, a pending approval is `AwaitingApproval` again; if the host never saw the call, it is started |
//! | last item is a completed assistant message | the turn is finished |
//! | last item is a user message or a tool result | continue with a model request |

use craft_domain::entities::{ErrorInfo, ItemKind, ProviderUsage};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{ItemCancelledPayload, ProviderInvocationFailedPayload};
use craft_domain::ids::ToolExecutionId;
use craft_domain::state::{ItemStatus, ProviderInvocationStatus};
use std::collections::BTreeSet;

use super::stop::{Flow, Stop};
use super::tools::PendingCall;
use super::turn::TurnRun;
use crate::context::ToolDirectory;

impl TurnRun<'_> {
    /// Returns `Some(())` when the turn turned out to be finished already.
    pub(crate) async fn recover(&mut self) -> Flow<Option<()>> {
        self.interrupt_partial_items().await?;
        let last_completed_finish = self.close_in_flight_attempts().await?;

        let pending = self.pending_calls();
        if !pending.is_empty() {
            let specs = self.tool_specs();
            self.run_tool_batch(pending, &specs).await?;
            self.checkpoint_after_permission_resolution().await?;
            return Ok(None);
        }

        // Nothing pending: where did the transcript stop?
        let last = self
            .items
            .iter()
            .filter(|i| {
                i.status == ItemStatus::Completed
                    && matches!(
                        i.kind(),
                        ItemKind::UserMessage
                            | ItemKind::AssistantMessage
                            | ItemKind::ToolCall
                            | ItemKind::ToolResult
                    )
            })
            .max_by_key(|i| i.ordinal);
        if let Some(last) = last
            && last.kind() == ItemKind::AssistantMessage
            && last.turn_id == self.io.turn_id
            && !last_completed_finish
        {
            self.checkpoint_after_turn().await?;
            return Ok(Some(()));
        }
        Ok(None)
    }

    async fn interrupt_partial_items(&mut self) -> Flow<()> {
        let partial: Vec<_> = self
            .items
            .iter()
            .filter(|i| {
                i.turn_id == self.io.turn_id
                    && matches!(i.status, ItemStatus::Created | ItemStatus::InProgress)
                    && i.kind().is_streamable()
            })
            .cloned()
            .collect();
        for mut item in partial {
            let now = self.io.now();
            item.interrupt(now)
                .map_err(|e| Stop::failed("internal_error", e.to_string(), false))?;
            self.io.update_item(&item).await?;
            self.io
                .publish(vec![EventPayload::ItemCancelled(ItemCancelledPayload {
                    item_id: item.id,
                    reason: Some("interrupted by a runtime restart".to_owned()),
                })])
                .await?;
            self.mirror(&item);
        }
        Ok(())
    }

    /// Close attempts that never reached a terminal status. Returns whether
    /// the last *completed* attempt asked for tool calls that were never
    /// persisted (so the turn is not finished even though the last item is an
    /// assistant message).
    async fn close_in_flight_attempts(&mut self) -> Flow<bool> {
        let attempts = self
            .r
            .source
            .provider_invocations(&self.io.session_id, &self.io.turn_id)
            .await
            .map_err(|e| Stop::from_port(&e, "reading provider attempts"))?;
        let mut last_closed = None;
        for mut inv in attempts.iter().filter(|a| !a.status.is_terminal()).cloned() {
            let previous = inv.status;
            let info = ErrorInfo::new(
                "provider.interrupted",
                "the runtime stopped while this request was in flight; its outcome is unknown",
            )
            .retryable();
            let now = self.io.now();
            inv.fail(info.clone(), None, ProviderUsage::default(), now)
                .map_err(|e| Stop::failed("internal_error", e.to_string(), false))?;
            self.io.put_invocation(&inv, Some(previous)).await?;
            self.io
                .publish(vec![EventPayload::ProviderInvocationFailed(
                    ProviderInvocationFailedPayload {
                        invocation_id: inv.id,
                        error: info,
                        http_status: None,
                        attempt: inv.attempt,
                    },
                )])
                .await?;
            last_closed = Some(inv);
        }
        self.interrupted_attempt = last_closed;
        let last_attempt = attempts.last();
        Ok(last_attempt.is_some_and(|a| {
            a.status == ProviderInvocationStatus::Completed
                && a.finish_reason == Some(craft_domain::entities::FinishReason::ToolCalls)
        }))
    }

    /// `ToolCall` items of this turn that have no `ToolResult` yet, in order.
    fn pending_calls(&self) -> Vec<PendingCall> {
        let answered: BTreeSet<ToolExecutionId> = self
            .items
            .iter()
            .filter_map(|i| match &i.payload {
                craft_domain::entities::ItemPayload::ToolResult(r) => Some(r.tool_execution_id),
                _ => None,
            })
            .collect();
        let dir = ToolDirectory::from_specs(&self.tool_specs());
        let mut out = Vec::new();
        for item in self.items.iter().filter(|i| i.turn_id == self.io.turn_id) {
            if let craft_domain::entities::ItemPayload::ToolCall(c) = &item.payload
                && !answered.contains(&c.tool_execution_id)
            {
                out.push(PendingCall {
                    index: out.len(),
                    id: c.tool_execution_id,
                    item_id: item.id,
                    name: dir.name_for(&c.tool_id),
                    arguments: c.arguments.clone(),
                    offered: true,
                    fresh: false,
                });
            }
        }
        out
    }
}
