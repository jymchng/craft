//! Streaming text helper: assembles `item.delta` events into item text.
//!
//! A thin layer over the protocol's [`TextAccumulator`] (idempotent delta
//! application by byte offset) that follows the rules of `docs/api/events.md`,
//! "Streaming: partial versus final content":
//!
//! * `item.delta` carries **partial** text at a byte `offset`; duplicates are
//!   ignored, overlaps contribute only their new suffix, an offset beyond the
//!   accumulated length is a gap;
//! * `item.completed` carries the **final** item and replaces whatever was
//!   accumulated;
//! * `item.failed` / `item.cancelled` end the stream without final content, so
//!   the partial text is kept but marked incomplete.
//!
//! A client without the `streaming` capability, a late joiner, or a client
//! resumed after [`SessionEvent::Resynced`](crate::SessionEvent::Resynced)
//! loses nothing: `item.completed` alone is enough.
//!
//! ```
//! use craft_client::ItemTextTracker;
//! use craft_protocol::events::EventEnvelope;
//!
//! fn event(sequence: u64, event_type: &str, payload: serde_json::Value) -> EventEnvelope {
//!     serde_json::from_value(serde_json::json!({
//!         "event_id": format!("evt_{sequence}"), "event_type": event_type,
//!         "sequence": sequence, "session_id": "ses_1", "timestamp": "2026-12-01T10:00:00Z",
//!         "correlation_id": "cor-1", "payload": payload,
//!     })).unwrap()
//! }
//!
//! let mut tracker = ItemTextTracker::default();
//! tracker.apply(&event(1, "item.delta", serde_json::json!({"item_id": "itm_1", "offset": 0, "delta": "Hel"})));
//! tracker.apply(&event(2, "item.delta", serde_json::json!({"item_id": "itm_1", "offset": 3, "delta": "lo"})));
//! // A redelivered delta changes nothing.
//! tracker.apply(&event(2, "item.delta", serde_json::json!({"item_id": "itm_1", "offset": 3, "delta": "lo"})));
//! let id = "itm_1".parse().unwrap();
//! assert_eq!(tracker.text(&id), Some("Hello"));
//! ```

use std::collections::HashMap;

use craft_protocol::events::streaming::ApplyOutcome;
use craft_protocol::events::{EventEnvelope, ItemDeltaPayload, ItemEventPayload, event_types};
use craft_protocol::ids::ItemId;

pub use craft_protocol::events::streaming::TextAccumulator;

/// How far an item's text has progressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TextState {
    /// Deltas are still arriving.
    Streaming,
    /// `item.completed` replaced the text with the final content.
    Complete,
    /// The item failed or was cancelled; the text is partial.
    Incomplete,
    /// A delta skipped bytes (or split a UTF-8 character): refetch the item
    /// (`item.get`) or wait for `item.completed`.
    NeedsRefetch,
}

#[derive(Debug, Default)]
struct Entry {
    text: TextAccumulator,
    state: Option<TextState>,
}

/// Tracks the streamed text of many items.
#[derive(Debug, Default)]
pub struct ItemTextTracker {
    items: HashMap<ItemId, Entry>,
}

impl ItemTextTracker {
    /// Applies one event. Returns the id of the item whose text or state
    /// changed; events of other types, duplicates and unparsable payloads
    /// return `None`.
    pub fn apply(&mut self, event: &EventEnvelope) -> Option<ItemId> {
        match event.event_type.as_str() {
            event_types::ITEM_DELTA => {
                let delta: ItemDeltaPayload = serde_json::from_value(event.payload.clone()).ok()?;
                if delta.field != "text" {
                    return None;
                }
                let entry = self.items.entry(delta.item_id.clone()).or_default();
                if matches!(entry.state, Some(TextState::Complete)) {
                    return None;
                }
                match entry.text.apply(delta.offset, &delta.delta) {
                    ApplyOutcome::Applied => {
                        entry.state = Some(TextState::Streaming);
                        Some(delta.item_id)
                    }
                    ApplyOutcome::Duplicate => None,
                    ApplyOutcome::Gap { .. } => {
                        entry.state = Some(TextState::NeedsRefetch);
                        Some(delta.item_id)
                    }
                }
            }
            event_types::ITEM_COMPLETED => {
                let payload: ItemEventPayload =
                    serde_json::from_value(event.payload.clone()).ok()?;
                let id = payload.item.id.clone();
                let entry = self.items.entry(id.clone()).or_default();
                if let Some(text) = payload.item.payload.get("text").and_then(|t| t.as_str()) {
                    entry.text.finish_with(text);
                }
                entry.state = Some(TextState::Complete);
                Some(id)
            }
            event_types::ITEM_FAILED | event_types::ITEM_CANCELLED => {
                let payload: ItemEventPayload =
                    serde_json::from_value(event.payload.clone()).ok()?;
                let id = payload.item.id.clone();
                let entry = self.items.entry(id.clone()).or_default();
                if !matches!(entry.state, Some(TextState::Complete)) {
                    entry.state = Some(TextState::Incomplete);
                }
                Some(id)
            }
            _ => None,
        }
    }

    /// The text accumulated so far for `id`.
    #[must_use]
    pub fn text(&self, id: &ItemId) -> Option<&str> {
        self.items.get(id).map(|entry| entry.text.text())
    }

    /// The progress of `id`.
    #[must_use]
    pub fn state(&self, id: &ItemId) -> Option<TextState> {
        self.items.get(id).and_then(|entry| entry.state)
    }

    /// Forgets an item (for example once rendered).
    pub fn remove(&mut self, id: &ItemId) {
        self.items.remove(id);
    }

    /// Number of tracked items.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// True when nothing is tracked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}
