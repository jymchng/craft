//! Persisting one assistant message while it streams.
//!
//! One row per item (PRD 01 §11.3, ADR 0010):
//!
//! 1. the item is created once (`item.created`, `item.started`,
//!    `message.created`);
//! 2. text is **coalesced** into batches by size and time and published as
//!    ephemeral `item.delta` events (never one event per token);
//! 3. under the session's [`PartialStreamPolicy`] a snapshot of the partial
//!    text is persisted (`put_item` + `message.updated`), again never per
//!    token;
//! 4. completion persists the final text (`item.completed`,
//!    `message.finalized`); interruption persists the partial text with status
//!    `Interrupted`; failure keeps it with status `Failed`.

use std::time::Duration;

use craft_domain::entities::{
    AssistantMessage, ErrorInfo, Item, ItemPayload, StreamingText, TranscriptEntryKind,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{
    ItemCancelledPayload, ItemCompletedPayload, ItemCreatedPayload, ItemDeltaPayload,
    ItemFailedPayload, ItemRefPayload, MessageCreatedPayload, MessageFinalizedPayload,
    MessageUpdatedPayload,
};
use tokio::time::Instant;

use super::stop::{Flow, Stop};
use super::turn::TurnRun;

/// A streaming assistant message being persisted.
#[derive(Debug)]
pub(crate) struct AssistantStream {
    item: Item,
    /// Text received since the last flush (already redacted).
    pending: String,
    /// When the oldest pending character arrived.
    pending_since: Option<Instant>,
    /// Everything received so far (redacted).
    full: String,
    /// Index of the last published delta batch.
    delta_index: u64,
    chars_since_snapshot: u64,
    last_snapshot: Instant,
}

impl AssistantStream {
    /// When the pending text must be flushed at the latest.
    pub(crate) fn flush_deadline(&self, max_interval: Duration) -> Option<Instant> {
        self.pending_since.map(|t| t + max_interval)
    }
}

impl TurnRun<'_> {
    /// Create the item and announce it.
    pub(crate) async fn assistant_begin(&mut self) -> Flow<AssistantStream> {
        let now = self.io.now();
        let payload = ItemPayload::AssistantMessage(AssistantMessage {
            content: StreamingText::partial(),
            model: Some(self.model.clone()),
        });
        let mut item = Item::new(
            self.io.session_id,
            self.io.turn_id,
            self.io.next_ordinal,
            payload,
            now,
        )
        .with_execution(self.io.execution_id);
        item.start()
            .map_err(|e| Stop::failed("internal_error", e.to_string(), false))?;
        let item = self.io.insert_item(item).await?;
        self.io
            .publish(vec![
                EventPayload::ItemCreated(ItemCreatedPayload {
                    item_id: item.id,
                    ordinal: item.ordinal,
                    kind: item.kind(),
                    payload: item.payload.clone(),
                }),
                EventPayload::ItemStarted(ItemRefPayload { item_id: item.id }),
                EventPayload::MessageCreated(MessageCreatedPayload {
                    message_id: item.id,
                    kind: item.kind(),
                    entry_kind: TranscriptEntryKind::AssistantMessage,
                    turn_id: self.io.turn_id,
                    execution_id: Some(self.io.execution_id),
                    agent_id: Some(self.profile.id.clone()),
                }),
            ])
            .await?;
        self.items.push(item.clone());
        Ok(AssistantStream {
            item,
            pending: String::new(),
            pending_since: None,
            full: String::new(),
            delta_index: 0,
            chars_since_snapshot: 0,
            last_snapshot: Instant::now(),
        })
    }

    /// Buffer text; flushes when the size threshold is reached.
    pub(crate) async fn assistant_push(&mut self, s: &mut AssistantStream, text: &str) -> Flow<()> {
        let clean = self.r.redactor.redact_str(text);
        if s.pending.is_empty() {
            s.pending_since = Some(Instant::now());
        }
        s.pending.push_str(&clean);
        s.full.push_str(&clean);
        if s.pending.chars().count() >= self.r.config.flush.max_chars {
            self.assistant_flush(s).await?;
        }
        Ok(())
    }

    /// Publish the buffered text as one delta batch and snapshot if due.
    pub(crate) async fn assistant_flush(&mut self, s: &mut AssistantStream) -> Flow<()> {
        if s.pending.is_empty() {
            return Ok(());
        }
        let text = std::mem::take(&mut s.pending);
        s.pending_since = None;
        s.delta_index += 1;
        s.item
            .apply_delta(s.delta_index, &text)
            .map_err(|e| Stop::failed("internal_error", e.to_string(), false))?;
        let chars = u64::try_from(text.chars().count()).unwrap_or(u64::MAX);
        s.chars_since_snapshot = s.chars_since_snapshot.saturating_add(chars);
        let mut events = vec![EventPayload::ItemDelta(ItemDeltaPayload {
            item_id: s.item.id,
            delta_index: s.delta_index,
            text,
        })];
        let elapsed_ms = u64::try_from(s.last_snapshot.elapsed().as_millis()).unwrap_or(u64::MAX);
        if self
            .session
            .partial_stream_policy
            .snapshot_due(s.chars_since_snapshot, elapsed_ms)
        {
            self.io.update_item(&s.item).await?;
            events.push(EventPayload::MessageUpdated(MessageUpdatedPayload {
                message_id: s.item.id,
                through_delta_index: s.delta_index,
                chars: u64::try_from(
                    s.item
                        .payload
                        .streaming_text()
                        .map_or(0, |t| t.text().len()),
                )
                .unwrap_or(u64::MAX),
            }));
            s.chars_since_snapshot = 0;
            s.last_snapshot = Instant::now();
        }
        self.io.publish(events).await?;
        self.mirror(&s.item);
        Ok(())
    }

    /// Finalize with the authoritative text.
    pub(crate) async fn assistant_complete(
        &mut self,
        mut s: AssistantStream,
        final_text: &str,
    ) -> Flow<Item> {
        // Publish whatever is still buffered so the delta events reproduce the
        // text before the finalizing event (replays stay coherent).
        self.assistant_flush(&mut s).await?;
        let clean = self.r.redactor.redact_str(final_text).into_owned();
        let now = self.io.now();
        s.item
            .complete(Some(clean), now)
            .map_err(|e| Stop::failed("internal_error", e.to_string(), false))?;
        self.io.update_item(&s.item).await?;
        self.io
            .publish(vec![
                EventPayload::ItemCompleted(ItemCompletedPayload {
                    item_id: s.item.id,
                    payload: s.item.payload.clone(),
                }),
                EventPayload::MessageFinalized(MessageFinalizedPayload {
                    message_id: s.item.id,
                    content_artifact: None,
                }),
            ])
            .await?;
        self.mirror(&s.item);
        Ok(s.item)
    }

    /// Persist what streamed so far with status `Interrupted`.
    ///
    /// Under [`PartialStreamPolicy::FinalizeOnly`] unflushed text is not
    /// persisted (the policy says partial content is not kept); the item still
    /// reaches a settled state.
    pub(crate) async fn assistant_interrupt(
        &mut self,
        mut s: AssistantStream,
        reason: &str,
    ) -> Flow<()> {
        if self
            .session
            .partial_stream_policy
            .persists_on_interruption()
        {
            // Best effort: a failed flush must not hide the interruption, but
            // a fence must propagate.
            if let Err(Stop::Fenced) = self.assistant_flush(&mut s).await {
                return Err(Stop::Fenced);
            }
        }
        let now = self.io.now();
        s.item
            .interrupt(now)
            .map_err(|e| Stop::failed("internal_error", e.to_string(), false))?;
        self.io.update_item(&s.item).await?;
        self.io
            .publish(vec![EventPayload::ItemCancelled(ItemCancelledPayload {
                item_id: s.item.id,
                reason: Some(reason.to_owned()),
            })])
            .await?;
        self.mirror(&s.item);
        Ok(())
    }

    /// Persist what streamed so far with status `Failed`.
    pub(crate) async fn assistant_fail(
        &mut self,
        mut s: AssistantStream,
        error: ErrorInfo,
    ) -> Flow<()> {
        if self
            .session
            .partial_stream_policy
            .persists_on_interruption()
            && let Err(Stop::Fenced) = self.assistant_flush(&mut s).await
        {
            return Err(Stop::Fenced);
        }
        let now = self.io.now();
        s.item
            .fail(now)
            .map_err(|e| Stop::failed("internal_error", e.to_string(), false))?;
        self.io.update_item(&s.item).await?;
        self.io
            .publish(vec![EventPayload::ItemFailed(ItemFailedPayload {
                item_id: s.item.id,
                error,
            })])
            .await?;
        self.mirror(&s.item);
        Ok(())
    }

    /// Persist a complete (non-streamed) assistant message in one step.
    pub(crate) async fn assistant_whole(&mut self, text: &str) -> Flow<Item> {
        let s = self.assistant_begin().await?;
        self.assistant_complete(s, text).await
    }

    /// Keep the local transcript mirror in step with what was persisted.
    pub(crate) fn mirror(&mut self, item: &Item) {
        if let Some(slot) = self.items.iter_mut().rev().find(|i| i.id == item.id) {
            *slot = item.clone();
        } else {
            self.items.push(item.clone());
        }
    }
}
