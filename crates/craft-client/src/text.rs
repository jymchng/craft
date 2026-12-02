//! Streaming text helper: assembles an item's text from durable snapshots
//! and live deltas.
//!
//! A thin layer over the protocol's [`TextAccumulator`] (idempotent delta
//! application by byte offset) that follows the rules of `docs/api/events.md`,
//! "Ephemeral stream updates" and "Streaming: partial versus final content".
//!
//! # Sources, in order of authority
//!
//! 1. `item.completed` (durable) carries the **final** content and replaces
//!    whatever was accumulated. `item.failed` / `item.cancelled` end the
//!    stream without final content: the partial text is kept, marked
//!    incomplete.
//! 2. A **durable snapshot** of an in-progress item: an `item.updated` event,
//!    or the item fetched with `item.get` and handed to
//!    [`ItemTextTracker::apply_item`] / [`ItemTextTracker::apply_snapshot`].
//! 3. **Live deltas**: [`SessionEvent::Stream`] updates of kind `item.delta`
//!    ([`ItemTextTracker::apply_stream`]). Best effort; they may be lost.
//!
//! # How snapshots and deltas combine
//!
//! Every delta carries the byte `offset` at which it applies, so:
//!
//! * a delta that starts at or before the end of the known text contributes
//!   only its new suffix: duplicates and deltas **older than a snapshot** are
//!   ignored for free;
//! * a delta that starts beyond the end of the known text reveals a hole
//!   (updates were lost, or the tracker joined mid-stream). The item becomes
//!   [`TextState::NeedsRefetch`]; the delta is *parked* (bounded) rather than
//!   discarded;
//! * a snapshot **never shortens** text it agrees with (a durable snapshot
//!   usually arrives after live deltas that are already ahead of it). When it
//!   is longer than the known text, or disagrees with it, it replaces it, and
//!   parked deltas that now fit are spliced on. If that closes the hole the
//!   item is [`TextState::Streaming`] again.
//!
//! The **refetch hook** is [`ItemTextTracker::needs_refetch`]: fetch those
//! items (`item.get`) and feed them to [`ItemTextTracker::apply_item`]. A
//! snapshot can be older than the parked deltas, so one refetch does not
//! always close the hole; the tracker asks again (returns the id from
//! [`ItemTextTracker::apply`]) when a durable `message.updated` /
//! `item.updated` announces a newer snapshot, and `item.completed` settles it
//! in any case.
//!
//! After [`SessionEvent::Resynced`] (history was replaced by a snapshot, so
//! finalizing events may have been skipped) every unfinished item is marked
//! [`TextState::NeedsRefetch`]; after a reconnect nothing special is needed,
//! the offset rule finds any hole by itself. Both are handled by
//! [`ItemTextTracker::apply_session_event`].
//!
//! ```
//! use craft_client::{ItemTextTracker, TextState};
//! use craft_protocol::events::StreamUpdate;
//!
//! fn delta(stream_seq: u64, offset: u64, text: &str) -> StreamUpdate {
//!     serde_json::from_value(serde_json::json!({
//!         "kind": "item.delta", "item_id": "itm_1", "stream_seq": stream_seq,
//!         "base_sequence": 4, "occurred_at": "2026-12-01T10:00:00Z",
//!         "payload": {"item_id": "itm_1", "field": "text", "offset": offset, "delta": text},
//!     })).unwrap()
//! }
//!
//! let id = "itm_1".parse().unwrap();
//! let mut tracker = ItemTextTracker::default();
//! tracker.apply_stream(&delta(1, 0, "Hel"));
//! tracker.apply_stream(&delta(2, 3, "lo"));
//! tracker.apply_stream(&delta(2, 3, "lo")); // a redelivery changes nothing
//! assert_eq!(tracker.text(&id), Some("Hello"));
//!
//! // Deltas 3 and 4 were lost; delta 5 reveals the hole.
//! tracker.apply_stream(&delta(5, 11, "!"));
//! assert_eq!(tracker.state(&id), Some(TextState::NeedsRefetch));
//! assert_eq!(tracker.needs_refetch(), vec![id.clone()]);
//!
//! // The refetched durable snapshot closes it; the parked delta splices on.
//! tracker.apply_snapshot(&id, "Hello world");
//! assert_eq!(tracker.text(&id), Some("Hello world!"));
//! assert_eq!(tracker.state(&id), Some(TextState::Streaming));
//! ```

use std::collections::HashMap;

use craft_protocol::dto::{Item, ItemStatus};
use craft_protocol::events::streaming::ApplyOutcome;
use craft_protocol::events::{
    EventEnvelope, ItemDeltaPayload, StreamUpdate, event_types, stream_kinds,
};
use craft_protocol::ids::ItemId;
use serde_json::Value;

pub use craft_protocol::events::streaming::TextAccumulator;

use crate::subscription::SessionEvent;

/// Deltas parked per item while a hole is open.
const MAX_PARKED_DELTAS: usize = 64;
/// Bytes parked per item while a hole is open.
const MAX_PARKED_BYTES: usize = 1024 * 1024;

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
    /// Deltas beyond a hole, ascending by offset (bounded).
    parked: Vec<(u64, String)>,
    parked_bytes: usize,
}

impl Entry {
    fn is_final(&self) -> bool {
        matches!(
            self.state,
            Some(TextState::Complete | TextState::Incomplete)
        )
    }

    fn park(&mut self, offset: u64, delta: &str) {
        if self.parked.iter().any(|(o, d)| *o == offset && d == delta) {
            return;
        }
        let at = self.parked.partition_point(|(o, _)| *o <= offset);
        self.parked.insert(at, (offset, delta.to_owned()));
        self.parked_bytes += delta.len();
        // Bounded: the oldest fragments go first. A later snapshot covers
        // them anyway, since snapshots only grow.
        while self.parked.len() > MAX_PARKED_DELTAS || self.parked_bytes > MAX_PARKED_BYTES {
            let (_, dropped) = self.parked.remove(0);
            self.parked_bytes -= dropped.len();
        }
    }

    /// Applies one fragment; parks it when it lies beyond a hole.
    fn apply_delta(&mut self, offset: u64, delta: &str) -> bool {
        match self.text.apply(offset, delta) {
            ApplyOutcome::Applied => {
                self.splice_parked();
                true
            }
            ApplyOutcome::Duplicate => false,
            ApplyOutcome::Gap { .. } => {
                self.park(offset, delta);
                let changed = self.state != Some(TextState::NeedsRefetch);
                self.state = Some(TextState::NeedsRefetch);
                changed
            }
        }
    }

    /// Splices every parked fragment that fits now; settles the state.
    fn splice_parked(&mut self) {
        let parked = std::mem::take(&mut self.parked);
        self.parked_bytes = 0;
        for (offset, delta) in parked {
            if let ApplyOutcome::Gap { .. } = self.text.apply(offset, &delta) {
                self.parked_bytes += delta.len();
                self.parked.push((offset, delta));
            }
        }
        self.state = Some(if self.parked.is_empty() {
            TextState::Streaming
        } else {
            TextState::NeedsRefetch
        });
    }

    /// A durable snapshot of the text so far.
    fn apply_snapshot(&mut self, snapshot: &str) -> bool {
        let known = self.text.text();
        let replace = !known.starts_with(snapshot);
        if replace {
            // Longer than what is known, or in disagreement with it: the
            // durable copy wins.
            self.text.finish_with(snapshot);
        }
        let before = self.state;
        if replace || self.state.is_none() {
            self.splice_parked();
        }
        replace || before != self.state
    }
}

/// The id and text of the item an `item.*` event carries.
fn item_ref(payload: &Value) -> Option<(ItemId, Option<&str>)> {
    // The documented shape, which servers emit: `ItemEventPayload`,
    // `{"item": {"id", "payload": {"text"}}}`.
    // Tolerated for event streams recorded from servers before the payload
    // conformance fix: the stored shape `{"item_id", "payload": {...}}`.
    let (id, body) = match payload.get("item") {
        Some(item) => (item.get("id")?, item.get("payload")),
        None => (payload.get("item_id")?, payload.get("payload")),
    };
    let id: ItemId = id.as_str()?.parse().ok()?;
    Some((id, body.and_then(text_of)))
}

/// The text of an item payload, wherever the kind keeps it.
fn text_of(payload: &Value) -> Option<&str> {
    for field in ["text", "content", "summary"] {
        match payload.get(field) {
            Some(Value::String(s)) => return Some(s),
            Some(Value::Object(inner)) => {
                if let Some(Value::String(s)) = inner.get("text") {
                    return Some(s);
                }
            }
            _ => {}
        }
    }
    None
}

/// Tracks the streamed text of many items.
#[derive(Debug, Default)]
pub struct ItemTextTracker {
    items: HashMap<ItemId, Entry>,
}

impl ItemTextTracker {
    /// Applies one durable event. Returns the id of the item whose text or
    /// state changed, **or that should be refetched now**: for a
    /// [`TextState::NeedsRefetch`] item, `message.updated` / `item.updated`
    /// announce that a newer durable snapshot exists. Events of other types,
    /// duplicates and unparsable payloads return `None`.
    ///
    /// Sequenced `item.delta` events (event logs written before
    /// `stream.notify` existed) are applied like live deltas.
    pub fn apply(&mut self, event: &EventEnvelope) -> Option<ItemId> {
        match event.event_type.as_str() {
            event_types::ITEM_DELTA => {
                let delta: ItemDeltaPayload = serde_json::from_value(event.payload.clone()).ok()?;
                self.apply_delta(&delta)
            }
            event_types::ITEM_UPDATED => {
                let (id, text) = item_ref(&event.payload)?;
                if self.items.get(&id).is_some_and(Entry::is_final) {
                    return None;
                }
                match text {
                    Some(text) => self
                        .items
                        .entry(id.clone())
                        .or_default()
                        .apply_snapshot(text)
                        .then_some(id),
                    // A snapshot notice without content: worth a refetch only
                    // when a hole is open.
                    None => (self.state(&id) == Some(TextState::NeedsRefetch)).then_some(id),
                }
            }
            event_types::MESSAGE_UPDATED => {
                // The snapshot notice (`MessageEventPayload` with `snapshot`):
                // the item row now holds a newer snapshot. It carries no
                // text, so it is only a reason to refetch when a hole is
                // open.
                let id: ItemId = event
                    .payload
                    .pointer("/entry/item_id")
                    // Servers before the payload conformance fix sent the
                    // stored shape.
                    .or_else(|| event.payload.get("message_id"))
                    .and_then(Value::as_str)?
                    .parse()
                    .ok()?;
                let entry = self.items.get(&id)?;
                (entry.state == Some(TextState::NeedsRefetch)).then_some(id)
            }
            event_types::ITEM_COMPLETED => {
                let (id, text) = item_ref(&event.payload)?;
                let entry = self.items.entry(id.clone()).or_default();
                if let Some(text) = text {
                    entry.text.finish_with(text);
                }
                entry.parked.clear();
                entry.parked_bytes = 0;
                entry.state = Some(TextState::Complete);
                Some(id)
            }
            event_types::ITEM_FAILED | event_types::ITEM_CANCELLED => {
                let (id, _) = item_ref(&event.payload)?;
                let entry = self.items.entry(id.clone()).or_default();
                if matches!(entry.state, Some(TextState::Complete)) {
                    return None;
                }
                entry.parked.clear();
                entry.parked_bytes = 0;
                entry.state = Some(TextState::Incomplete);
                Some(id)
            }
            _ => None,
        }
    }

    /// Applies one live stream update. Returns the id of the item whose text
    /// or state changed; other kinds, non-text fields, duplicates, deltas
    /// older than the known text and deltas of a finished item return `None`.
    ///
    /// A delta beyond the end of the known text opens a hole: the item
    /// becomes [`TextState::NeedsRefetch`] (see [`needs_refetch`](Self::needs_refetch))
    /// and the delta is parked until a snapshot closes the hole.
    pub fn apply_stream(&mut self, update: &StreamUpdate) -> Option<ItemId> {
        if update.kind != stream_kinds::ITEM_DELTA {
            return None;
        }
        let delta: ItemDeltaPayload = update.payload_as().ok()?;
        self.apply_delta(&delta)
    }

    fn apply_delta(&mut self, delta: &ItemDeltaPayload) -> Option<ItemId> {
        if delta.field != "text" {
            return None;
        }
        let entry = self.items.entry(delta.item_id.clone()).or_default();
        if entry.is_final() {
            return None;
        }
        entry
            .apply_delta(delta.offset, &delta.delta)
            .then(|| delta.item_id.clone())
    }

    /// Applies a durable snapshot of an **in-progress** item's text (from
    /// `item.get`). Returns whether the text or state changed.
    ///
    /// The snapshot never shortens text it agrees with; when it is longer or
    /// disagrees, it replaces the text and parked deltas are spliced on. A
    /// finished item ignores it.
    pub fn apply_snapshot(&mut self, id: &ItemId, text: &str) -> bool {
        let entry = self.items.entry(id.clone()).or_default();
        if entry.is_final() {
            return false;
        }
        entry.apply_snapshot(text)
    }

    /// Applies an item fetched with `item.get` (or taken from a snapshot or a
    /// transcript page): final content for a completed item, a durable
    /// snapshot for one still in progress, partial-and-finished for a failed
    /// or cancelled one. Returns the id when something changed; items without
    /// text return `None`.
    pub fn apply_item(&mut self, item: &Item) -> Option<ItemId> {
        let text = text_of(&item.payload)?;
        let id = item.id.clone();
        match item.status {
            ItemStatus::Completed => {
                let entry = self.items.entry(id.clone()).or_default();
                entry.text.finish_with(text);
                entry.parked.clear();
                entry.parked_bytes = 0;
                entry.state = Some(TextState::Complete);
                Some(id)
            }
            ItemStatus::Failed | ItemStatus::Cancelled => {
                let entry = self.items.entry(id.clone()).or_default();
                if matches!(entry.state, Some(TextState::Complete)) {
                    return None;
                }
                if text.len() >= entry.text.text().len() {
                    entry.text.finish_with(text);
                }
                entry.parked.clear();
                entry.parked_bytes = 0;
                entry.state = Some(TextState::Incomplete);
                Some(id)
            }
            _ => self.apply_snapshot(&id, text).then_some(id),
        }
    }

    /// Applies one item of a [`SessionSubscription`](crate::SessionSubscription)
    /// stream and returns the ids that changed or need a refetch:
    ///
    /// * a [`SessionEvent::Event`] goes to [`apply`](Self::apply);
    /// * a [`SessionEvent::Stream`] goes to [`apply_stream`](Self::apply_stream);
    /// * on [`SessionEvent::Resynced`] history was replaced by a snapshot, so
    ///   every unfinished item is marked [`TextState::NeedsRefetch`]
    ///   ([`invalidate_streaming`](Self::invalidate_streaming));
    /// * everything else (including `Reconnected`: after a reconnect the
    ///   offset rule detects lost deltas by itself): nothing.
    pub fn apply_session_event(&mut self, event: &SessionEvent) -> Vec<ItemId> {
        match event {
            SessionEvent::Event(e) => self.apply(e).into_iter().collect(),
            SessionEvent::Stream(u) => self.apply_stream(u).into_iter().collect(),
            SessionEvent::Resynced { .. } => self.invalidate_streaming(),
            _ => Vec::new(),
        }
    }

    /// Marks every unfinished item [`TextState::NeedsRefetch`] and returns
    /// their ids. Call it when durable events may have been skipped (a
    /// snapshot resync): an item could have completed without this tracker
    /// seeing `item.completed`.
    pub fn invalidate_streaming(&mut self) -> Vec<ItemId> {
        let mut ids = Vec::new();
        for (id, entry) in &mut self.items {
            if !entry.is_final() {
                entry.state = Some(TextState::NeedsRefetch);
                ids.push(id.clone());
            }
        }
        ids.sort();
        ids
    }

    /// The refetch hook: items whose text has a hole. Fetch each with
    /// `item.get` and hand the result to [`apply_item`](Self::apply_item).
    #[must_use]
    pub fn needs_refetch(&self) -> Vec<ItemId> {
        let mut ids: Vec<ItemId> = self
            .items
            .iter()
            .filter(|(_, e)| e.state == Some(TextState::NeedsRefetch))
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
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
