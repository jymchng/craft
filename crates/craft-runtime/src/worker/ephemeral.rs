//! Routing of ephemeral stream events out of the durable path (ADR 0015).
//!
//! `item.delta`, `tool.execution.output`, `process.output` and
//! `agent.progress` are [`EventDurability::EphemeralStream`]: the gateway
//! never appends them to the event store. [`EphemeralRouter`] turns each one
//! into an [`EphemeralEvent`] and offers it to the wired [`EphemeralSink`]
//! (the application's subscription hub in a daemon).
//!
//! # What the router adds
//!
//! * **`stream_seq`**: the producer's own per-entity index (`delta_index`,
//!   `chunk_index`); for `agent.progress`, which has none, a per-delegation
//!   counter kept here.
//! * **`offset`**: the byte offset of the fragment in the entity's
//!   accumulated content, so a client can splice it onto a durable snapshot.
//!   The domain payloads carry only an index, so the router keeps a running
//!   length per entity. For items it is seeded and **resynchronised by every
//!   `put_item`** of an in-progress item (the snapshot states how many deltas
//!   it includes and how long the text is).
//! * **`anchor`**: the highest durable sequence this gateway has seen for the
//!   session, a lower bound of the head when the update was produced.
//!
//! # When an update is not delivered
//!
//! | Reason | Counter |
//! |---|---|
//! | No sink is wired (the default) | `no_sink` |
//! | An item delta whose position cannot be established (state evicted or a delta lost before it). Delivery resumes, flagged `gap`, after the next snapshot `put_item` | `unplaced` |
//! | A delta or chunk older than what was already routed | `stale` |
//! | The sink refused it (producer bug) | `rejected` |
//! | The fence could not be checked for an ephemeral-only batch (store outage): live output never fails a turn | `unverified` |
//!
//! Output chunks and progress messages are placed leniently: a hole only sets
//! `gap` on the next update (their offsets are then lower bounds), because
//! there is no snapshot to resynchronise from and live output that stops is
//! worse than live output that says it skipped something.
//!
//! # Fencing
//!
//! An ephemeral-only batch must not cost two store reads per token batch, so
//! the router remembers, per session, the last token that passed the full
//! fence check and when. [`EphemeralRouter::fence_is_fresh`] accepts the same
//! token for [`EphemeralRouting::fence_ttl`]; anything else (another token,
//! an expired entry, the first update of an entity) falls back to the full
//! check. Every durable gateway call refreshes or invalidates the entry, so a
//! superseded worker can leak ephemeral updates for at most `fence_ttl` after
//! it lost the lease, and never a durable write.
//!
//! All state is bounded ([`EphemeralRouting::max_streams`]) and guarded by one
//! `std::sync::Mutex` that is never held across an `.await`.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Duration, Utc};
use craft_application::ports::{EphemeralEvent, EphemeralSink, StreamKey};
use craft_domain::entities::{FencingToken, Item};
use craft_domain::events::payloads::OutputStream;
use craft_domain::events::{EventDurability, EventPayload, EventType, NewEvent};
use craft_domain::ids::SessionId;
use craft_domain::sequence::Sequence;

/// Tunables of the gateway's ephemeral path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EphemeralRouting {
    /// How long a successful fence check vouches for ephemeral-only batches
    /// of the same token. Zero validates every batch against the store.
    pub fence_ttl: Duration,
    /// Streaming entities (items, tool executions, processes, delegations)
    /// tracked at once across all sessions. The least recently used ones are
    /// forgotten first.
    pub max_streams: usize,
}

impl Default for EphemeralRouting {
    fn default() -> Self {
        Self {
            fence_ttl: Duration::seconds(1),
            max_streams: 4096,
        }
    }
}

/// Counters of the gateway's ephemeral path (process lifetime, monotonic).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EphemeralRouteStats {
    /// Updates handed to the sink.
    pub routed: u64,
    /// Updates dropped because no sink is wired.
    pub no_sink: u64,
    /// Item deltas dropped because their offset could not be established.
    pub unplaced: u64,
    /// Updates dropped because a newer one of the same entity was already
    /// routed.
    pub stale: u64,
    /// Updates the sink refused.
    pub rejected: u64,
    /// Updates dropped because the fence could not be checked (transient
    /// store failure).
    pub unverified: u64,
}

#[derive(Default)]
struct Counters {
    routed: AtomicU64,
    no_sink: AtomicU64,
    unplaced: AtomicU64,
    stale: AtomicU64,
    rejected: AtomicU64,
    unverified: AtomicU64,
}

/// Why an update was not handed to the sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dropped {
    NoSink,
    Unplaced,
    Stale,
    Rejected,
    Unverified,
}

impl Dropped {
    pub(super) const fn reason(self) -> &'static str {
        match self {
            Self::NoSink => "no_sink",
            Self::Unplaced => "unplaced",
            Self::Stale => "stale",
            Self::Rejected => "rejected",
            Self::Unverified => "unverified",
        }
    }
}

#[derive(Debug, Default)]
struct StreamState {
    /// Index of the last update placed (0: none yet).
    through: u64,
    /// Accumulated bytes per sub-stream (items use slot 0).
    offsets: [u64; 3],
    /// An item delta was lost: nothing can be placed until a snapshot.
    lost: bool,
    /// The next placed update must carry `gap`.
    gap_next: bool,
    touched: u64,
}

#[derive(Debug)]
struct SessionState {
    token: FencingToken,
    checked_at: DateTime<Utc>,
    touched: u64,
}

#[derive(Default)]
struct State {
    streams: HashMap<(SessionId, StreamKey), StreamState>,
    fences: HashMap<SessionId, SessionState>,
    heads: HashMap<SessionId, Sequence>,
    tick: u64,
}

struct Placed {
    stream_seq: u64,
    offset: Option<u64>,
    gap: bool,
}

/// What a written item means for its delta stream, without holding on to the
/// item's content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ItemView {
    /// The item has no streamed text.
    Untracked,
    /// The item is settled or its text is final: the stream is over.
    Ended { session: SessionId, key: StreamKey },
    /// An in-progress snapshot: `len` bytes including deltas `..= through`.
    Snapshot {
        session: SessionId,
        key: StreamKey,
        through: u64,
        len: u64,
    },
}

impl ItemView {
    pub(super) fn of(item: &Item) -> Self {
        let session = item.session_id;
        let key = StreamKey::Item(item.id);
        if item.status.is_settled() {
            return Self::Ended { session, key };
        }
        match item.payload.streaming_text() {
            None => Self::Untracked,
            Some(text) if text.is_finalized() => Self::Ended { session, key },
            Some(text) => Self::Snapshot {
                session,
                key,
                through: text.last_delta_index(),
                len: byte_len(text.text()),
            },
        }
    }
}

/// See the [module documentation](self).
pub(super) struct EphemeralRouter {
    sink: Option<Arc<dyn EphemeralSink>>,
    config: EphemeralRouting,
    state: Mutex<State>,
    counters: Counters,
}

impl fmt::Debug for EphemeralRouter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EphemeralRouter")
            .field("sink", &self.sink.is_some())
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

const fn slot(stream: OutputStream) -> usize {
    match stream {
        OutputStream::Stdout => 0,
        OutputStream::Stderr => 1,
        OutputStream::Log => 2,
    }
}

fn byte_len(text: &str) -> u64 {
    u64::try_from(text.len()).unwrap_or(u64::MAX)
}

/// Whether `event` belongs on the ephemeral path.
pub(super) fn is_ephemeral(event: &NewEvent) -> bool {
    event
        .known_type()
        .is_some_and(|t| t.durability() == EventDurability::EphemeralStream)
        && StreamKey::of(&event.payload).is_some()
}

impl EphemeralRouter {
    pub(super) fn new(sink: Option<Arc<dyn EphemeralSink>>, config: EphemeralRouting) -> Self {
        Self {
            sink,
            config,
            state: Mutex::new(State::default()),
            counters: Counters::default(),
        }
    }

    pub(super) fn sink(&self) -> Option<Arc<dyn EphemeralSink>> {
        self.sink.clone()
    }

    pub(super) const fn config(&self) -> EphemeralRouting {
        self.config
    }

    pub(super) fn stats(&self) -> EphemeralRouteStats {
        let c = &self.counters;
        EphemeralRouteStats {
            routed: c.routed.load(Ordering::Relaxed),
            no_sink: c.no_sink.load(Ordering::Relaxed),
            unplaced: c.unplaced.load(Ordering::Relaxed),
            stale: c.stale.load(Ordering::Relaxed),
            rejected: c.rejected.load(Ordering::Relaxed),
            unverified: c.unverified.load(Ordering::Relaxed),
        }
    }

    /// `count` updates were dropped without a fence verdict.
    pub(super) fn count_unverified(&self, count: usize) {
        self.counters
            .unverified
            .fetch_add(count as u64, Ordering::Relaxed);
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn count(&self, dropped: Dropped) {
        let counter = match dropped {
            Dropped::NoSink => &self.counters.no_sink,
            Dropped::Unplaced => &self.counters.unplaced,
            Dropped::Stale => &self.counters.stale,
            Dropped::Rejected => &self.counters.rejected,
            Dropped::Unverified => &self.counters.unverified,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    // ---- fencing cache ---------------------------------------------------

    /// `token` passed the full fence check at `now`.
    pub(super) fn note_authorized(&self, token: &FencingToken, now: DateTime<Utc>) {
        let mut st = self.lock();
        st.tick += 1;
        let touched = st.tick;
        if st.fences.len() >= self.config.max_streams.max(1)
            && !st.fences.contains_key(&token.session_id)
        {
            evict_oldest(&mut st.fences, |s| s.touched);
        }
        st.fences.insert(
            token.session_id,
            SessionState {
                token: *token,
                checked_at: now,
                touched,
            },
        );
    }

    /// `token` failed the fence check: it vouches for nothing any more. The
    /// entry of a *different* (current) token of the session is kept.
    pub(super) fn note_fenced(&self, token: &FencingToken) {
        let mut st = self.lock();
        if st
            .fences
            .get(&token.session_id)
            .is_some_and(|s| s.token == *token)
        {
            st.fences.remove(&token.session_id);
        }
    }

    /// Whether `token` passed the full check recently enough to vouch for an
    /// ephemeral-only batch.
    pub(super) fn fence_is_fresh(&self, token: &FencingToken, now: DateTime<Utc>) -> bool {
        let st = self.lock();
        st.fences.get(&token.session_id).is_some_and(|s| {
            let age = now.signed_duration_since(s.checked_at);
            s.token == *token && age >= Duration::zero() && age < self.config.fence_ttl
        })
    }

    // ---- stream state ----------------------------------------------------

    /// Whether the entity of `event` is already tracked.
    pub(super) fn knows(&self, event: &NewEvent) -> bool {
        StreamKey::of(&event.payload)
            .is_some_and(|key| self.lock().streams.contains_key(&(event.session_id, key)))
    }

    /// The gateway saw durable sequence `head` for `session`.
    pub(super) fn note_head(&self, session: SessionId, head: Option<Sequence>) {
        let Some(head) = head else { return };
        let mut st = self.lock();
        let max_sessions = self.config.max_streams.max(1);
        if st.heads.len() >= max_sessions && !st.heads.contains_key(&session) {
            // Heads are only hints: forget an arbitrary one.
            if let Some(victim) = st.heads.keys().next().copied() {
                st.heads.remove(&victim);
            }
        }
        let slot = st.heads.entry(session).or_insert(head);
        *slot = (*slot).max(head);
    }

    /// An item was written through the gateway: seed, resynchronise or drop
    /// its stream state.
    pub(super) fn note_item(&self, item: &Item) {
        self.note_item_view(ItemView::of(item));
    }

    /// [`note_item`](Self::note_item) for a view taken before the item was
    /// moved into the store.
    pub(super) fn note_item_view(&self, view: ItemView) {
        let (key, through, len) = match view {
            ItemView::Untracked => return,
            ItemView::Ended { session, key } => {
                self.lock().streams.remove(&(session, key));
                return;
            }
            ItemView::Snapshot {
                session,
                key,
                through,
                len,
            } => ((session, key), through, len),
        };
        let mut st = self.lock();
        st.tick += 1;
        let touched = st.tick;
        if !st.streams.contains_key(&key) {
            self.make_room(&mut st);
        }
        let stream = st.streams.entry(key).or_default();
        stream.touched = touched;
        if through >= stream.through {
            stream.through = through;
            stream.offsets[0] = len;
            if stream.lost {
                stream.lost = false;
                stream.gap_next = true;
            }
        }
    }

    /// The entity `key` of `session` finished: forget it.
    pub(super) fn forget(&self, session: SessionId, key: StreamKey) {
        self.lock().streams.remove(&(session, key));
    }

    /// The session's turn ended: every stream of it is over.
    pub(super) fn forget_streams_of(&self, session: SessionId) {
        self.lock().streams.retain(|(s, _), _| *s != session);
    }

    /// The lease was handed back: forget everything about the session.
    pub(super) fn forget_session(&self, session: SessionId) {
        let mut st = self.lock();
        st.streams.retain(|(s, _), _| *s != session);
        st.fences.remove(&session);
        st.heads.remove(&session);
    }

    fn make_room(&self, st: &mut State) {
        let cap = self.config.max_streams.max(1);
        if st.streams.len() < cap {
            return;
        }
        // Forget the least recently used eighth in one pass so a full table
        // does not pay a scan per insert.
        let mut ages: Vec<u64> = st.streams.values().map(|s| s.touched).collect();
        ages.sort_unstable();
        let cut = ages
            .get((cap / 8).min(ages.len().saturating_sub(1)))
            .copied()
            .unwrap_or(u64::MAX);
        st.streams.retain(|_, s| s.touched > cut);
    }

    fn place(
        &self,
        event: &NewEvent,
        key: StreamKey,
    ) -> Result<(Placed, Option<Sequence>), Dropped> {
        let mut st = self.lock();
        st.tick += 1;
        let touched = st.tick;
        let anchor = st.heads.get(&event.session_id).copied();
        let map_key = (event.session_id, key);
        if !st.streams.contains_key(&map_key) {
            self.make_room(&mut st);
        }
        let known = st.streams.contains_key(&map_key);
        let placed = match &event.payload {
            EventPayload::ItemDelta(p) => {
                if !known && p.delta_index != 1 {
                    // Mid-stream with no snapshot to anchor to.
                    return Err(Dropped::Unplaced);
                }
                let s = st.streams.entry(map_key).or_default();
                s.touched = touched;
                let len = byte_len(&p.text);
                if s.lost {
                    return Err(Dropped::Unplaced);
                }
                let offset = if p.delta_index == s.through.saturating_add(1) {
                    let at = s.offsets[0];
                    s.offsets[0] = at.saturating_add(len);
                    s.through = p.delta_index;
                    at
                } else if p.delta_index == s.through {
                    // The snapshot persisted just before already includes this
                    // delta (or it is a redelivery of the last one).
                    match s.offsets[0].checked_sub(len) {
                        Some(at) => at,
                        None => return Err(Dropped::Unplaced),
                    }
                } else if p.delta_index < s.through {
                    return Err(Dropped::Stale);
                } else {
                    s.lost = true;
                    return Err(Dropped::Unplaced);
                };
                Placed {
                    stream_seq: p.delta_index,
                    offset: Some(offset),
                    gap: std::mem::take(&mut s.gap_next),
                }
            }
            EventPayload::ToolExecutionOutput(p) => {
                let s = st.streams.entry(map_key).or_default();
                s.touched = touched;
                place_chunk(s, p.chunk_index, slot(p.stream), byte_len(&p.text))?
            }
            EventPayload::ProcessOutput(p) => {
                let s = st.streams.entry(map_key).or_default();
                s.touched = touched;
                place_chunk(s, p.chunk_index, slot(p.stream), byte_len(&p.text))?
            }
            EventPayload::AgentProgress(_) => {
                let s = st.streams.entry(map_key).or_default();
                s.touched = touched;
                s.through = s.through.saturating_add(1);
                Placed {
                    stream_seq: s.through,
                    offset: None,
                    gap: false,
                }
            }
            _ => return Err(Dropped::Rejected),
        };
        Ok((placed, anchor))
    }

    /// Route one ephemeral event: place it, offer it to the sink.
    ///
    /// The caller has already validated the fence and the event's session.
    pub(super) fn route(&self, event: NewEvent) -> Result<(), Dropped> {
        let result = self.route_inner(event);
        match result {
            Ok(()) => {
                self.counters.routed.fetch_add(1, Ordering::Relaxed);
            }
            Err(dropped) => self.count(dropped),
        }
        result
    }

    fn route_inner(&self, event: NewEvent) -> Result<(), Dropped> {
        let Some(sink) = &self.sink else {
            return Err(Dropped::NoSink);
        };
        debug_assert!(
            event.known_type().map(EventType::durability) == Some(EventDurability::EphemeralStream)
        );
        let Some(key) = StreamKey::of(&event.payload) else {
            return Err(Dropped::Rejected);
        };
        let (placed, anchor) = self.place(&event, key)?;
        let mut update = EphemeralEvent::new(event, placed.stream_seq).with_anchor(anchor);
        update.offset = placed.offset;
        update.gap = placed.gap;
        match sink.offer(update) {
            Ok(_) => Ok(()),
            Err(e) => {
                tracing::warn!(
                    component = "worker_gateway",
                    error = %e,
                    "ephemeral sink rejected a stream update"
                );
                Err(Dropped::Rejected)
            }
        }
    }
}

/// Output chunks: contiguous indices give exact offsets; a hole sets `gap`
/// and delivery continues.
fn place_chunk(s: &mut StreamState, index: u64, slot: usize, len: u64) -> Result<Placed, Dropped> {
    if index <= s.through {
        return Err(Dropped::Stale);
    }
    let hole = index != s.through.saturating_add(1);
    s.through = index;
    let at = s.offsets[slot];
    s.offsets[slot] = at.saturating_add(len);
    Ok(Placed {
        stream_seq: index,
        offset: Some(at),
        gap: hole || std::mem::take(&mut s.gap_next),
    })
}

fn evict_oldest<K: Copy + Eq + std::hash::Hash, V>(
    map: &mut HashMap<K, V>,
    age: impl Fn(&V) -> u64,
) {
    if let Some(victim) = map.iter().min_by_key(|(_, v)| age(v)).map(|(k, _)| *k) {
        map.remove(&victim);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Mutex as StdMutex;

    use craft_application::ports::{EphemeralReceipt, EphemeralRejected};
    use craft_domain::entities::{AssistantMessage, ItemPayload, StreamingText};
    use craft_domain::events::payloads::{
        AgentProgressPayload, ItemDeltaPayload, ToolExecutionOutputPayload,
    };
    use craft_domain::ids::{
        CausationId, CorrelationId, DelegationId, ItemId, RuntimeId, ToolExecutionId, TurnId,
        WorkerId,
    };
    use craft_domain::sequence::{Generation, Ordinal};

    use super::*;

    #[derive(Default)]
    struct Recorder(StdMutex<Vec<EphemeralEvent>>);

    impl EphemeralSink for Recorder {
        fn offer(&self, update: EphemeralEvent) -> Result<EphemeralReceipt, EphemeralRejected> {
            update.validate()?;
            self.0.lock().unwrap().push(update);
            Ok(EphemeralReceipt { offered_to: 1 })
        }
    }

    impl Recorder {
        fn take(&self) -> Vec<EphemeralEvent> {
            std::mem::take(&mut self.0.lock().unwrap())
        }
    }

    fn rig(max_streams: usize) -> (EphemeralRouter, Arc<Recorder>) {
        let rec = Arc::new(Recorder::default());
        let router = EphemeralRouter::new(
            Some(rec.clone()),
            EphemeralRouting {
                max_streams,
                ..EphemeralRouting::default()
            },
        );
        (router, rec)
    }

    fn event(session: SessionId, payload: EventPayload) -> NewEvent {
        NewEvent::new(
            session,
            payload,
            CorrelationId::new(),
            CausationId::new(),
            Utc::now(),
        )
        .unwrap()
    }

    fn delta(session: SessionId, item: ItemId, index: u64, text: &str) -> NewEvent {
        event(
            session,
            EventPayload::ItemDelta(ItemDeltaPayload {
                item_id: item,
                delta_index: index,
                text: text.to_owned(),
            }),
        )
    }

    fn streaming_item(session: SessionId, deltas: &[&str]) -> Item {
        let mut text = StreamingText::partial();
        for (i, d) in deltas.iter().enumerate() {
            text.apply_delta(i as u64 + 1, d).unwrap();
        }
        let mut item = Item::new(
            session,
            TurnId::new(),
            Ordinal::new(1).unwrap(),
            ItemPayload::AssistantMessage(AssistantMessage {
                content: text,
                model: None,
            }),
            Utc::now(),
        );
        item.start().unwrap();
        item
    }

    fn placed(rec: &Recorder) -> Vec<(u64, Option<u64>, bool)> {
        rec.take()
            .into_iter()
            .map(|e| (e.stream_seq, e.offset, e.gap))
            .collect()
    }

    #[test]
    fn item_deltas_get_contiguous_byte_offsets() {
        let (router, rec) = rig(16);
        let s = SessionId::new();
        let item = ItemId::new();
        for (i, text) in ["Hé", "llo", " wörld"].iter().enumerate() {
            router.route(delta(s, item, i as u64 + 1, text)).unwrap();
        }
        // Byte offsets: "Hé" is 3 bytes, "llo" 3.
        assert_eq!(
            placed(&rec),
            vec![
                (1, Some(0), false),
                (2, Some(3), false),
                (3, Some(6), false)
            ]
        );
        // A redelivery of the last delta keeps its offset; an older one is stale.
        router.route(delta(s, item, 3, " wörld")).unwrap();
        assert_eq!(placed(&rec), vec![(3, Some(6), false)]);
        assert_eq!(router.route(delta(s, item, 1, "Hé")), Err(Dropped::Stale));
        assert_eq!(router.stats().stale, 1);
        assert_eq!(router.stats().routed, 4);
    }

    #[test]
    fn a_snapshot_written_before_its_delta_keeps_the_offset_exact() {
        let (router, rec) = rig(16);
        let s = SessionId::new();
        // Insert (empty), one plain delta, then a snapshot that already
        // includes delta 2 is persisted before delta 2 is published.
        let mut item = streaming_item(s, &[]);
        router.note_item(&item);
        router.route(delta(s, item.id, 1, "abc")).unwrap();
        item.apply_delta(1, "abc").unwrap();
        item.apply_delta(2, "defg").unwrap();
        router.note_item(&item);
        router.route(delta(s, item.id, 2, "defg")).unwrap();
        router.route(delta(s, item.id, 3, "h")).unwrap();
        assert_eq!(
            placed(&rec),
            vec![
                (1, Some(0), false),
                (2, Some(3), false),
                (3, Some(7), false)
            ]
        );
    }

    #[test]
    fn a_lost_delta_stops_delivery_until_the_next_snapshot() {
        let (router, rec) = rig(16);
        let s = SessionId::new();
        let mut item = streaming_item(s, &[]);
        router.note_item(&item);
        router.route(delta(s, item.id, 1, "ab")).unwrap();
        // Delta 2 never reaches the router.
        assert_eq!(
            router.route(delta(s, item.id, 3, "ef")),
            Err(Dropped::Unplaced)
        );
        assert_eq!(
            router.route(delta(s, item.id, 4, "gh")),
            Err(Dropped::Unplaced)
        );
        // The producer snapshots through delta 5; delivery resumes flagged.
        for (i, d) in ["ab", "cd", "ef", "gh", "ij"].iter().enumerate() {
            item.apply_delta(i as u64 + 1, d).unwrap();
        }
        router.note_item(&item);
        router.route(delta(s, item.id, 5, "ij")).unwrap();
        router.route(delta(s, item.id, 6, "kl")).unwrap();
        assert_eq!(
            placed(&rec),
            vec![
                (1, Some(0), false),
                (5, Some(8), true),
                (6, Some(10), false)
            ]
        );
        assert_eq!(router.stats().unplaced, 2);
    }

    #[test]
    fn a_mid_stream_delta_of_an_unknown_item_is_not_guessed() {
        let (router, rec) = rig(16);
        let s = SessionId::new();
        assert_eq!(
            router.route(delta(s, ItemId::new(), 9, "x")),
            Err(Dropped::Unplaced)
        );
        assert!(rec.take().is_empty());
        // Seeding from a stored snapshot makes the next delta placeable.
        let item = streaming_item(s, &["abcd", "ef"]);
        router.note_item(&item);
        router.route(delta(s, item.id, 3, "g")).unwrap();
        assert_eq!(placed(&rec), vec![(3, Some(6), false)]);
        // A settled item is forgotten.
        let mut done = item.clone();
        done.complete(Some("abcdefg".into()), Utc::now()).unwrap();
        router.note_item(&done);
        assert!(!router.knows(&delta(s, item.id, 4, "h")));
    }

    #[test]
    fn output_chunks_are_placed_per_stream_and_survive_a_hole() {
        let (router, rec) = rig(16);
        let s = SessionId::new();
        let tool = ToolExecutionId::new();
        let chunk = |index, stream, text: &str| {
            event(
                s,
                EventPayload::ToolExecutionOutput(ToolExecutionOutputPayload {
                    tool_execution_id: tool,
                    stream,
                    chunk_index: index,
                    text: text.to_owned(),
                }),
            )
        };
        router
            .route(chunk(1, OutputStream::Stdout, "out1"))
            .unwrap();
        router.route(chunk(2, OutputStream::Stderr, "err")).unwrap();
        router
            .route(chunk(3, OutputStream::Stdout, "out2"))
            .unwrap();
        // Chunk 4 is lost; 5 still flows, flagged.
        router
            .route(chunk(5, OutputStream::Stdout, "out3"))
            .unwrap();
        assert_eq!(
            router.route(chunk(5, OutputStream::Stdout, "out3")),
            Err(Dropped::Stale)
        );
        assert_eq!(
            placed(&rec),
            vec![
                (1, Some(0), false),
                (2, Some(0), false),
                (3, Some(4), false),
                (5, Some(8), true),
            ]
        );
        router.forget(s, StreamKey::ToolExecution(tool));
        assert!(!router.knows(&chunk(6, OutputStream::Stdout, "x")));
    }

    #[test]
    fn progress_is_numbered_per_delegation_and_anchored_to_the_known_head() {
        let (router, rec) = rig(16);
        let s = SessionId::new();
        let a = DelegationId::new();
        let b = DelegationId::new();
        let progress = |d| {
            event(
                s,
                EventPayload::AgentProgress(AgentProgressPayload {
                    delegation_id: d,
                    message: "working".into(),
                    percent: Some(10),
                    tool_call_count: None,
                    last_tool: None,
                }),
            )
        };
        router.route(progress(a)).unwrap();
        router.note_head(s, Some(Sequence::new(7).unwrap()));
        router.note_head(s, Some(Sequence::new(5).unwrap())); // never regresses
        router.route(progress(a)).unwrap();
        router.route(progress(b)).unwrap();
        let got: Vec<_> = rec
            .take()
            .into_iter()
            .map(|e| (e.stream_seq, e.offset, e.anchor.map(Sequence::get)))
            .collect();
        assert_eq!(
            got,
            vec![(1, None, None), (2, None, Some(7)), (1, None, Some(7))]
        );
    }

    #[test]
    fn stream_state_is_bounded() {
        let (router, _rec) = rig(8);
        let s = SessionId::new();
        for _ in 0..100 {
            router.route(delta(s, ItemId::new(), 1, "x")).unwrap();
            assert!(router.lock().streams.len() <= 8);
        }
        router.forget_streams_of(s);
        assert!(router.lock().streams.is_empty());
    }

    #[test]
    fn without_a_sink_everything_is_counted_and_dropped() {
        let router = EphemeralRouter::new(None, EphemeralRouting::default());
        let s = SessionId::new();
        assert_eq!(
            router.route(delta(s, ItemId::new(), 1, "x")),
            Err(Dropped::NoSink)
        );
        assert_eq!(router.stats().no_sink, 1);
        assert_eq!(router.stats().routed, 0);
        assert!(router.lock().streams.is_empty(), "no state without a sink");
    }

    #[test]
    fn the_fence_cache_vouches_only_for_the_same_token_within_the_ttl() {
        let (router, _rec) = rig(16);
        let token = FencingToken {
            session_id: SessionId::new(),
            runtime_id: RuntimeId::new(),
            generation: Generation::FIRST,
            worker_id: WorkerId::new(),
        };
        let t0 = Utc::now();
        assert!(!router.fence_is_fresh(&token, t0));
        router.note_authorized(&token, t0);
        assert!(router.fence_is_fresh(&token, t0 + Duration::milliseconds(999)));
        assert!(!router.fence_is_fresh(&token, t0 + Duration::seconds(1)));
        // A successor's token replaces the entry; the old token is not vouched
        // for, and its failure does not evict the successor.
        let successor = FencingToken {
            generation: token.generation.next(),
            worker_id: WorkerId::new(),
            ..token
        };
        router.note_authorized(&successor, t0);
        assert!(!router.fence_is_fresh(&token, t0));
        router.note_fenced(&token);
        assert!(router.fence_is_fresh(&successor, t0));
        router.note_fenced(&successor);
        assert!(!router.fence_is_fresh(&successor, t0));
        router.note_authorized(&successor, t0);
        router.forget_session(successor.session_id);
        assert!(!router.fence_is_fresh(&successor, t0));
    }
}
