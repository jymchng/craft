//! Subscription handshake, batches, acknowledgements and cursor errors.

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::EventEnvelope;
use crate::dto::Attachment;
use crate::error::{ErrorData, ErrorKind};
use crate::ids::{SessionId, SubscriptionId, TurnId};
use crate::jsonrpc::RpcError;

/// Server-side event filter. Patterns are exact event types or a category
/// wildcard such as `item.*`. An empty `types` list means "all types".
/// `exclude_types` wins over `types`.
///
/// ```
/// use craft_protocol::events::EventFilter;
///
/// let f = EventFilter {
///     types: vec!["item.*".into(), "turn.completed".into()],
///     exclude_types: vec!["item.delta".into()],
///     turn_id: None,
/// };
/// assert!(f.matches_type("item.completed"));
/// assert!(!f.matches_type("item.delta"));
/// assert!(f.matches_type("turn.completed"));
/// assert!(!f.matches_type("runtime.heartbeat"));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventFilter {
    /// Include patterns; empty means all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<String>,
    /// Exclude patterns (take precedence).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_types: Vec<String>,
    /// Restrict to one turn (session-level events are still delivered).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
}

fn pattern_matches(pattern: &str, event_type: &str) -> bool {
    match pattern.strip_suffix(".*") {
        Some(prefix) => event_type
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('.')),
        None => pattern == event_type,
    }
}

impl EventFilter {
    /// True when the filter matches every event (so coverage equals contiguity).
    #[must_use]
    pub fn is_unfiltered(&self) -> bool {
        self.types.is_empty() && self.exclude_types.is_empty() && self.turn_id.is_none()
    }

    /// Whether an event of `event_type` passes the type patterns.
    #[must_use]
    pub fn matches_type(&self, event_type: &str) -> bool {
        if self
            .exclude_types
            .iter()
            .any(|p| pattern_matches(p, event_type))
        {
            return false;
        }
        self.types.is_empty() || self.types.iter().any(|p| pattern_matches(p, event_type))
    }

    /// Whether `event` passes the type patterns and the turn restriction.
    #[must_use]
    pub fn matches(&self, event: &EventEnvelope) -> bool {
        self.matches_type(&event.event_type)
            && self
                .turn_id
                .as_ref()
                .is_none_or(|t| event.turn_id.as_ref().is_none_or(|e| e == t))
    }
}

/// Optional batching preferences for a subscription.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchPreferences {
    /// Maximum events per `event.notify` (server clamps to its limit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_events: Option<u32>,
    /// Maximum time to hold events to fill a batch, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_delay_ms: Option<u32>,
}

/// Parameters of `session.subscribe`.
///
/// `after_sequence` is the last sequence the client has processed:
/// * `Some(n)` replays events `> n`;
/// * `Some(0)` replays from the beginning;
/// * `None` starts at the current head (live only); combine with
///   `event.snapshot` to obtain current state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscribeParams {
    /// Session to follow.
    pub session_id: SessionId,
    /// Last processed sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_sequence: Option<u64>,
    /// Server-side filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<EventFilter>,
    /// Batching preferences.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<BatchPreferences>,
}

/// Result of `session.subscribe`: the replay-to-live handshake.
///
/// The server delivers `(after_sequence, replayed_through]` as
/// [`SubscriptionPhase::Replay`] batches, then `> replayed_through` as
/// [`SubscriptionPhase::Live`] batches. Exactly one `Live` batch with
/// `events == []` and `through_sequence == replayed_through` is sent when the
/// replay finished with no live event pending, so clients get an explicit
/// switch marker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscribeResult {
    /// Handle for `event.ack`, `session.unsubscribe` and batches.
    pub subscription_id: SubscriptionId,
    /// Subscribed session.
    pub session_id: SessionId,
    /// Effective starting cursor (equals the head when `after_sequence` was omitted).
    pub after_sequence: u64,
    /// High watermark: the session head when the subscription was registered.
    /// Events up to and including this sequence arrive in the replay phase.
    pub replayed_through: u64,
    /// True when the backlog is so large that fetching `event.snapshot` and
    /// resubscribing from its sequence is cheaper than replaying.
    #[serde(default)]
    pub snapshot_recommended: bool,
    /// The attachment created or reused by this subscription, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<Attachment>,
}

wire_enum!(
    /// Delivery phase of an event batch.
    SubscriptionPhase {
        /// Historical events up to the subscription's high watermark.
        Replay => "replay",
        /// Events newer than the high watermark, delivered as they happen.
        Live => "live",
    }
);

/// Parameters of the server-to-client `event.notify` notification: a batch of
/// events plus the sequence range it covers.
///
/// Invariants (servers MUST guarantee, clients MAY validate with
/// [`EventBatch::validate`]):
///
/// * `after_sequence <= through_sequence`;
/// * `events` are strictly ascending and lie in `(after_sequence, through_sequence]`;
/// * for an unfiltered subscription every sequence in the range is present;
/// * consecutive batches of a subscription are contiguous: the next batch's
///   `after_sequence` equals the previous batch's `through_sequence`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventBatch {
    /// Subscription (or replay) this batch belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<SubscriptionId>,
    /// Session.
    pub session_id: SessionId,
    /// Replay or live.
    pub phase: SubscriptionPhase,
    /// Exclusive lower bound of the covered range.
    pub after_sequence: u64,
    /// Inclusive upper bound of the covered range.
    pub through_sequence: u64,
    /// Events, ascending.
    #[serde(default)]
    pub events: Vec<EventEnvelope>,
}

/// A violated [`EventBatch`] invariant.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BatchError {
    /// `after_sequence > through_sequence`.
    #[error("batch range is inverted: after {after} > through {through}")]
    InvertedRange {
        /// Lower bound.
        after: u64,
        /// Upper bound.
        through: u64,
    },
    /// An event lies outside the declared range.
    #[error("event sequence {sequence} outside batch range ({after}, {through}]")]
    OutOfRange {
        /// Offending event sequence.
        sequence: u64,
        /// Lower bound.
        after: u64,
        /// Upper bound.
        through: u64,
    },
    /// Events are not strictly ascending.
    #[error("events not strictly ascending at sequence {sequence}")]
    NotAscending {
        /// Offending event sequence.
        sequence: u64,
    },
    /// An event belongs to another session.
    #[error("event {sequence} belongs to a different session")]
    WrongSession {
        /// Offending event sequence.
        sequence: u64,
    },
}

impl EventBatch {
    /// Checks the structural invariants of the batch.
    ///
    /// # Errors
    ///
    /// The first violated invariant as a [`BatchError`].
    pub fn validate(&self) -> Result<(), BatchError> {
        if self.after_sequence > self.through_sequence {
            return Err(BatchError::InvertedRange {
                after: self.after_sequence,
                through: self.through_sequence,
            });
        }
        let mut previous: Option<u64> = None;
        for e in &self.events {
            if e.session_id != self.session_id {
                return Err(BatchError::WrongSession {
                    sequence: e.sequence,
                });
            }
            if e.sequence <= self.after_sequence || e.sequence > self.through_sequence {
                return Err(BatchError::OutOfRange {
                    sequence: e.sequence,
                    after: self.after_sequence,
                    through: self.through_sequence,
                });
            }
            if previous.is_some_and(|p| e.sequence <= p) {
                return Err(BatchError::NotAscending {
                    sequence: e.sequence,
                });
            }
            previous = Some(e.sequence);
        }
        Ok(())
    }
}

/// Parameters of `event.ack`: the client durably processed everything up to and
/// including `sequence`. Acks are monotonic (lower values are ignored) and may
/// also be sent as JSON-RPC notifications.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AckParams {
    /// Session.
    pub session_id: SessionId,
    /// Subscription, when acking a specific stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<SubscriptionId>,
    /// Highest processed sequence.
    pub sequence: u64,
}

/// Result of `event.ack`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AckResult {
    /// Session.
    pub session_id: SessionId,
    /// The server's recorded last acknowledged sequence (monotonic maximum).
    pub last_acknowledged_sequence: u64,
}

/// Parameters of `event.replay`: fetch events after a sequence without
/// subscribing; used for gap recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayParams {
    /// Session.
    pub session_id: SessionId,
    /// Return events with `sequence > after_sequence`.
    pub after_sequence: u64,
    /// Maximum events to return (server clamps).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Server-side filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<EventFilter>,
}

/// Result of `event.replay`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayResult {
    /// Session.
    pub session_id: SessionId,
    /// Exclusive lower bound of the covered range (the request's `after_sequence`).
    pub after_sequence: u64,
    /// Inclusive upper bound of the range covered by this page.
    pub through_sequence: u64,
    /// Events, ascending.
    pub events: Vec<EventEnvelope>,
    /// Current head of the session at response time.
    pub head_sequence: u64,
    /// True when `through_sequence < head_sequence`: call again with
    /// `after_sequence = through_sequence`.
    pub has_more: bool,
}

/// `details` of a `-32008 cursor_expired` error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorExpiredDetails {
    /// Session.
    pub session_id: SessionId,
    /// The cursor the client supplied.
    pub requested_after_sequence: u64,
    /// Oldest sequence still available.
    pub earliest_available_sequence: u64,
    /// Current head.
    pub head_sequence: u64,
    /// Always `true`: the recovery path is `event.snapshot` then resubscribe.
    pub snapshot_required: bool,
}

/// `details` of a `-32007 cursor_invalid` error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorInvalidDetails {
    /// Why the cursor is invalid.
    pub reason: String,
    /// Current head, when the cursor was a sequence from the future.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sequence: Option<u64>,
}

/// Builds the canonical `cursor_expired` error.
#[must_use]
pub fn cursor_expired_error(details: &CursorExpiredDetails) -> RpcError {
    RpcError::from_kind(
        ErrorKind::CursorExpired,
        "event history before the requested cursor is no longer available; fetch a snapshot and resubscribe",
    )
    .with_error_data(
        &ErrorData::new(ErrorKind::CursorExpired)
            .with_retryable(false)
            .with_details(json!(details)),
    )
}

/// Builds the canonical `cursor_invalid` error.
#[must_use]
pub fn cursor_invalid_error(details: &CursorInvalidDetails) -> RpcError {
    RpcError::from_kind(ErrorKind::CursorInvalid, details.reason.clone()).with_error_data(
        &ErrorData::new(ErrorKind::CursorInvalid)
            .with_retryable(false)
            .with_details(json!(details)),
    )
}
