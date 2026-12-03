//! Items (the transcript's messages) and their paginated read model.
//!
//! [`ItemRepo`] is the write side (append, update, streaming snapshots);
//! [`TranscriptStore`] is the read model clients page through without loading
//! a whole session (PRD 04 §5.7). A transcript message **is** an
//! [`Item`] (ADR 0010).

use async_trait::async_trait;
use craft_domain::entities::{Item, ItemKind, PartialStreamPolicy, RedactionRecord, TextSnapshot};
use craft_domain::ids::{ExecutionId, ItemId, SessionId, TurnId};
use craft_domain::sequence::{Ordinal, Sequence};

use super::error::PortResult;
use super::page::{Revision, Versioned};

/// Items: write side.
///
/// `(session_id, ordinal)` is unique; ordinals are assigned by the caller from
/// [`ItemRepo::next_ordinal`] and a collision is
/// [`PortError::AlreadyExists`](super::PortError::AlreadyExists), so two
/// concurrent appenders cannot both claim a position.
#[async_trait]
pub trait ItemRepo: Send + Sync {
    /// The next free ordinal of the session (1 for an empty transcript).
    async fn next_ordinal(&self, session: &SessionId) -> PortResult<Ordinal>;

    /// Store a new item.
    async fn append(&self, item: Item) -> PortResult<Versioned<Item>>;

    /// Fetch one item.
    async fn get(&self, id: &ItemId) -> PortResult<Versioned<Item>>;

    /// Replace an item, guarded by the stored revision.
    async fn update(&self, item: Item, expected: Revision) -> PortResult<Versioned<Item>>;

    /// Persist a streaming snapshot of a still-streaming item
    /// (`TextSnapshot`), idempotently: a snapshot older than or equal to what
    /// is stored changes nothing (`StreamingText::adopt_snapshot` semantics).
    /// Returns the stored item.
    async fn update_streaming_snapshot(
        &self,
        id: &ItemId,
        snapshot: TextSnapshot,
    ) -> PortResult<Versioned<Item>>;

    /// Items of one turn in ordinal order.
    async fn list_by_turn(&self, turn: &TurnId) -> PortResult<Vec<Item>>;

    /// Apply a redaction: the item moves to `Redacted` through
    /// [`Item::redact`] and the [`RedactionRecord`] is stored with it,
    /// atomically. Idempotent only in the sense that a second redaction of the
    /// same item fails with a conflict.
    async fn redact(&self, id: &ItemId, record: &RedactionRecord) -> PortResult<Versioned<Item>>;
}

/// Where a transcript page is anchored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptAnchor {
    /// The most recent items (efficient "latest message" retrieval).
    Latest,
    /// Items strictly after this ordinal, ascending (incremental sync).
    After(Ordinal),
    /// Items strictly before this ordinal, returned ascending (scroll back).
    Before(Ordinal),
    /// A window around a message: roughly half the limit before it, the item
    /// itself, and the rest after it.
    AroundItem(ItemId),
    /// A window around the item an event refers to (`item.*` / `message.*`
    /// events); falls back to the nearest earlier event that refers to one.
    AroundEvent(Sequence),
}

/// Restrictions on a transcript page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TranscriptFilter {
    /// Only these kinds (empty = all).
    pub kinds: Vec<ItemKind>,
    /// Only items of this execution.
    pub execution_id: Option<ExecutionId>,
    /// Only items of this turn.
    pub turn_id: Option<TurnId>,
}

impl TranscriptFilter {
    /// Whether `item` passes the filter.
    #[must_use]
    pub fn matches(&self, item: &Item) -> bool {
        (self.kinds.is_empty() || self.kinds.contains(&item.kind()))
            && self
                .execution_id
                .is_none_or(|e| item.execution_id == Some(e))
            && self.turn_id.is_none_or(|t| item.turn_id == t)
    }
}

/// A page of transcript items in ascending ordinal order.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptPage {
    /// Items, ascending by ordinal.
    pub items: Vec<Item>,
    /// Whether older items exist before the first returned one.
    pub has_more_before: bool,
    /// Whether newer items exist after the last returned one.
    pub has_more_after: bool,
}

impl TranscriptPage {
    /// Ordinal to pass as [`TranscriptAnchor::Before`] for the previous page.
    #[must_use]
    pub fn first_ordinal(&self) -> Option<Ordinal> {
        self.items.first().map(|i| i.ordinal)
    }

    /// Ordinal to pass as [`TranscriptAnchor::After`] for the next page.
    #[must_use]
    pub fn last_ordinal(&self) -> Option<Ordinal> {
        self.items.last().map(|i| i.ordinal)
    }
}

/// The transcript read model.
///
/// Ordering is by ordinal (durable, gapless per session), never by
/// timestamps, so it is stable across multiple executions, concurrent tools and
/// interleaved streaming.
#[async_trait]
pub trait TranscriptStore: Send + Sync {
    /// A page of at most `limit` items around `anchor`, ascending by ordinal.
    /// Redacted items are returned with their content already withdrawn.
    async fn page(
        &self,
        session: &SessionId,
        anchor: TranscriptAnchor,
        limit: u32,
        filter: &TranscriptFilter,
    ) -> PortResult<TranscriptPage>;

    /// Number of items in the session transcript.
    async fn count(&self, session: &SessionId) -> PortResult<u64>;

    /// The persistence policy for partially streamed content that this store
    /// applies. The store persists a snapshot of a streaming item only when
    /// the policy says so (never per token); finalized content is always
    /// persisted.
    fn partial_stream_policy(&self) -> PartialStreamPolicy;
}
