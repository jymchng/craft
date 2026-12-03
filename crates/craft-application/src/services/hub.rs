//! [`SubscriptionHub`]: multi-client live fan-out with gap-free replay.
//!
//! The hub is a **delivery mechanism only**. The durable event store is
//! authoritative (ADR 0003); everything the hub pushes live is also readable
//! from the store, and a subscriber that falls behind is told so explicitly
//! rather than being silently skipped.
//!
//! # Replay-to-live handoff
//!
//! [`SubscriptionHub::subscribe`] runs *register, then read*:
//!
//! 1. authorize (`Operation::Subscribe`);
//! 2. **register** the live receiver (a bounded per-subscriber queue) with the
//!    hub, so every event published from now on is buffered;
//! 3. read the committed **high-watermark** `H` from the store;
//! 4. resolve the cursor against `(earliest, H)`: an invalid or expired cursor
//!    is a typed error, `after == H` goes straight to live;
//! 5. replay `(after, H]` from the **durable store** in pages
//!    ([`SubscriptionLimits::replay_page`](super::SubscriptionLimits)), lazily,
//!    as the consumer calls [`Subscription::next`];
//! 6. deliver the buffered live events with `sequence > H`, dropping
//!    duplicates (`<=` the last delivered sequence).
//!
//! Why there is no gap: an event committed before step 3 has `sequence <= H`
//! and is replayed from the store; an event committed after step 3 is
//! published after commit (outbox relay), hence after step 2, hence buffered.
//! Events near the boundary may appear in both sets and are de-duplicated. If
//! the live stream itself shows a hole (relay restart, missed wake-up) a
//! *gap marker* makes the subscriber re-read the missing range from the store
//! instead of trusting the channel.
//!
//! # Backpressure
//!
//! Each subscriber owns a bounded queue guarded by a `std::sync::Mutex`
//! (never held across `.await`). Publishing never blocks: when a queue is
//! full the subscription is **terminated** with
//! [`SubscriptionFrame::ResyncRequired`] carrying the last position the
//! consumer processed, followed by [`SubscriptionFrame::Closed`]. Durable events
//! are never dropped silently and memory per subscriber is bounded by
//! `buffer` events plus `ephemeral_buffer` ephemeral frames.
//!
//! # Ephemeral frames
//!
//! Stream updates (`item.delta`, `tool.execution.output`, `process.output`,
//! `agent.progress`) are delivered live only, through
//! [`SubscriptionHub::publish_ephemeral`] (the hub is the production
//! [`EphemeralSink`]). They are never persisted, never
//! consume a sequence number and are never required to reconstruct state: the
//! item's durable snapshot and the finalizing durable event carry the content.
//! Telemetry-only event types are never delivered.
//!
//! Each subscriber has a separate, small queue for them
//! ([`SubscriptionLimits::ephemeral_buffer`](super::SubscriptionLimits)), so
//! ephemeral traffic can never fill, delay or terminate the durable queue.
//! **Drop policy:** when the ephemeral queue is full the oldest queued update
//! of the *same entity* is dropped (or the oldest overall when the entity has
//! none queued), and the next update delivered for the entity that lost one
//! carries `gap = true`, telling the consumer to refetch the durable snapshot.
//! Publishing never blocks and a stalled subscriber costs at most
//! `ephemeral_buffer` frames of memory.
//!
//! # Capabilities
//!
//! [`required_capability`] names the client capability needed to render an
//! event type. Events a client cannot render are **skipped** in replay and live
//! delivery (they stay readable through `EventService::read_range`). Skipping
//! durable events means a capability-limited stream is a *subsequence* of the
//! log; the `sequence` on each delivered event still identifies its position.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use craft_domain::authz::Operation;
use craft_domain::entities::{CapabilitySet, ClientCapability};
use craft_domain::events::{
    Event, EventCategory, EventDurability, EventKind, EventType, NewEvent, resolve_cursor,
};
use craft_domain::ids::{SessionId, TurnId};
use craft_domain::sequence::Sequence;
use futures::future::BoxFuture;
use tokio::sync::Notify;

use super::context::ServiceContext;
use super::error::{ErrorKind, ServiceError, ServiceResult};
use super::principal::Principal;
use super::relay::{RelaySink, RelaySinkError};
use crate::ports::{EphemeralReceipt, EphemeralRejected, EphemeralSink, EventFilter, StreamKey};

pub use crate::ports::EphemeralEvent;

// ---- public value types -----------------------------------------------------

/// Counters of the hub's ephemeral path (process lifetime, monotonic).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EphemeralStats {
    /// Updates accepted by [`SubscriptionHub::publish_ephemeral`].
    pub published: u64,
    /// Updates queued for a subscriber (one per subscriber and update).
    pub queued: u64,
    /// Queued updates dropped because a subscriber's ephemeral queue was full.
    pub dropped: u64,
    /// Updates published while nobody was subscribed to their session.
    pub unobserved: u64,
}

/// Which events a subscription wants.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubscriptionFilter {
    /// Only these event types (empty: all).
    pub types: Vec<EventKind>,
    /// Only these categories (empty: all). Unknown (opaque) event types match
    /// only when this list is empty.
    pub categories: Vec<EventCategory>,
    /// Only events of this turn.
    pub turn_id: Option<TurnId>,
}

impl SubscriptionFilter {
    /// Whether `event` passes the filter.
    #[must_use]
    pub fn matches(&self, event: &Event) -> bool {
        let env = &event.envelope;
        (self.types.is_empty() || self.types.contains(&env.event_type))
            && (self.categories.is_empty()
                || env
                    .known_type()
                    .is_some_and(|t| self.categories.contains(&t.category())))
            && self.turn_id.is_none_or(|t| env.turn_id == Some(t))
    }

    fn matches_new(&self, event: &NewEvent) -> bool {
        (self.types.is_empty() || self.types.contains(&event.event_type))
            && (self.categories.is_empty()
                || event
                    .known_type()
                    .is_some_and(|t| self.categories.contains(&t.category())))
            && self.turn_id.is_none_or(|t| event.turn_id == Some(t))
    }

    fn store_filter(&self) -> EventFilter {
        EventFilter {
            types: self.types.clone(),
            turn_id: self.turn_id,
            execution_id: None,
            exclude_ephemeral: false,
        }
    }
}

/// The capability a client needs to render `t`, if any.
///
/// Only ephemeral stream frames need a capability
/// ([`ClientCapability::Streaming`]). Durable events are session history and
/// reach every subscriber allowed to see the session: in particular
/// `permission.requested` is delivered whatever the client negotiated, so an
/// observer sees that (and why) the session waits, and an approver sees the
/// prompt. Whether the subscriber may *decide* is an authorization question
/// (`permission.approve` checks the access level), and
/// [`ClientCapability::Approvals`] only governs server-initiated requests such
/// as `permission.request`.
#[must_use]
pub const fn required_capability(t: EventType) -> Option<ClientCapability> {
    match t.durability() {
        EventDurability::EphemeralStream => Some(ClientCapability::Streaming),
        EventDurability::TelemetryOnly | EventDurability::Durable => None,
    }
}

/// Parameters of [`SubscriptionHub::subscribe`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscribeRequest {
    /// Session to follow.
    pub session_id: SessionId,
    /// Resume after this sequence (exclusive); `None` replays from the start.
    pub after_sequence: Option<Sequence>,
    /// Event filter.
    pub filter: SubscriptionFilter,
    /// What the client can render; `None` means everything (SDK / CLI).
    pub capabilities: Option<CapabilitySet>,
    /// Whether to receive ephemeral stream frames (also needs `Streaming`).
    pub include_ephemeral: bool,
}

impl SubscribeRequest {
    /// Follow `session_id` from the beginning with no filter.
    #[must_use]
    pub fn new(session_id: SessionId) -> Self {
        Self {
            session_id,
            after_sequence: None,
            filter: SubscriptionFilter::default(),
            capabilities: None,
            include_ephemeral: false,
        }
    }

    /// Resume after `seq`.
    #[must_use]
    pub fn after(mut self, seq: Sequence) -> Self {
        self.after_sequence = Some(seq);
        self
    }

    /// Restrict events.
    #[must_use]
    pub fn filter(mut self, filter: SubscriptionFilter) -> Self {
        self.filter = filter;
        self
    }

    /// Declare client capabilities.
    #[must_use]
    pub fn capabilities(mut self, caps: CapabilitySet) -> Self {
        self.capabilities = Some(caps);
        self
    }

    /// Receive ephemeral frames.
    #[must_use]
    pub fn with_ephemeral(mut self) -> Self {
        self.include_ephemeral = true;
        self
    }
}

/// Why a subscription asks the client to resynchronize.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResyncReason {
    /// The consumer fell behind its bounded buffer.
    SlowConsumer,
    /// History could not be read from the store (expired, archived, backend
    /// failure): fetch a snapshot and resubscribe.
    HistoryUnavailable,
}

/// Why a subscription ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseReason {
    /// Preceded by a `ResyncRequired` frame.
    Resync,
    /// The session was deleted.
    SessionDeleted,
    /// The hub closed the session's subscriptions.
    SessionClosed(String),
    /// The consumer called [`Subscription::close`].
    Unsubscribed,
}

/// One item of a subscription stream.
#[derive(Debug, Clone, PartialEq)]
pub enum SubscriptionFrame {
    /// A durable, sequenced event.
    Event(Event),
    /// A live-only stream frame.
    Ephemeral(EphemeralEvent),
    /// The consumer must resubscribe `after` this sequence (or fetch a
    /// snapshot). The stream ends with `Closed` next.
    ResyncRequired {
        /// Last position the consumer processed.
        from_sequence: Option<Sequence>,
        /// Why.
        reason: ResyncReason,
    },
    /// The stream is over; `next` returns `None` afterwards.
    Closed {
        /// Why.
        reason: CloseReason,
    },
}

// ---- test hook ---------------------------------------------------------------

/// Points inside `subscribe`/replay where a test may interleave producers.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterleavePoint {
    /// Receiver registered, high-watermark not yet read.
    AfterRegister,
    /// High-watermark read, replay not yet started.
    AfterHighWatermark,
    /// One replay page was read from the store.
    AfterReplayPage,
}

/// Deterministic-scheduler hook used by the adversarial handoff tests.
#[doc(hidden)]
pub trait InterleaveHook: Send + Sync {
    /// Called at `point`; may run arbitrary producer work.
    fn at(&self, point: InterleavePoint) -> BoxFuture<'_, ()>;
}

// ---- shared state ------------------------------------------------------------

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug)]
enum LiveItem {
    Event(Box<Event>),
    /// Events `(after, through]` were not seen live: re-read them.
    Gap {
        after: Option<Sequence>,
        through: Sequence,
    },
}

#[derive(Debug, Default)]
struct SubState {
    live: VecDeque<LiveItem>,
    ephemeral: VecDeque<EphemeralEvent>,
    /// Entities that lost a queued update: the next update delivered for one
    /// of them carries `gap`. Bounded by `GAP_MARKERS_PER_SLOT * eph_cap`.
    eph_gaps: VecDeque<StreamKey>,
    /// Highest sequence the publisher side has seen for this subscriber
    /// (matching the filter or not).
    high_seen: Option<Sequence>,
    first_seen: Option<Sequence>,
    baseline_set: bool,
    terminated: bool,
    closing: Option<CloseReason>,
}

impl SubState {
    /// The sequence the next publish should carry, once known.
    fn expected(&self) -> Option<Sequence> {
        match self.high_seen {
            Some(h) => Some(h.next()),
            None if self.baseline_set => Some(Sequence::FIRST),
            None => None,
        }
    }
}

struct SubShared {
    id: u64,
    session: SessionId,
    filter: SubscriptionFilter,
    capabilities: Option<CapabilitySet>,
    include_ephemeral: bool,
    cap: usize,
    eph_cap: usize,
    state: Mutex<SubState>,
    notify: Notify,
}

impl std::fmt::Debug for SubShared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubShared")
            .field("id", &self.id)
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl SubShared {
    fn can_render(&self, t: Option<EventType>) -> bool {
        match (t.and_then(required_capability), &self.capabilities) {
            (Some(cap), Some(set)) => set.contains(&cap),
            _ => true,
        }
    }

    fn wants(&self, event: &Event) -> bool {
        self.filter.matches(event) && self.can_render(event.envelope.known_type())
    }

    fn terminate(st: &mut SubState) {
        st.terminated = true;
        st.live.clear();
        st.ephemeral.clear();
        st.eph_gaps.clear();
    }

    /// Producer side: offer a durable event.
    fn push_event(&self, ev: &Event) {
        let mut st = lock(&self.state);
        if st.terminated || st.closing.is_some() {
            return;
        }
        let seq = ev.sequence;
        let gap = match st.expected() {
            Some(exp) if seq < exp => return, // duplicate
            Some(exp) if seq > exp => Some(Gap {
                after: exp.get().checked_sub(1).and_then(|n| Sequence::new(n).ok()),
                through: Sequence::new(seq.get().saturating_sub(1)).unwrap_or(seq),
            }),
            _ => None,
        };
        if st.first_seen.is_none() {
            st.first_seen = Some(seq);
        }
        st.high_seen = Some(seq);
        if let Some(g) = gap {
            st.live.push_back(LiveItem::Gap {
                after: g.after,
                through: g.through,
            });
        }
        if self.wants(ev) {
            st.live.push_back(LiveItem::Event(Box::new(ev.clone())));
        }
        if matches!(ev.envelope.known_type(), Some(EventType::SessionDeleted)) {
            st.closing = Some(CloseReason::SessionDeleted);
        }
        if st.live.len() > self.cap {
            Self::terminate(&mut st);
        }
        drop(st);
        self.notify.notify_one();
    }

    /// Producer side: offer a live-only update. Returns whether it was queued
    /// and whether an older queued update had to make room for it.
    fn push_ephemeral(&self, frame: &EphemeralEvent, key: StreamKey) -> EphemeralPush {
        if !self.include_ephemeral
            || !self.can_render(frame.event.known_type())
            || !self.filter.matches_new(&frame.event)
        {
            return EphemeralPush::NotWanted;
        }
        let mut st = lock(&self.state);
        if st.terminated || st.closing.is_some() {
            return EphemeralPush::NotWanted;
        }
        let cap = self.eph_cap.max(1);
        let mut dropped = false;
        if st.ephemeral.len() >= cap {
            // Oldest update of the same entity, else the oldest overall: what
            // stays queued for an entity is always newer than what it lost.
            let victim = st
                .ephemeral
                .iter()
                .position(|f| f.key() == Some(key))
                .unwrap_or(0);
            if let Some(lost) = st.ephemeral.remove(victim).and_then(|f| f.key()) {
                if !st.eph_gaps.contains(&lost) {
                    st.eph_gaps.push_back(lost);
                }
                // Bounded bookkeeping: forgetting a marker is safe because
                // `stream_seq` still exposes the hole to the consumer.
                while st.eph_gaps.len() > cap.saturating_mul(GAP_MARKERS_PER_SLOT) {
                    st.eph_gaps.pop_front();
                }
            }
            dropped = true;
        }
        st.ephemeral.push_back(frame.clone());
        drop(st);
        self.notify.notify_one();
        if dropped {
            EphemeralPush::QueuedAfterDrop
        } else {
            EphemeralPush::Queued
        }
    }

    /// Consumer side: the high-watermark `h` is known; anything published
    /// before it was read is either `<= h` (replayed) or must be repaired.
    fn set_baseline(&self, h: Option<Sequence>) {
        let mut st = lock(&self.state);
        let expected_first = h.map_or(Sequence::FIRST, Sequence::next);
        if let Some(f) = st.first_seen
            && f > expected_first
        {
            let through = Sequence::new(f.get().saturating_sub(1)).unwrap_or(f);
            st.live.push_front(LiveItem::Gap { after: h, through });
        }
        st.high_seen = st.high_seen.max(h);
        st.baseline_set = true;
        if st.live.len() > self.cap {
            Self::terminate(&mut st);
        }
    }
}

struct Gap {
    after: Option<Sequence>,
    through: Sequence,
}

/// Gap markers remembered per ephemeral queue slot.
const GAP_MARKERS_PER_SLOT: usize = 4;

enum EphemeralPush {
    NotWanted,
    Queued,
    QueuedAfterDrop,
}

#[derive(Default)]
struct EphemeralCounters {
    published: AtomicU64,
    queued: AtomicU64,
    dropped: AtomicU64,
    unobserved: AtomicU64,
}

struct HubInner {
    ctx: Arc<ServiceContext>,
    sessions: Mutex<HashMap<SessionId, Vec<Arc<SubShared>>>>,
    next_id: AtomicU64,
    hook: Mutex<Option<Arc<dyn InterleaveHook>>>,
    ephemeral: EphemeralCounters,
}

impl HubInner {
    fn unregister(&self, shared: &SubShared) {
        let mut map = lock(&self.sessions);
        if let Some(v) = map.get_mut(&shared.session) {
            v.retain(|s| s.id != shared.id);
            if v.is_empty() {
                map.remove(&shared.session);
            }
        }
    }

    fn subscribers(&self, session: &SessionId) -> Vec<Arc<SubShared>> {
        lock(&self.sessions)
            .get(session)
            .cloned()
            .unwrap_or_default()
    }

    async fn hook(&self, point: InterleavePoint) {
        let hook = lock(&self.hook).clone();
        if let Some(h) = hook {
            h.at(point).await;
        }
    }
}

// ---- the hub -----------------------------------------------------------------

/// Fan-out of committed events to subscribers. Cheap to share (`Arc`).
pub struct SubscriptionHub {
    inner: Arc<HubInner>,
}

impl std::fmt::Debug for SubscriptionHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubscriptionHub").finish_non_exhaustive()
    }
}

impl SubscriptionHub {
    /// A hub reading history through `ctx`'s event store.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(HubInner {
                ctx,
                sessions: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(1),
                hook: Mutex::new(None),
                ephemeral: EphemeralCounters::default(),
            }),
        })
    }

    /// Install a scheduler hook (tests only).
    #[doc(hidden)]
    pub fn set_interleave_hook(&self, hook: Option<Arc<dyn InterleaveHook>>) {
        *lock(&self.inner.hook) = hook;
    }

    /// Number of live subscriptions of `session`.
    #[must_use]
    pub fn subscriber_count(&self, session: &SessionId) -> usize {
        lock(&self.inner.sessions).get(session).map_or(0, Vec::len)
    }

    /// Total subscriptions (all sessions).
    #[must_use]
    pub fn total_subscribers(&self) -> usize {
        lock(&self.inner.sessions).values().map(Vec::len).sum()
    }

    /// Producer side: offer committed events. Idempotent (duplicates are
    /// dropped per subscriber by sequence), never blocks, never fails.
    /// Telemetry-only types are ignored.
    pub fn publish(&self, events: &[Event]) {
        for ev in events {
            if ev
                .envelope
                .known_type()
                .is_some_and(|t| t.durability() == EventDurability::TelemetryOnly)
            {
                continue;
            }
            for sub in self.inner.subscribers(&ev.session_id()) {
                sub.push_event(ev);
            }
        }
    }

    /// Producer side: offer a live-only stream update to the current
    /// subscribers of its session. Never blocks, never persists, never
    /// consumes a sequence number (see the module docs for the drop policy).
    ///
    /// Fails with `validation` for any event type that is not
    /// [`EventDurability::EphemeralStream`] (durable events must go through the
    /// store; telemetry-only events are never delivered), for a session
    /// mismatch and for `stream_seq == 0`.
    pub fn publish_ephemeral(&self, frame: EphemeralEvent) -> ServiceResult<()> {
        self.offer_ephemeral(&frame).map(|_| ()).map_err(|e| {
            let field = match e {
                EphemeralRejected::SessionMismatch => "session_id",
                EphemeralRejected::Unsequenced => "stream_seq",
                EphemeralRejected::NotEphemeral { .. } => "event_type",
            };
            ServiceError::validation(field, e.to_string())
        })
    }

    fn offer_ephemeral(
        &self,
        frame: &EphemeralEvent,
    ) -> Result<EphemeralReceipt, EphemeralRejected> {
        let key = frame.validate()?;
        let counters = &self.inner.ephemeral;
        counters.published.fetch_add(1, Ordering::Relaxed);
        let mut offered_to = 0;
        for sub in self.inner.subscribers(&frame.session_id) {
            match sub.push_ephemeral(frame, key) {
                EphemeralPush::NotWanted => {}
                EphemeralPush::Queued => offered_to += 1,
                EphemeralPush::QueuedAfterDrop => {
                    offered_to += 1;
                    counters.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        if offered_to == 0 {
            counters.unobserved.fetch_add(1, Ordering::Relaxed);
        } else {
            counters
                .queued
                .fetch_add(offered_to as u64, Ordering::Relaxed);
        }
        Ok(EphemeralReceipt { offered_to })
    }

    /// Counters of the ephemeral path.
    #[must_use]
    pub fn ephemeral_stats(&self) -> EphemeralStats {
        let c = &self.inner.ephemeral;
        EphemeralStats {
            published: c.published.load(Ordering::Relaxed),
            queued: c.queued.load(Ordering::Relaxed),
            dropped: c.dropped.load(Ordering::Relaxed),
            unobserved: c.unobserved.load(Ordering::Relaxed),
        }
    }

    /// Close every subscription of `session` after it drains its queue.
    pub fn close_session(&self, session: &SessionId, reason: &str) {
        for sub in self.inner.subscribers(session) {
            let mut st = lock(&sub.state);
            if st.closing.is_none() {
                st.closing = Some(CloseReason::SessionClosed(reason.to_owned()));
            }
            drop(st);
            sub.notify.notify_one();
        }
    }

    /// Subscribe: register, read the high-watermark, validate the cursor and
    /// return a handle that replays from the store and then goes live. See the
    /// module docs for the algorithm.
    pub async fn subscribe(
        &self,
        principal: &Principal,
        req: SubscribeRequest,
    ) -> ServiceResult<Subscription> {
        let ctx = &self.inner.ctx;
        let cmd = ctx.command(principal, "event.subscribe");
        ctx.traced(
            &cmd,
            Some(req.session_id),
            self.subscribe_inner(principal, req),
        )
        .await
    }

    async fn subscribe_inner(
        &self,
        principal: &Principal,
        req: SubscribeRequest,
    ) -> ServiceResult<Subscription> {
        let ctx = self.inner.ctx.clone();
        ctx.authorize_session(principal, &req.session_id, Operation::Subscribe)
            .await?;
        let limits = ctx.limits.subscription;
        let shared = Arc::new(SubShared {
            id: self.inner.next_id.fetch_add(1, Ordering::Relaxed),
            session: req.session_id,
            filter: req.filter,
            capabilities: req.capabilities,
            include_ephemeral: req.include_ephemeral,
            cap: limits.buffer.max(1),
            eph_cap: limits.ephemeral_buffer.max(1),
            state: Mutex::new(SubState::default()),
            notify: Notify::new(),
        });
        // 1. Register FIRST. From here on every publish is buffered.
        {
            let mut map = lock(&self.inner.sessions);
            let subs = map.entry(req.session_id).or_default();
            if subs.len() >= limits.max_per_session {
                if subs.is_empty() {
                    map.remove(&req.session_id);
                }
                return Err(ServiceError::new(
                    ErrorKind::RateLimited,
                    "too many subscriptions for this session",
                )
                .with_detail("limit", limits.max_per_session as u64));
            }
            subs.push(shared.clone());
        }
        // The handle unregisters on drop, including on every early return.
        let mut sub = Subscription {
            hub: self.inner.clone(),
            shared,
            after: req.after_sequence,
            delivered_through: req.after_sequence,
            reading: None,
            settle: None,
            page: VecDeque::new(),
            frames: VecDeque::new(),
            finished: false,
        };
        self.inner.hook(InterleavePoint::AfterRegister).await;
        // 2. Read the committed high-watermark.
        let session = req.session_id;
        let head = ctx.ports.events.last_sequence(&session).await?;
        self.inner.hook(InterleavePoint::AfterHighWatermark).await;
        let earliest = ctx
            .ports
            .events
            .earliest_available_sequence(&session)
            .await?;
        // 3. Typed cursor errors.
        let resolution = resolve_cursor(req.after_sequence, earliest, head);
        if let Some(err) =
            ServiceError::from_cursor_resolution(req.after_sequence, resolution, head)
        {
            return Err(err);
        }
        // 4. Baseline for live gap detection; replay (after, H] lazily.
        sub.shared.set_baseline(head);
        if let Some(through) = head
            && req.after_sequence.is_none_or(|a| a < through)
        {
            sub.reading = Some(ReadRange {
                after: req.after_sequence,
                through,
            });
        }
        Ok(sub)
    }
}

enum Next {
    Live(LiveItem),
    Ephemeral(Box<EphemeralEvent>),
    Close(CloseReason),
    Idle,
}

#[derive(Debug, Clone, Copy)]
struct ReadRange {
    after: Option<Sequence>,
    through: Sequence,
}

// ---- the subscription handle ---------------------------------------------------

/// A client's view of one session's events: replay, then live.
///
/// Dropping (or [`close`](Self::close)) unregisters from the hub.
/// [`next`](Self::next) is cancel-safe.
pub struct Subscription {
    hub: Arc<HubInner>,
    shared: Arc<SubShared>,
    after: Option<Sequence>,
    /// Highest sequence processed (delivered or deliberately skipped).
    delivered_through: Option<Sequence>,
    reading: Option<ReadRange>,
    settle: Option<Sequence>,
    page: VecDeque<Event>,
    frames: VecDeque<SubscriptionFrame>,
    finished: bool,
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("session", &self.shared.session)
            .field("delivered_through", &self.delivered_through)
            .finish_non_exhaustive()
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.hub.unregister(&self.shared);
    }
}

impl Subscription {
    /// The session followed.
    #[must_use]
    pub fn session_id(&self) -> SessionId {
        self.shared.session
    }

    /// The cursor the subscription started from.
    #[must_use]
    pub const fn started_after(&self) -> Option<Sequence> {
        self.after
    }

    /// Highest sequence processed so far (resume cursor).
    #[must_use]
    pub const fn delivered_through(&self) -> Option<Sequence> {
        self.delivered_through
    }

    /// Events + ephemeral frames currently buffered for this subscriber
    /// (bounded by the configured buffers).
    #[must_use]
    pub fn buffered_len(&self) -> (usize, usize) {
        let st = lock(&self.shared.state);
        (st.live.len(), st.ephemeral.len())
    }

    /// Stop the subscription; the next [`next`](Self::next) yields
    /// `Closed { Unsubscribed }` once.
    pub fn close(&mut self) {
        self.hub.unregister(&self.shared);
        self.page.clear();
        self.reading = None;
        self.frames.clear();
        if !self.finished {
            self.frames.push_back(SubscriptionFrame::Closed {
                reason: CloseReason::Unsubscribed,
            });
        }
    }

    fn resync(&mut self, reason: ResyncReason) {
        self.frames.push_back(SubscriptionFrame::ResyncRequired {
            from_sequence: self.delivered_through,
            reason,
        });
        self.frames.push_back(SubscriptionFrame::Closed {
            reason: CloseReason::Resync,
        });
        self.page.clear();
        self.reading = None;
    }

    fn deliverable(&self, ev: &Event) -> bool {
        self.shared.wants(ev)
    }

    /// The next frame, or `None` after `Closed`.
    pub async fn next(&mut self) -> Option<SubscriptionFrame> {
        loop {
            if let Some(f) = self.frames.pop_front() {
                if matches!(f, SubscriptionFrame::Closed { .. }) {
                    self.finished = true;
                }
                return Some(f);
            }
            if self.finished {
                return None;
            }
            if lock(&self.shared.state).terminated {
                self.resync(ResyncReason::SlowConsumer);
                continue;
            }
            // Replay / gap-repair page in progress.
            if let Some(ev) = self.page.pop_front() {
                if self.deliverable(&ev) {
                    self.delivered_through = Some(ev.sequence);
                    return Some(SubscriptionFrame::Event(ev));
                }
                self.delivered_through = self.delivered_through.max(Some(ev.sequence));
                continue;
            }
            if self.reading.is_none()
                && let Some(t) = self.settle.take()
            {
                self.delivered_through = self.delivered_through.max(Some(t));
            }
            if let Some(range) = self.reading {
                self.read_page(range).await;
                continue;
            }
            // Live.
            let item = {
                let mut st = lock(&self.shared.state);
                if let Some(i) = st.live.pop_front() {
                    Next::Live(i)
                } else if let Some(mut e) = st.ephemeral.pop_front() {
                    // First update delivered for an entity after it lost
                    // queued ones: tell the consumer.
                    if let Some(key) = e.key()
                        && let Some(at) = st.eph_gaps.iter().position(|k| *k == key)
                    {
                        st.eph_gaps.remove(at);
                        e.gap = true;
                    }
                    Next::Ephemeral(Box::new(e))
                } else if let Some(r) = st.closing.clone() {
                    Next::Close(r)
                } else {
                    Next::Idle
                }
            };
            match item {
                Next::Live(LiveItem::Event(ev)) => {
                    let ev = *ev;
                    if self.delivered_through.is_some_and(|d| ev.sequence <= d) {
                        continue;
                    }
                    self.delivered_through = Some(ev.sequence);
                    return Some(SubscriptionFrame::Event(ev));
                }
                Next::Live(LiveItem::Gap { after, through }) => {
                    let after = after.max(self.delivered_through);
                    if after.is_none_or(|a| a < through) {
                        self.reading = Some(ReadRange { after, through });
                    }
                }
                Next::Ephemeral(e) => return Some(SubscriptionFrame::Ephemeral(*e)),
                Next::Close(reason) => {
                    self.frames.push_back(SubscriptionFrame::Closed { reason });
                }
                Next::Idle => self.shared.notify.notified().await,
            }
        }
    }

    async fn read_page(&mut self, range: ReadRange) {
        let ctx = &self.hub.ctx;
        let limit = ctx.limits.subscription.replay_page.max(1);
        let filter = self.shared.filter.store_filter();
        let res = ctx
            .ports
            .events
            .read_range(
                &self.shared.session,
                range.after,
                Some(range.through),
                limit,
                &filter,
            )
            .await;
        match res {
            Ok(events) => {
                let full = events.len() >= limit as usize;
                match (full, events.last()) {
                    (true, Some(last)) => {
                        self.reading = Some(ReadRange {
                            after: Some(last.sequence),
                            through: range.through,
                        });
                    }
                    _ => {
                        self.reading = None;
                        self.settle = Some(range.through);
                    }
                }
                self.page = events.into();
                self.hub.hook(InterleavePoint::AfterReplayPage).await;
            }
            Err(e) => {
                tracing::warn!(
                    component = "application",
                    operation = "event.replay",
                    session_id = %self.shared.session,
                    error = %e,
                    "replay read failed; asking the client to resynchronize"
                );
                self.resync(ResyncReason::HistoryUnavailable);
            }
        }
    }
}

// ---- ephemeral sink ------------------------------------------------------------

impl EphemeralSink for SubscriptionHub {
    fn offer(&self, update: EphemeralEvent) -> Result<EphemeralReceipt, EphemeralRejected> {
        self.offer_ephemeral(&update)
    }
}

// ---- relay sink ----------------------------------------------------------------

#[async_trait]
impl RelaySink for SubscriptionHub {
    async fn deliver(&self, events: &[Event]) -> Result<(), RelaySinkError> {
        self.publish(events);
        Ok(())
    }
}
