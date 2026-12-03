//! Live steering: user input that arrives while a turn executes, and
//! messages from other sessions or agents (WP11, `message` items) that join
//! the executing turn. Both are delivered at the same boundaries.
//!
//! `turn.steer` records the input as a durable `UserMessage` item of the
//! active turn **before** anything is delivered; the [`SteerInbox`] message is
//! only a wake-up hint. The loop therefore never trusts the message text: at a
//! safe boundary it re-reads the transcript and merges the user messages of
//! this turn that its local mirror does not know yet.
//!
//! # Safe boundaries
//!
//! * the top of every loop iteration, i.e. before the first model call and
//!   after every **completed** tool batch (calls and their results are both
//!   persisted, so the exchange is closed);
//! * the point where the model gave a final, text-only answer: the loop
//!   re-reads the transcript once even without a hint (covers a full inbox or a
//!   delivery that raced the runtime start) and, if steering input arrived,
//!   **continues** with another model call instead of completing the turn.
//!
//! Never between persisting tool calls and their results: the inbox is not
//! looked at while a batch runs. An item whose ordinal nevertheless lands
//! inside an exchange (the service allocated it while the batch ran) is
//! rendered after the exchange by the context view (`build_groups` defers user
//! messages of the same turn until the open response is closed), which also
//! covers a transcript reloaded in ordinal order after a restart.

use super::stop::Flow;
use super::turn::TurnRun;
use craft_domain::entities::ItemPayload;
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::MessageDeliveredPayload;
use craft_domain::sequence::Ordinal;
use craft_domain::state::ItemStatus;

use crate::seam::SteerMessage;

impl TurnRun<'_> {
    /// Drain the inbox without waiting. Returns whether steering input was
    /// announced. Approval hints are irrelevant here: an approval wait is
    /// resolved through the durable approval record.
    pub(crate) fn drain_inbox(&mut self) -> bool {
        let mut input = false;
        while let Some(message) = self.inbox.try_recv() {
            match message {
                SteerMessage::Input(_) => input = true,
                SteerMessage::ApprovalResolved(_) => {}
            }
        }
        input
    }

    /// Safe boundary at the top of an iteration: merge announced steering
    /// input. Returns the number of merged items.
    pub(crate) async fn absorb_steering(&mut self) -> Flow<usize> {
        if self.drain_inbox() {
            self.merge_steering().await
        } else {
            Ok(0)
        }
    }

    /// Re-read the transcript and append user messages of this turn that the
    /// mirror lacks (oldest first). A failed read is not
    /// fatal: the input is durable and the control plane starts a follow-up
    /// turn for steering a completed turn never consumed.
    pub(crate) async fn merge_steering(&mut self) -> Flow<usize> {
        self.drain_inbox();
        let session = self.io.session_id;
        let stored = match self.r.source.items(&session).await {
            Ok(items) => items,
            Err(e) => {
                tracing::warn!(error = %e, "re-reading the transcript for steering input failed");
                return Ok(0);
            }
        };
        let turn = self.io.turn_id;
        let fresh: Vec<_> = stored
            .into_iter()
            .filter(|i| {
                i.turn_id == turn
                    && matches!(
                        i.payload,
                        ItemPayload::UserMessage(_) | ItemPayload::Message(_)
                    )
                    && !self.items.iter().any(|m| m.id == i.id)
            })
            .collect();
        let n = fresh.len();
        if n == 0 {
            return Ok(0);
        }
        let max = fresh
            .iter()
            .map(|i| i.ordinal)
            .max()
            .unwrap_or(Ordinal::FIRST);
        if self.io.next_ordinal <= max {
            self.io.next_ordinal = max.next();
        }
        // Appended, not sorted in: the mirror's order is the order in which
        // the model sees items. Input recorded while the model was answering
        // has a lower ordinal than that answer but was not visible to it.
        self.items.extend(fresh);
        tracing::info!(merged = n, "steering input merged into the turn");
        Ok(n)
    }
    /// Mark every `message` item in the context as delivered, once: called
    /// after the request input was built and before the model sees it. The
    /// item gets `delivered_at` (the one change a settled item accepts) and
    /// a `message.delivered` event is published per message. A message read
    /// again after a restart is already marked and is not announced twice.
    pub(crate) async fn acknowledge_messages(&mut self) -> Flow<usize> {
        let now = self.io.now();
        let mut acked = Vec::new();
        for item in &mut self.items {
            if item.status == ItemStatus::Redacted {
                continue;
            }
            if let ItemPayload::Message(m) = &mut item.payload
                && m.delivered_at.is_none()
            {
                m.delivered_at = Some(now);
                acked.push(item.clone());
            }
        }
        if acked.is_empty() {
            return Ok(0);
        }
        let mut events = Vec::with_capacity(acked.len());
        for item in &acked {
            self.io.update_item(item).await?;
            if let ItemPayload::Message(m) = &item.payload {
                events.push(EventPayload::MessageDelivered(MessageDeliveredPayload {
                    message_id: item.id,
                    from_session_id: m.from.session_id,
                    delivered_at: now,
                }));
            }
        }
        self.io.publish(events).await?;
        tracing::info!(delivered = acked.len(), "messages delivered to the model");
        Ok(acked.len())
    }
}
