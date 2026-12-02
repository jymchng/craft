//! The durable per-session event log and its transactional outbox.
//!
//! The event store is the **source of truth for history** (ADR 0003). Its
//! contract, which every backend must satisfy (the `contract` module checks it):
//!
//! 1. **Atomic per-session sequence allocation.** [`EventStore::append`]
//!    assigns `last + 1, last + 2, ...` to the batch in one atomic step.
//!    Concurrent appenders to the same session never produce duplicate or
//!    skipped sequence numbers; appenders to different sessions never block
//!    each other on a shared counter. Producers never choose sequences.
//! 2. **Idempotent append.** Re-appending a batch with the same
//!    [`IdempotencyKey`] (or events with already-stored `event_id`s) returns the
//!    originally stored events and appends nothing.
//! 3. **Fencing.** When [`AppendOptions::fencing`] is set, the store validates
//!    the [`FencingToken`] against the session's execution lease *inside the
//!    same atomic step*; a stale worker (older generation, other worker,
//!    expired or missing lease) is rejected with
//!    [`PortError::Conflict`] and nothing is written.
//! 4. **Optimistic append.** [`AppendOptions::expected_last_sequence`] makes
//!    the append conditional on the current head.
//! 5. **Durability classes.** Only [`EventDurability::Durable`] types (and
//!    unknown types, which are carried through) are appended. A batch holding
//!    an event whose type is [`EventDurability::TelemetryOnly`] (it belongs to
//!    the [`TelemetrySink`](super::TelemetrySink)) or
//!    [`EventDurability::EphemeralStream`] (it belongs to the
//!    [`EphemeralSink`](super::EphemeralSink), ADR 0015) is rejected as a whole
//!    with the [`PortError::Constraint`] built by [`not_appendable`]; nothing
//!    is written. Reading is unaffected: historical logs written before this
//!    rule may still contain ephemeral rows, and they replay unchanged.
//! 6. **Transactional outbox.** Every appended event is also enqueued in the
//!    [`OutboxStore`] *in the same atomic step*, so live fan-out and external
//!    sinks can be driven from committed state only (ADR 0011): a crash can
//!    never leave a delivered event that is absent from history.
//! 7. **Cursor semantics.** Reading with a cursor below the retained history
//!    fails with the error built by [`cursor_expired`]; a cursor above the head
//!    fails with [`cursor_invalid`]. History is never silently skipped.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::{FencingToken, RetentionPeriod};
use craft_domain::events::{
    CursorResolution, Event, EventDurability, EventKind, EventType, NewEvent, resolve_cursor,
};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{EventId, ExecutionId, SessionId, TurnId};
use craft_domain::sequence::Sequence;
use serde::{Deserialize, Serialize};

use super::error::{PortError, PortResult};

/// `entity` name used by cursor errors; see [`cursor_expired`].
pub const EVENT_CURSOR_ENTITY: &str = "event_cursor";

/// The error returned when the requested history is no longer retained
/// (`after + 1 < earliest_available`). The client must fetch a snapshot and
/// resume from its `last_event_sequence` (`cursor_expired` on the wire).
#[must_use]
pub fn cursor_expired(after: Option<Sequence>, earliest_available: Sequence) -> PortError {
    PortError::Conflict {
        entity: EVENT_CURSOR_ENTITY,
        expected: format!("history retained from sequence {earliest_available}"),
        actual: format!(
            "cursor after {}",
            after.map_or_else(|| "start".to_owned(), |s| s.to_string())
        ),
    }
}

/// The error returned when a cursor is ahead of the session head (another
/// timeline, restored database, forged cursor) (`cursor_invalid` on the wire).
#[must_use]
pub fn cursor_invalid(after: Sequence, head: Option<Sequence>) -> PortError {
    PortError::Constraint(format!(
        "cursor {after} is ahead of the session head {}",
        head.map_or_else(|| "(no events)".to_owned(), |s| s.to_string())
    ))
}

/// Whether `e` is the "history no longer retained" error of [`cursor_expired`].
#[must_use]
pub fn is_cursor_expired(e: &PortError) -> bool {
    matches!(e, PortError::Conflict { entity, .. } if *entity == EVENT_CURSOR_ENTITY)
}

/// Prefix of the message of every [`not_appendable`] error; see
/// [`is_not_appendable`].
const NOT_APPENDABLE: &str = "not appendable to the event log: ";

/// Whether the event log accepts new events of type `t` (contract point 5):
/// durable types only.
#[must_use]
pub const fn log_accepts(t: EventType) -> bool {
    matches!(t.durability(), EventDurability::Durable)
}

/// The error [`EventStore::append`] returns for a batch that contains `event`
/// when its type is not [`EventDurability::Durable`]; `None` when the log
/// accepts it (durable and unknown types). Every backend calls this, so the
/// rule and its message are the same everywhere.
#[must_use]
pub fn not_appendable(event: &NewEvent) -> Option<PortError> {
    let t = event.known_type()?;
    let why = match t.durability() {
        EventDurability::Durable => return None,
        EventDurability::TelemetryOnly => "it is telemetry-only and belongs to the telemetry sink",
        EventDurability::EphemeralStream => {
            "it is an ephemeral stream update and belongs to the ephemeral sink (ADR 0015)"
        }
    };
    Some(PortError::Constraint(format!(
        "{NOT_APPENDABLE}{} ({why})",
        event.event_type
    )))
}

/// Whether `e` is the durability-class rejection of [`not_appendable`].
#[must_use]
pub fn is_not_appendable(e: &PortError) -> bool {
    matches!(e, PortError::Constraint(m) if m.starts_with(NOT_APPENDABLE))
}

/// Condition on the session head for an append.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExpectedSequence {
    /// No condition.
    #[default]
    Any,
    /// The session must have no events yet.
    Empty,
    /// The head must be exactly this sequence.
    Exactly(Sequence),
}

/// Options of [`EventStore::append`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppendOptions {
    /// Optimistic head check.
    pub expected_last_sequence: ExpectedSequence,
    /// De-duplication key for the whole batch (scoped to the session).
    pub idempotency_key: Option<IdempotencyKey>,
    /// Fencing token of the writer; required for worker-originated appends.
    pub fencing: Option<FencingToken>,
}

impl AppendOptions {
    /// Options with a fencing token.
    #[must_use]
    pub fn fenced(token: FencingToken) -> Self {
        Self {
            fencing: Some(token),
            ..Self::default()
        }
    }

    /// Options with an idempotency key.
    #[must_use]
    pub fn idempotent(key: IdempotencyKey) -> Self {
        Self {
            idempotency_key: Some(key),
            ..Self::default()
        }
    }
}

/// Server-side filter for event queries.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EventFilter {
    /// Only these types (unknown types are matched by name).
    pub types: Vec<EventKind>,
    /// Only events of this turn.
    pub turn_id: Option<TurnId>,
    /// Only events of this execution.
    pub execution_id: Option<ExecutionId>,
    /// Drop non-durable events. New logs contain none; historical logs may
    /// still hold `EphemeralStream` rows written before ADR 0015.
    pub exclude_ephemeral: bool,
}

impl EventFilter {
    /// Whether the filter matches nothing but everything.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.types.is_empty()
            && self.turn_id.is_none()
            && self.execution_id.is_none()
            && !self.exclude_ephemeral
    }

    /// Whether `event` passes the filter. Backends that cannot push the
    /// filter down may call this after reading.
    #[must_use]
    pub fn matches(&self, event: &Event) -> bool {
        let env = &event.envelope;
        (self.types.is_empty() || self.types.contains(&env.event_type))
            && self.turn_id.is_none_or(|t| env.turn_id == Some(t))
            && self
                .execution_id
                .is_none_or(|x| env.execution_id == Some(x))
            && !(self.exclude_ephemeral
                && env.known_type().is_some_and(|t| {
                    t.durability() != craft_domain::events::EventDurability::Durable
                }))
    }
}

/// Result of an archive or retention sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveReceipt {
    /// Events moved out of hot storage.
    pub archived: u64,
    /// First sequence still available afterwards (`None` if the log is empty).
    pub earliest_available: Option<Sequence>,
}

/// The durable, ordered, per-session event log.
///
/// See the [module documentation](self) for the full contract.
#[async_trait]
pub trait EventStore: Send + Sync {
    /// Append `events` to `session`'s log, allocating contiguous sequence
    /// numbers atomically; also enqueues them in the outbox. Returns the
    /// persisted events (with `sequence` and `recorded_at`) in order.
    ///
    /// All events must belong to `session`. An empty batch is a no-op that
    /// returns an empty vector (idempotency keys are not consumed).
    async fn append(
        &self,
        session: &SessionId,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>>;

    /// Events with `after < sequence` (and `<= through` when given), in
    /// sequence order, at most `limit`, matching `filter`.
    ///
    /// Errors with [`cursor_expired`] / [`cursor_invalid`] per the contract.
    async fn read_range(
        &self,
        session: &SessionId,
        after: Option<Sequence>,
        through: Option<Sequence>,
        limit: u32,
        filter: &EventFilter,
    ) -> PortResult<Vec<Event>>;

    /// Events of one turn after `after`, in sequence order.
    async fn read_by_turn(
        &self,
        session: &SessionId,
        turn: TurnId,
        after: Option<Sequence>,
        limit: u32,
    ) -> PortResult<Vec<Event>>;

    /// Events of the given types after `after`, in sequence order.
    async fn read_by_type(
        &self,
        session: &SessionId,
        types: &[EventKind],
        after: Option<Sequence>,
        limit: u32,
    ) -> PortResult<Vec<Event>>;

    /// One event by sequence (`None` if it does not exist or is archived).
    async fn get(&self, session: &SessionId, sequence: Sequence) -> PortResult<Option<Event>>;

    /// One event by id, if present in hot storage.
    async fn get_by_id(&self, event_id: &EventId) -> PortResult<Option<Event>>;

    /// The session head (`None` if no event was ever appended).
    async fn last_sequence(&self, session: &SessionId) -> PortResult<Option<Sequence>>;

    /// First sequence still retained in hot storage (`None` if empty). Used to
    /// decide `CursorExpired`.
    async fn earliest_available_sequence(
        &self,
        session: &SessionId,
    ) -> PortResult<Option<Sequence>>;

    /// Number of retained events matching `filter`.
    async fn count(&self, session: &SessionId, filter: &EventFilter) -> PortResult<u64>;

    /// Move every event with `sequence <= through` out of hot storage into
    /// cold storage. Sequences never change; `earliest_available_sequence`
    /// advances to `through + 1`. Cursors below it become expired.
    async fn archive_range(
        &self,
        session: &SessionId,
        through: Sequence,
    ) -> PortResult<ArchiveReceipt>;

    /// Retention hook: archive the longest *prefix* of the log whose
    /// `recorded_at` is expired under `period` at `now`. Only a prefix can be
    /// removed because sequences must stay gapless for readers.
    async fn sweep_retention(
        &self,
        session: &SessionId,
        period: RetentionPeriod,
        now: DateTime<Utc>,
    ) -> PortResult<ArchiveReceipt>;

    /// Resolve a client cursor into replay/up-to-date/snapshot-required/invalid
    /// using the domain rules. Provided: reads head and earliest.
    async fn resolve(
        &self,
        session: &SessionId,
        after: Option<Sequence>,
    ) -> PortResult<CursorResolution> {
        let head = self.last_sequence(session).await?;
        let earliest = self.earliest_available_sequence(session).await?;
        Ok(resolve_cursor(after, earliest, head))
    }

    /// Whether `t` is accepted by [`append`](Self::append) at all; see
    /// [`log_accepts`].
    #[must_use]
    fn accepts(&self, t: EventType) -> bool {
        log_accepts(t)
    }
}

/// One committed event waiting for delivery to live subscribers or external
/// sinks.
#[derive(Debug, Clone, PartialEq)]
pub struct OutboxEntry {
    /// Position in commit order (strictly increasing, store-wide).
    pub id: OutboxId,
    /// The committed event.
    pub event: Event,
    /// How many delivery attempts were recorded via
    /// [`OutboxStore::record_attempt`].
    pub attempts: u32,
}

/// Store-wide outbox position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OutboxId(pub u64);

/// The transactional outbox (ADR 0011).
///
/// Rows are written by [`EventStore::append`] / the [`UnitOfWork`](super::UnitOfWork)
/// in the same atomic step as the events. A relay drains it
/// *at-least-once*: it fetches, delivers (live broadcast, webhook, ...), then
/// marks delivered. A crash between deliver and mark re-delivers; consumers
/// de-duplicate by `(session_id, sequence)`.
#[async_trait]
pub trait OutboxStore: Send + Sync {
    /// Oldest undelivered entries in commit order, at most `limit`.
    async fn fetch_undelivered(&self, limit: u32) -> PortResult<Vec<OutboxEntry>>;

    /// Mark entries delivered. Unknown or already-delivered ids are ignored.
    /// Returns how many entries changed.
    async fn mark_delivered(&self, ids: &[OutboxId]) -> PortResult<u64>;

    /// Record a failed delivery attempt (for back-off and diagnostics).
    async fn record_attempt(&self, id: OutboxId) -> PortResult<()>;

    /// Number of undelivered entries.
    async fn pending_count(&self) -> PortResult<u64>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_domain::events::EventType;

    #[test]
    fn cursor_errors_are_distinguishable() {
        let s = Sequence::new(5).unwrap();
        assert!(is_cursor_expired(&cursor_expired(None, s)));
        assert!(!is_cursor_expired(&cursor_invalid(s, None)));
        assert!(!is_cursor_expired(&PortError::conflict("session", 1, 2)));
        assert!(cursor_invalid(s, Some(s)).to_string().contains("ahead"));
    }

    #[test]
    fn empty_filter_matches_everything() {
        assert!(EventFilter::default().is_empty());
        let f = EventFilter {
            exclude_ephemeral: true,
            ..Default::default()
        };
        assert!(!f.is_empty());
        let _ = EventType::ItemDelta;
    }
}
