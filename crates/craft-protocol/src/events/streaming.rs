//! Streaming model: partial versus final content (PRD §11.3).
//!
//! * `item.created` / `item.started` announce an item with `status =
//!   "in_progress"`.
//! * **Partial** content is ephemeral. It is delivered live in
//!   `stream.notify` ([`StreamUpdate`](super::StreamUpdate) of kind
//!   `item.delta`) with an [`ItemDeltaPayload`]: a text fragment together with
//!   the byte `offset` at which it applies, so applying a delta is idempotent
//!   ([`TextAccumulator`]). Deltas are never written to the event log and
//!   never consume a sequence number; a client that missed some (slow
//!   consumer, reconnect, late join, no `streaming` capability) recovers from
//!   the item's durable snapshot (`item.get`), never from replay.
//! * `item.updated`, when a producer emits it, carries a durable **snapshot**
//!   of the content so far; deltas whose range precedes the snapshot are
//!   stale and ignored by the offset rule.
//! * `item.completed` carries the **final, authoritative** [`Item`](crate::dto::Item).
//!   Clients MUST replace any accumulated partial content with it:
//!   `item.completed` alone is sufficient.
//! * `item.failed` / `item.cancelled` end the stream without final content;
//!   partial content may be kept for display but must be marked incomplete.
//! * `tool.execution.output` and `process.output` follow the same pattern with
//!   [`LogChunk`](crate::dto::LogChunk)s keyed by byte offset.
//! * Event logs written by servers that predate `stream.notify` contain
//!   sequenced `item.delta` events; they replay through `event.notify` and
//!   carry the same [`ItemDeltaPayload`].
//!
//! ```
//! use craft_protocol::events::streaming::{ApplyOutcome, TextAccumulator};
//!
//! let mut acc = TextAccumulator::default();
//! assert_eq!(acc.apply(0, "Hel"), ApplyOutcome::Applied);
//! assert_eq!(acc.apply(0, "Hel"), ApplyOutcome::Duplicate); // redelivered
//! assert_eq!(acc.apply(3, "lo"), ApplyOutcome::Applied);
//! assert_eq!(acc.apply(9, "x"), ApplyOutcome::Gap { expected: 5 });
//! assert_eq!(acc.text(), "Hello");
//! ```

use serde::{Deserialize, Serialize};

use crate::ids::ItemId;

fn default_field() -> String {
    "text".to_owned()
}

/// Payload of `item.delta`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemDeltaPayload {
    /// The item being streamed.
    pub item_id: ItemId,
    /// Which payload field the fragment extends, for example `text` or
    /// `arguments` (tool-call arguments as a JSON text fragment).
    #[serde(default = "default_field")]
    pub field: String,
    /// Byte offset in the accumulated field at which `delta` applies.
    pub offset: u64,
    /// The fragment (UTF-8).
    pub delta: String,
}

/// Result of applying a delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// The fragment extended the text.
    Applied,
    /// The fragment was already (fully) present; ignored.
    Duplicate,
    /// A hole precedes the fragment; the client should refetch the item or
    /// replay from its last acknowledged sequence.
    Gap {
        /// The offset the accumulator expected next.
        expected: u64,
    },
}

/// Client-side helper that applies [`ItemDeltaPayload`] fragments idempotently.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextAccumulator {
    text: String,
}

impl TextAccumulator {
    /// The accumulated text so far.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Replaces the content with the final text from `item.completed`.
    pub fn finish_with(&mut self, final_text: impl Into<String>) {
        self.text = final_text.into();
    }

    /// Applies a fragment at `offset`.
    ///
    /// Fragments that overlap already-received text contribute only their new
    /// suffix, so redelivery and coalesced re-sends are harmless.
    pub fn apply(&mut self, offset: u64, delta: &str) -> ApplyOutcome {
        let len = self.text.len() as u64;
        if offset > len {
            return ApplyOutcome::Gap { expected: len };
        }
        let skip = usize::try_from(len - offset).unwrap_or(usize::MAX);
        if skip >= delta.len() {
            return ApplyOutcome::Duplicate;
        }
        match delta.get(skip..) {
            Some(suffix) => {
                self.text.push_str(suffix);
                ApplyOutcome::Applied
            }
            // The overlap boundary splits a UTF-8 character: the sender and
            // receiver disagree about content; ask for a refetch.
            None => ApplyOutcome::Gap { expected: len },
        }
    }
}
