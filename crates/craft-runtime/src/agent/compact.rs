//! Compaction turns (`session.compact`).
//!
//! The control plane queues a turn whose input item is a typed
//! `compaction_request` item ([`CompactionRequest`]; sessions written before
//! the typed kind hold a marked `status_update`, still understood). The worker leases it like any turn (fencing,
//! cancellation and recovery are unchanged) and, instead of the agent loop,
//! runs the context engine's summarization once:
//!
//! * a summary is written as a **new** item plus a `context.compacted` event
//!   with `trigger: "manual"` and the token estimates before / after; the
//!   covered items are never touched;
//! * when there is nothing to summarize, a durable `status_update` item with
//!   phase `compaction_skipped` records why (it survives a reopen of the
//!   session) and a `context.compaction_skipped` event announces it live; the
//!   turn still completes;
//! * on resume, a summary or skip record already written by this turn ends it
//!   (idempotent).
//!
//! No checkpoint is taken: a compaction turn has no side effects to recover
//! beyond its one item, which is its own durable record.

use std::sync::Arc;

use craft_application::services::CompactionRequest;
use craft_domain::entities::{
    Item, ItemPayload, STATUS_PHASE_COMPACTION_SKIPPED, StatusUpdatePayload,
};
use craft_domain::state::ItemStatus;

use super::stop::{Flow, Stop};
use super::turn::TurnRun;
use crate::context::{CompactionRecord, ContextError, ProviderSummarizer};

impl TurnRun<'_> {
    /// The compaction request when this turn is a compaction turn.
    pub(crate) fn compaction_request(&self) -> Option<CompactionRequest> {
        self.items
            .iter()
            .filter(|i| i.turn_id == self.assignment.turn_id)
            .find_map(CompactionRequest::from_item)
    }

    /// The outcome this turn already recorded: its summary, or its durable
    /// "skipped" record.
    fn outcome_of_this_turn(&self) -> Option<&Item> {
        self.items.iter().find(|i| {
            i.turn_id == self.assignment.turn_id
                && (CompactionRecord::from_item(i).is_some() || is_skip_record(i))
        })
    }

    /// Run a compaction turn to its end.
    pub(crate) async fn run_compaction(&mut self, request: CompactionRequest) -> Flow<()> {
        if self.outcome_of_this_turn().is_some() {
            tracing::info!("compaction turn resumed after its outcome was written");
            return Ok(());
        }
        let specs = self.tool_specs();
        let summarizer = ProviderSummarizer::new(
            Arc::clone(&self.r.provider),
            self.model.clone(),
            self.route.clone(),
            Arc::clone(&self.r.redactor),
        );
        let now = self.r.clock.now();
        let outcome = self
            .r
            .context
            .compact_now(
                &self.items,
                &specs,
                self.window,
                &summarizer,
                request.instructions.as_deref(),
                now,
                &self.cancel,
            )
            .await
            .map_err(|e| match e {
                ContextError::Cancelled => Stop::Interrupted,
                ContextError::Source(p) => Stop::from_port(&p, "context source"),
                other => Stop::failed("compaction_failed", other.to_string(), false),
            })?;
        match outcome.record {
            Some(record) => self.persist_compaction(&record).await,
            None => {
                let message = "the conversation is too short to compact";
                let now = self.io.now();
                let mut record = Item::new(
                    self.io.session_id,
                    self.io.turn_id,
                    self.io.next_ordinal,
                    ItemPayload::StatusUpdate(StatusUpdatePayload {
                        message: format!("Compaction skipped: {message}."),
                        phase: Some(STATUS_PHASE_COMPACTION_SKIPPED.to_owned()),
                    }),
                    now,
                );
                record.status = ItemStatus::Completed;
                record.completed_at = Some(now);
                let record = self.io.insert_item(record).await?;
                self.items.push(record.clone());
                let body = serde_json::json!({
                    "trigger": crate::context::TRIGGER_MANUAL,
                    "reason": "nothing_to_compact",
                    "message": message,
                    "tokens": outcome.tokens_before,
                    "item_id": record.id,
                });
                let ev = self.io.custom_event("context.compaction_skipped", body)?;
                match self.io.publish_events(vec![ev]).await {
                    Err(Stop::Fenced) => Err(Stop::Fenced),
                    Err(e) => {
                        tracing::warn!(error = ?e, "context.compaction_skipped event not published");
                        Ok(())
                    }
                    Ok(_) => Ok(()),
                }
            }
        }
    }
}

/// Whether `item` is the durable "compaction skipped" record.
pub(crate) fn is_skip_record(item: &Item) -> bool {
    matches!(
        &item.payload,
        ItemPayload::StatusUpdate(s) if s.phase.as_deref() == Some(STATUS_PHASE_COMPACTION_SKIPPED)
    )
}
