//! Events: envelope, catalog, subscription handshake, gap detection and
//! server-initiated requests.
//!
//! # Delivery model (PRD §8.4–8.5)
//!
//! * The durable per-session event log is the source of truth; live
//!   notifications are an optimization on top of it. A client that disconnects
//!   recovers by **replaying from its last acknowledged sequence**.
//! * Sequence numbers are **monotonically increasing and gap-free per
//!   session** (first event is `1`). There is no global order across sessions.
//! * Delivery is **at-least-once**. Consumers de-duplicate by `sequence`
//!   (idempotent skip); [`GapDetector`] implements the client side.
//! * Subscription handshake (`session.subscribe`): the server takes a
//!   high-watermark `H` (the session head at subscribe time), replays
//!   `(after_sequence, H]` with `phase = "replay"`, then switches to live
//!   delivery of events `> H` with `phase = "live"`. No event can fall between
//!   the two phases because `H` is read in the same transaction that registers
//!   the live subscription.
//! * Every batch declares the sequence range it **covers**
//!   `(after_sequence, through_sequence]`. For filtered subscriptions (or
//!   clients that lack capabilities for some event types) events inside the
//!   range may be omitted, but coverage is still contiguous, so gap detection
//!   works without seeing every sequence number.
//!
//! # Cursor semantics
//!
//! * **Valid**: `after_sequence <= head_sequence` and `>= earliest_available - 1`.
//! * **Invalid** (`-32007 cursor_invalid`): `after_sequence > head_sequence`
//!   (a cursor from the future, e.g. from a different session or a restored
//!   database) or a malformed opaque cursor.
//! * **Expired** (`-32008 cursor_expired`): `after_sequence + 1 <` the earliest
//!   retained event (history was compacted or archived). The error `details`
//!   carry [`CursorExpiredDetails`]; the client MUST fetch `event.snapshot`,
//!   [`GapDetector::reset`] to the snapshot's `last_event_sequence`, and
//!   subscribe again.
//!
//! # Streaming (PRD §11.3)
//!
//! See [`streaming`]: `item.delta` carries *partial* content,
//! `item.completed` carries the *final* authoritative item. Partial content
//! is **ephemeral**: it travels in `stream.notify` ([`StreamNotifyParams`]),
//! outside the sequence space, and is never replayed.
//!
//! ```
//! use craft_protocol::events::{EventEnvelope, event_types};
//!
//! let json = r#"{
//!   "event_id": "evt_01J", "event_type": "turn.started", "schema_version": 1,
//!   "sequence": 104, "session_id": "ses_01J", "turn_id": "trn_01J",
//!   "runtime_id": "rtm_01J", "runtime_generation": 2,
//!   "timestamp": "2026-12-01T10:00:00Z",
//!   "correlation_id": "cor-1", "causation_id": "evt_00J", "payload": {}
//! }"#;
//! let event: EventEnvelope = serde_json::from_str(json).unwrap();
//! assert_eq!(event.event_type, event_types::TURN_STARTED);
//! assert_eq!(event.sequence, 104);
//! ```

mod debug_payloads;
pub mod event_types;
mod feed;
mod gap;
mod memory_payloads;
mod messaging_payloads;
mod payloads;
mod rewind_payloads;
mod server;
mod stream;
pub mod streaming;
mod subscribe;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use debug_payloads::*;
pub use feed::{FeedBatch, METHOD_FEED_NOTIFY};
pub use gap::{BatchOutcome, Gap, GapDetector, Observation};
pub use memory_payloads::*;
pub use messaging_payloads::*;
pub use payloads::*;
pub use rewind_payloads::*;
pub use server::*;
pub use stream::{
    AgentProgressStreamPayload, METHOD_STREAM_NOTIFY, StreamNotifyParams, StreamObservation,
    StreamSequencer, StreamUpdate, stream_kinds,
};
pub use subscribe::*;

use crate::ids::{
    AgentId, CausationId, CorrelationId, EventId, ExecutionId, RuntimeId, SessionId, SpanId,
    TraceId, TurnId,
};

/// Method name of the server-to-client event notification.
pub const METHOD_EVENT_NOTIFY: &str = "event.notify";

fn default_event_schema_version() -> u32 {
    crate::version::EVENT_SCHEMA_VERSION
}

/// The wire form of one durable event (PRD §8.2).
///
/// `payload` is intentionally a [`serde_json::Value`]: the envelope is stable
/// while payload schemas evolve per `event_type` + `schema_version`. Use
/// [`EventEnvelope::payload_as`] (and the types in [`payloads`](self)) for the
/// typed view. Consumers MUST ignore event types they do not know.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    /// Stable unique id; use for idempotent consumption.
    pub event_id: EventId,
    /// Dotted type, see [`event_types`].
    pub event_type: String,
    /// Schema version of `payload` for this `event_type`.
    #[serde(default = "default_event_schema_version")]
    pub schema_version: u32,
    /// Per-session, gap-free, monotonically increasing sequence number (>= 1).
    pub sequence: u64,
    /// Owning session.
    pub session_id: SessionId,
    /// Turn, when the event belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Runtime that produced the event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<RuntimeId>,
    /// Generation (fencing token) of the producing runtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_generation: Option<u64>,
    /// Execution (logical attempt to perform work) the event belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Agent that produced or is the subject of the event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Time the event was committed to the log (equals `recorded_at` when both
    /// are present). Always sent; kept for compatibility with clients that
    /// predate `occurred_at` / `recorded_at`.
    pub timestamp: DateTime<Utc>,
    /// Time the action happened at its source, which may be earlier than
    /// `recorded_at` for delayed delivery from remote workers. Absent from
    /// older servers: use [`EventEnvelope::occurred_at`]. Diagnostic only;
    /// ordering is always by `sequence`, never by timestamps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_at: Option<DateTime<Utc>>,
    /// Time the authoritative event store durably recorded the event. Optional
    /// on input (older producers send only `timestamp`): use
    /// [`EventEnvelope::recorded_at`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_at: Option<DateTime<Utc>>,
    /// Distributed trace the event belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<TraceId>,
    /// Span within the trace that emitted the event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_id: Option<SpanId>,
    /// Correlation id tying the event to the originating request.
    pub correlation_id: CorrelationId,
    /// What caused this event; absent for root events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub causation_id: Option<CausationId>,
    /// Type-specific payload.
    #[serde(default)]
    pub payload: Value,
}

impl EventEnvelope {
    /// When the action occurred at its source; falls back to `timestamp` when
    /// the producer did not report it.
    #[must_use]
    pub fn occurred_at(&self) -> DateTime<Utc> {
        self.occurred_at.unwrap_or(self.timestamp)
    }

    /// When the event store durably recorded the event; falls back to
    /// `timestamp` for producers that predate the field.
    #[must_use]
    pub fn recorded_at(&self) -> DateTime<Utc> {
        self.recorded_at.unwrap_or(self.timestamp)
    }

    /// Whether the event type is part of this protocol revision's catalog.
    #[must_use]
    pub fn is_known_type(&self) -> bool {
        event_types::is_known(&self.event_type)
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
