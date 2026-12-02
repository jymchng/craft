//! Intake of the session stream: the one place where an SDK stream item
//! becomes a TUI [`StreamEvent`].
//!
//! Everything the transcript shows while a turn runs enters here. Durable
//! events arrive as `SessionEvent::Event`; the projection applies them
//! (`SessionView::apply_event`). Live text arrives on the unsequenced channel
//! as `SessionEvent::Stream(StreamUpdate)` (`stream.notify`, ADR 0015): an
//! `item.delta` update becomes a [`LiveDelta`], which
//! `SessionView::apply_live_delta` reduces without advancing the durable
//! sequence and idempotently by offset. Other stream kinds (tool and process
//! output, agent progress) carry no state the transcript projects yet and are
//! dropped here; the durable completion events supersede them.

use craft_client::SessionEvent;
use craft_protocol::events::streaming::ItemDeltaPayload;
use craft_protocol::ids::ItemId;

use crate::events::{LiveDelta, StreamEvent};

/// Converts one item of the SDK's session stream. `None` for items this
/// version has no use for (they carry no state the TUI projects).
#[must_use]
pub fn stream_event(event: SessionEvent) -> Option<StreamEvent> {
    Some(match event {
        SessionEvent::Event(envelope) => StreamEvent::Event(Box::new(envelope)),
        SessionEvent::Live { head_sequence } => StreamEvent::Live { head_sequence },
        SessionEvent::Reconnecting { attempt, cause } => {
            StreamEvent::Reconnecting { attempt, cause }
        }
        SessionEvent::Reconnected { resumed_after } => StreamEvent::Reconnected { resumed_after },
        SessionEvent::Resynced { snapshot, .. } => StreamEvent::Resynced(snapshot),
        SessionEvent::Stream(update) if update.kind == "item.delta" => {
            // A malformed payload is skipped: live text is best effort and the
            // durable `item.completed` carries the final content.
            let delta: ItemDeltaPayload = serde_json::from_value(update.payload).ok()?;
            live_delta(delta.item_id, &delta.field, delta.offset, &delta.delta)
        }
        _ => return None,
    })
}

/// A live text delta for the projection. This is what an unsequenced stream
/// update maps to.
#[must_use]
pub fn live_delta(item_id: ItemId, field: &str, offset: u64, delta: &str) -> StreamEvent {
    StreamEvent::Delta(LiveDelta {
        item_id,
        field: field.to_owned(),
        offset,
        delta: delta.to_owned(),
    })
}
