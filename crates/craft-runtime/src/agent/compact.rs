//! Compaction turns (`session.compact`).
//!
//! The control plane queues a turn whose input item is a
//! [`CompactionRequest`] marker. The worker leases it like any turn (fencing,
//! cancellation and recovery are unchanged) and, instead of the agent loop,
//! runs the context engine's summarization once:
//!
//! * a summary is written as a **new** item plus a `context.compacted` event
//!   with `trigger: "manual"` and the token estimates before / after; the
//!   covered items are never touched;
//! * when there is nothing to summarize, a `context.compaction_skipped` event
//!   says why and the turn still completes;
//! * on resume, a summary already written by this turn ends it (idempotent).
//!
//! No checkpoint is taken: a compaction turn has no side effects to recover
//! beyond its one item, which is its own durable record.

use std::sync::Arc;

use craft_application::services::CompactionRequest;
use craft_domain::entities::Item;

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

    fn summary_of_this_turn(&self) -> Option<&Item> {
        self.items.iter().find(|i| {
            i.turn_id == self.assignment.turn_id && CompactionRecord::from_item(i).is_some()
        })
    }

    /// Run a compaction turn to its end.
    pub(crate) async fn run_compaction(&mut self, request: CompactionRequest) -> Flow<()> {
        if self.summary_of_this_turn().is_some() {
            tracing::info!("compaction turn resumed after its summary was written");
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
                let body = serde_json::json!({
                    "trigger": crate::context::TRIGGER_MANUAL,
                    "reason": "nothing_to_compact",
                    "message": "the conversation is too short to compact",
                    "tokens": outcome.tokens_before,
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
