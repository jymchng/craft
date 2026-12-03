//! Ephemeral stream updates: the `stream.notify` notification.
//!
//! Token deltas, tool output, process output and agent progress are
//! **live-only**. They are never written to the durable event log and never
//! consume a session sequence number, so they cannot travel in the sequenced
//! `event.notify` batches. They are delivered in a separate notification:
//!
//! ```json
//! {"jsonrpc":"2.0","method":"stream.notify","params":{
//!   "subscription_id":"sub_01JSUB","session_id":"ses_01JSESSION",
//!   "updates":[{"kind":"item.delta","turn_id":"trn_01JTURN","item_id":"itm_01JASSIST",
//!     "stream_seq":2,"base_sequence":104,"occurred_at":"2026-12-01T10:00:00.250Z",
//!     "payload":{"item_id":"itm_01JASSIST","field":"text","offset":3,"delta":"lo"}}]}}
//! ```
//!
//! # Contract
//!
//! * **Capability gated.** Only connections that negotiated `streaming` and
//!   hold a subscription to the session receive `stream.notify`.
//! * **Best effort.** Updates may be dropped at any hop (slow consumer,
//!   reconnect, late join). They are never replayed.
//! * **Detectable loss.** `stream_seq` is assigned by the producer, starts at
//!   `1` and increases by exactly one per update of the same entity (item,
//!   tool execution, process or delegation). A receiver that sees a jump knows
//!   updates were lost; a server that dropped updates additionally sets
//!   `gap: true` on the next update of that entity. [`StreamSequencer`] is the
//!   reference client-side implementation.
//! * **Recoverable.** Durable truth is the item's persisted snapshot and the
//!   final `item.completed` event. After a loss the client refetches the item
//!   (`item.get`) or waits for `item.completed`; `item.delta` payloads carry a
//!   byte `offset` so later updates splice onto a snapshot idempotently
//!   ([`TextAccumulator`](super::streaming::TextAccumulator)).
//! * **Ordering hint.** `base_sequence` is the durable session head the
//!   producer had observed when it emitted the update (`0` when unknown). It
//!   is a lower bound, not a position: the update is *not* part of the
//!   sequence space and gap detection of `event.notify` ignores it.
//!
//! ```
//! use craft_protocol::events::{StreamObservation, StreamSequencer, StreamUpdate};
//!
//! fn update(stream_seq: u64) -> StreamUpdate {
//!     serde_json::from_value(serde_json::json!({
//!         "kind": "item.delta", "item_id": "itm_1", "stream_seq": stream_seq,
//!         "base_sequence": 7, "occurred_at": "2026-12-01T10:00:00Z",
//!         "payload": {"item_id": "itm_1", "offset": 0, "delta": "x"},
//!     })).unwrap()
//! }
//!
//! let mut seq = StreamSequencer::default();
//! assert_eq!(seq.observe(&update(1)), StreamObservation::Fresh);
//! assert_eq!(seq.observe(&update(1)), StreamObservation::Duplicate);
//! assert_eq!(seq.observe(&update(4)), StreamObservation::Loss { expected: 2 });
//! assert_eq!(seq.observe(&update(5)), StreamObservation::Fresh);
//! ```

use std::collections::{HashMap, VecDeque};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::event_types;
use crate::ids::{
    DelegationId, ItemId, ProcessId, SessionId, SubscriptionId, ToolExecutionId, TurnId,
};

/// Method name of the server-to-client ephemeral stream notification.
pub const METHOD_STREAM_NOTIFY: &str = "stream.notify";

/// The `kind` values of [`StreamUpdate`] defined by this protocol revision.
///
/// They reuse the dotted names of the corresponding event types. The list is
/// open-ended: receivers MUST ignore kinds they do not know.
pub mod stream_kinds {
    use super::event_types;

    /// A fragment of an item's streamed content
    /// ([`ItemDeltaPayload`](crate::events::ItemDeltaPayload)).
    pub const ITEM_DELTA: &str = event_types::ITEM_DELTA;
    /// A chunk of tool output ([`ToolOutputPayload`](crate::events::ToolOutputPayload)).
    pub const TOOL_EXECUTION_OUTPUT: &str = event_types::TOOL_EXECUTION_OUTPUT;
    /// A chunk of process output
    /// ([`ProcessOutputPayload`](crate::events::ProcessOutputPayload)).
    pub const PROCESS_OUTPUT: &str = event_types::PROCESS_OUTPUT;
    /// A progress message of a delegated agent
    /// ([`AgentProgressStreamPayload`](super::AgentProgressStreamPayload)).
    pub const AGENT_PROGRESS: &str = event_types::AGENT_PROGRESS;

    /// Every kind of this protocol revision.
    pub const ALL: &[&str] = &[
        ITEM_DELTA,
        TOOL_EXECUTION_OUTPUT,
        PROCESS_OUTPUT,
        AGENT_PROGRESS,
    ];

    /// Whether `kind` is defined by this protocol revision.
    #[must_use]
    pub fn is_known(kind: &str) -> bool {
        ALL.contains(&kind)
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde `skip_serializing_if` signature
fn is_false(b: &bool) -> bool {
    !*b
}

/// One live-only update of a streaming entity.
///
/// Exactly one of `item_id`, `tool_execution_id`, `process_id` and
/// `delegation_id` identifies the entity for the kinds of this revision; a
/// future kind may use none of them, in which case [`StreamUpdate::entity_key`]
/// is `None` and `stream_seq` cannot be tracked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamUpdate {
    /// What is being streamed, see [`stream_kinds`]. Open-ended.
    pub kind: String,
    /// Turn the update belongs to, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// The item being streamed (`item.delta`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<ItemId>,
    /// The tool execution producing output (`tool.execution.output`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// The process producing output (`process.output`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_id: Option<ProcessId>,
    /// The delegation reporting progress (`agent.progress`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation_id: Option<DelegationId>,
    /// Per-entity counter assigned by the producer: starts at 1 and increases
    /// by one per update. Lets receivers drop duplicates and detect loss.
    pub stream_seq: u64,
    /// Durable session head the producer had observed when it emitted the
    /// update (`0` when unknown). An ordering hint relative to `event.notify`,
    /// never a position in the sequence space.
    #[serde(default)]
    pub base_sequence: u64,
    /// True when the sender dropped earlier updates of this entity: the
    /// receiver should refetch the durable snapshot instead of trusting its
    /// accumulated state.
    #[serde(default, skip_serializing_if = "is_false")]
    pub gap: bool,
    /// When the update was produced (producer clock; diagnostic only).
    pub occurred_at: DateTime<Utc>,
    /// Kind-specific payload.
    #[serde(default)]
    pub payload: Value,
}

impl StreamUpdate {
    /// Whether [`StreamUpdate::kind`] is defined by this protocol revision.
    #[must_use]
    pub fn is_known_kind(&self) -> bool {
        stream_kinds::is_known(&self.kind)
    }

    /// A stable key of the streaming entity (`"<kind>|<id>"`), the scope of
    /// `stream_seq`. `None` when the update names no entity.
    #[must_use]
    pub fn entity_key(&self) -> Option<String> {
        let id = self
            .item_id
            .as_ref()
            .map(ItemId::as_str)
            .or_else(|| self.tool_execution_id.as_ref().map(ToolExecutionId::as_str))
            .or_else(|| self.process_id.as_ref().map(ProcessId::as_str))
            .or_else(|| self.delegation_id.as_ref().map(DelegationId::as_str))?;
        Some(format!("{}|{id}", self.kind))
    }

    /// Decodes the payload into `T`.
    ///
    /// # Errors
    ///
    /// Returns the serde error if the payload does not match `T`.
    pub fn payload_as<T: serde::de::DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_value(self.payload.clone())
    }
}

/// Parameters of the server-to-client `stream.notify` notification.
///
/// `updates` are in production order per entity. The notification is never
/// replayed and carries no cursor: resuming a subscription is always by the
/// durable `after_sequence`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamNotifyParams {
    /// Subscription the updates belong to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<SubscriptionId>,
    /// Session.
    pub session_id: SessionId,
    /// Updates, in production order per entity.
    #[serde(default)]
    pub updates: Vec<StreamUpdate>,
}

/// Payload of a [`stream_kinds::AGENT_PROGRESS`] update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProgressStreamPayload {
    /// The delegation reporting progress.
    pub delegation_id: DelegationId,
    /// Progress message (untrusted text).
    pub message: String,
    /// Completion percentage (0-100), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    /// Tool calls the child has started so far. Daemons that produce
    /// progress set `stream_seq` to the same value, so a gap means missed
    /// tool calls (re-read `agent.list`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_count: Option<u64>,
    /// The tool the child just started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<String>,
}

/// What [`StreamSequencer::observe`] concluded about one update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamObservation {
    /// The next update of its entity: apply it.
    Fresh,
    /// Already seen (`stream_seq` not above the last one): skip it.
    Duplicate,
    /// Updates before this one were lost (or the receiver joined mid-stream).
    /// The update itself is new: refetch the durable snapshot, then keep
    /// applying. Also reported when the sender set `gap`.
    Loss {
        /// The `stream_seq` that was expected next.
        expected: u64,
    },
    /// The update names no entity; it cannot be tracked. Apply it as is.
    Untracked,
}

/// Client-side duplicate and loss detection for [`StreamUpdate`]s.
///
/// Memory is bounded: at most `capacity` entities are tracked and the least
/// recently *started* one is forgotten first (a forgotten entity that keeps
/// streaming is reported once as [`StreamObservation::Loss`], which is the
/// safe direction). Call [`reset`](Self::reset) after a reconnect or a
/// resubscription: in-flight updates of the old subscription are gone and
/// state must be rebuilt from durable snapshots.
#[derive(Debug, Clone)]
pub struct StreamSequencer {
    last: HashMap<String, u64>,
    order: VecDeque<String>,
    capacity: usize,
}

impl Default for StreamSequencer {
    fn default() -> Self {
        Self::with_capacity(Self::DEFAULT_CAPACITY)
    }
}

impl StreamSequencer {
    /// Entities tracked by [`StreamSequencer::default`].
    pub const DEFAULT_CAPACITY: usize = 1024;

    /// A sequencer tracking at most `capacity` entities (minimum 1).
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            last: HashMap::new(),
            order: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    /// Classifies `update` and records its `stream_seq`.
    pub fn observe(&mut self, update: &StreamUpdate) -> StreamObservation {
        let Some(key) = update.entity_key() else {
            return StreamObservation::Untracked;
        };
        let seq = update.stream_seq;
        match self.last.get_mut(&key) {
            Some(last) if seq <= *last => StreamObservation::Duplicate,
            Some(last) => {
                let expected = last.saturating_add(1);
                *last = seq;
                if seq == expected && !update.gap {
                    StreamObservation::Fresh
                } else {
                    StreamObservation::Loss { expected }
                }
            }
            None => {
                if self.last.len() >= self.capacity
                    && let Some(oldest) = self.order.pop_front()
                {
                    self.last.remove(&oldest);
                }
                self.order.push_back(key.clone());
                self.last.insert(key, seq);
                if seq == 1 && !update.gap {
                    StreamObservation::Fresh
                } else {
                    StreamObservation::Loss { expected: 1 }
                }
            }
        }
    }

    /// The last `stream_seq` recorded for the entity of `update`.
    #[must_use]
    pub fn last_seq(&self, update: &StreamUpdate) -> Option<u64> {
        update
            .entity_key()
            .and_then(|key| self.last.get(&key).copied())
    }

    /// Forgets one entity (for example once its item completed).
    pub fn forget(&mut self, entity_key: &str) {
        if self.last.remove(entity_key).is_some() {
            self.order.retain(|k| k != entity_key);
        }
    }

    /// Forgets everything (after a reconnect or resubscription).
    pub fn reset(&mut self) {
        self.last.clear();
        self.order.clear();
    }

    /// Number of tracked entities.
    #[must_use]
    pub fn len(&self) -> usize {
        self.last.len()
    }

    /// True when nothing is tracked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.last.is_empty()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn update(kind: &str, item: &str, seq: u64) -> StreamUpdate {
        StreamUpdate {
            kind: kind.to_owned(),
            turn_id: None,
            item_id: Some(ItemId::new(item).unwrap()),
            tool_execution_id: None,
            process_id: None,
            delegation_id: None,
            stream_seq: seq,
            base_sequence: 0,
            gap: false,
            occurred_at: "2026-12-01T10:00:00Z".parse().unwrap(),
            payload: Value::Null,
        }
    }

    #[test]
    fn entities_are_tracked_independently() {
        let mut s = StreamSequencer::default();
        assert_eq!(
            s.observe(&update("item.delta", "itm_a", 1)),
            StreamObservation::Fresh
        );
        assert_eq!(
            s.observe(&update("item.delta", "itm_b", 1)),
            StreamObservation::Fresh
        );
        assert_eq!(
            s.observe(&update("item.delta", "itm_a", 2)),
            StreamObservation::Fresh
        );
        assert_eq!(
            s.observe(&update("item.delta", "itm_b", 1)),
            StreamObservation::Duplicate
        );
        assert_eq!(s.len(), 2);
    }

    #[test]
    fn a_late_joiner_and_a_sender_gap_are_losses() {
        let mut s = StreamSequencer::default();
        assert_eq!(
            s.observe(&update("item.delta", "itm_a", 7)),
            StreamObservation::Loss { expected: 1 }
        );
        assert_eq!(
            s.observe(&update("item.delta", "itm_a", 8)),
            StreamObservation::Fresh
        );
        let mut flagged = update("item.delta", "itm_a", 9);
        flagged.gap = true;
        assert_eq!(s.observe(&flagged), StreamObservation::Loss { expected: 9 });
    }

    #[test]
    fn capacity_is_bounded_and_reset_forgets() {
        let mut s = StreamSequencer::with_capacity(2);
        for (i, item) in ["itm_a", "itm_b", "itm_c"].iter().enumerate() {
            assert_eq!(
                s.observe(&update("item.delta", item, 1)),
                StreamObservation::Fresh,
                "{i}"
            );
        }
        assert_eq!(s.len(), 2);
        // `itm_a` was forgotten: its next update is reported as a loss once.
        assert_eq!(
            s.observe(&update("item.delta", "itm_a", 2)),
            StreamObservation::Loss { expected: 1 }
        );
        s.reset();
        assert!(s.is_empty());
        s.observe(&update("item.delta", "itm_c", 1));
        s.forget("item.delta|itm_c");
        assert!(s.is_empty());
    }

    #[test]
    fn updates_without_an_entity_are_untracked() {
        let mut u = update("x.future", "itm_a", 1);
        u.item_id = None;
        let mut s = StreamSequencer::default();
        assert_eq!(s.observe(&u), StreamObservation::Untracked);
        assert!(s.is_empty());
        assert!(!u.is_known_kind());
    }
}
