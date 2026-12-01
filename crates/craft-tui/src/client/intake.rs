//! Intake of the session stream: the one place where an SDK stream item
//! becomes a TUI [`StreamEvent`].
//!
//! Everything the transcript shows while a turn runs enters here. Today the
//! SDK delivers text deltas as durable `item.delta` events inside
//! `SessionEvent::Event`; the projection applies them
//! (`SessionView::apply_event`). The SDK is gaining an unsequenced live
//! channel (`SessionEvent::Stream(StreamUpdate)`); when it lands, wiring it is
//! one more arm in [`stream_event`] that builds a [`LiveDelta`] with
//! [`live_delta`]. The rest of the TUI is ready for it:
//! `StreamEvent::Delta` is reduced by `SessionView::apply_live_delta`, which
//! never advances the durable sequence and stays idempotent by offset.

use craft_client::SessionEvent;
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
