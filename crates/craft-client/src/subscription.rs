//! Session event subscriptions (PRD 8.4 / 8.5).
//!
//! [`Client::subscribe_session`](crate::Client::subscribe_session) returns a
//! [`SessionSubscription`], a `Stream` of [`SessionEvent`]s that implements the
//! documented flow: subscribe with the last acknowledged sequence, receive
//! replay batches, see the `Live` switch marker, then live events, with
//!
//! * **deduplication and ordering** by sequence ([`GapDetector`]): consumers
//!   see every event of the subscription's coverage exactly once and in order;
//! * **gap repair**: a batch that skips sequences triggers `event.replay`;
//!   when replay says the cursor expired or is invalid, a fresh snapshot is
//!   fetched (`event.snapshot`), surfaced as [`SessionEvent::Resynced`], and
//!   the subscription continues after the snapshot's sequence;
//! * **automatic reconnection**: when the connection drops the stream yields
//!   [`SessionEvent::Reconnecting`]; once the client is back and has resumed
//!   (`client.hello` with `resume_client_id`, `auth.authenticate`,
//!   `session.subscribe` from the last delivered sequence) it yields
//!   [`SessionEvent::Reconnected`]. There are never silent gaps;
//! * **batched acknowledgements** (`event.ack`) of what the *consumer has
//!   polled*, so a crashed consumer re-receives unprocessed events;
//! * **bounded buffering**: see the slow-consumer policy below.
//!
//! # Live stream updates
//!
//! When the connection negotiated the `streaming` capability the server also
//! sends `stream.notify`: token deltas, tool and process output, agent
//! progress. They surface as [`SessionEvent::Stream`], interleaved with the
//! durable events in arrival order. They are **live-only and best effort**:
//!
//! * they are not part of the sequence space: they never advance
//!   [`SessionSubscription::last_sequence`], are never acknowledged and are
//!   never replayed, neither after a reconnect nor to a late subscriber;
//! * duplicates are dropped by `stream_seq`
//!   ([`StreamSequencer`](craft_protocol::events::StreamSequencer));
//! * whenever updates of an entity were lost (dropped by the server for a
//!   slow connection, dropped here because the consumer did not poll, lost
//!   across a reconnect, or simply produced before the subscription started)
//!   the next update of that entity is delivered with `gap == true`. Treat it
//!   as "refetch the durable snapshot" (`item.get`), or wait for the
//!   finalizing durable event, which always carries the full content.
//!   [`ItemTextTracker`](crate::ItemTextTracker) implements exactly that.
//! * they never apply backpressure: when the buffers of this subscription are
//!   full a stream update is dropped
//!   ([`SessionSubscription::stream_updates_dropped`]) instead of delaying
//!   durable events or other traffic.
//!
//! # Slow-consumer policy
//!
//! Two bounded buffers sit between the socket and the consumer: a queue of
//! batches (`route_buffer`) and a queue of events (`buffer`). When the
//! consumer stops polling, both fill; the connection's reader task then
//! **waits** (applying backpressure to the socket, which also delays other
//! traffic on this connection) for at most `slow_consumer_timeout`. If space
//! does not appear, the subscription is closed: the stream yields the buffered
//! events and then [`SubscriptionError::SlowConsumer`]. Memory never grows
//! beyond the configured bounds. Resubscribe from the last processed sequence
//! to continue.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use craft_protocol::dto::SessionSnapshot;
use craft_protocol::error::ErrorKind;
use craft_protocol::events::{
    AckParams, BatchOutcome, BatchPreferences, EventBatch, EventEnvelope, EventFilter, GapDetector,
    ReplayParams, StreamNotifyParams, StreamObservation, StreamSequencer, StreamUpdate,
    SubscribeParams, SubscriptionPhase,
};
use craft_protocol::ids::{SessionId, SubscriptionId};
use craft_protocol::jsonrpc::{Notification, RequestMeta};
use craft_protocol::methods::{
    EventSnapshotParams, Method, Request as TypedRequest, Response as TypedResponse,
    SessionUnsubscribeParams,
};
use futures::Stream;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::client::Client;
use crate::engine::{Core, LinkState};
use crate::error::{ClientError, SubscriptionError};
use crate::link::{Link, lock};
use crate::options::CallOptions;

/// When to acknowledge events (`event.ack`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AckMode {
    /// The SDK acknowledges the highest sequence the consumer has polled.
    Auto(AckPolicy),
    /// Never acknowledge automatically; call [`SessionSubscription::ack`].
    Manual,
}

/// Batching of automatic acknowledgements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AckPolicy {
    /// Acknowledge after this many newly polled events...
    pub every_events: u32,
    /// ...or after this long, whichever comes first.
    pub max_delay: Duration,
}

impl Default for AckPolicy {
    fn default() -> Self {
        Self {
            every_events: 50,
            max_delay: Duration::from_secs(2),
        }
    }
}

/// Options of [`Client::subscribe_session`](crate::Client::subscribe_session).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SubscribeOptions {
    /// Last sequence the caller has already processed. Events after it are
    /// replayed. `None` starts at the current head (live only).
    pub after_sequence: Option<u64>,
    /// Server-side event filter.
    pub filter: Option<EventFilter>,
    /// Batch size hints.
    pub batch: Option<BatchPreferences>,
    /// Acknowledgement behaviour.
    pub ack: AckMode,
    /// Events buffered towards the consumer.
    pub buffer: usize,
    /// Batches buffered between the connection reader and the subscription.
    pub route_buffer: usize,
    /// How long the reader may wait for buffer space before the subscription
    /// is closed with [`SubscriptionError::SlowConsumer`].
    pub slow_consumer_timeout: Duration,
    /// Recover from `cursor_expired` / `cursor_invalid` by fetching a snapshot
    /// and continuing after it. When false those errors end the subscription.
    pub resync_with_snapshot: bool,
    /// Consecutive failed repair attempts (replays, resubscriptions) before
    /// the subscription ends with an error.
    pub max_recovery_attempts: u32,
}

impl Default for SubscribeOptions {
    fn default() -> Self {
        Self {
            after_sequence: None,
            filter: None,
            batch: None,
            ack: AckMode::Auto(AckPolicy::default()),
            buffer: 1024,
            route_buffer: 64,
            slow_consumer_timeout: Duration::from_secs(10),
            resync_with_snapshot: true,
            max_recovery_attempts: 5,
        }
    }
}

impl SubscribeOptions {
    /// Starts after `sequence` (replaying everything newer).
    #[must_use]
    pub fn after_sequence(mut self, sequence: u64) -> Self {
        self.after_sequence = Some(sequence);
        self
    }

    /// Sets a server-side filter.
    #[must_use]
    pub fn filter(mut self, filter: EventFilter) -> Self {
        self.filter = Some(filter);
        self
    }

    /// Sets the acknowledgement mode.
    #[must_use]
    pub fn ack(mut self, ack: AckMode) -> Self {
        self.ack = ack;
        self
    }

    /// Sets the consumer-side event buffer.
    #[must_use]
    pub fn buffer(mut self, events: usize) -> Self {
        self.buffer = events.max(1);
        self
    }

    /// Sets the batch buffer between reader and subscription.
    #[must_use]
    pub fn route_buffer(mut self, batches: usize) -> Self {
        self.route_buffer = batches.max(1);
        self
    }

    /// Sets the slow-consumer timeout.
    #[must_use]
    pub fn slow_consumer_timeout(mut self, timeout: Duration) -> Self {
        self.slow_consumer_timeout = timeout;
        self
    }
}

/// Why a snapshot replaced event replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResyncReason {
    /// History before the cursor was compacted (`cursor_expired`).
    CursorExpired,
    /// The cursor is not valid for this session (`cursor_invalid`).
    CursorInvalid,
}

/// One item of a [`SessionSubscription`].
#[derive(Debug, Clone)]
#[non_exhaustive]
// Items are produced and consumed one at a time; boxing every event would add
// an allocation per event for no benefit.
#[allow(clippy::large_enum_variant)]
pub enum SessionEvent {
    /// A durable event, delivered once and in sequence order.
    Event(EventEnvelope),
    /// A live-only stream update (token delta, tool or process output, agent
    /// progress). Best effort, never replayed, outside the sequence space;
    /// only delivered when the connection negotiated `streaming`. `gap ==
    /// true` means earlier updates of the same entity were lost: refetch the
    /// durable snapshot. See the [module documentation](self).
    Stream(StreamUpdate),
    /// Replay finished and live delivery began (the `phase: live` marker).
    Live {
        /// Highest sequence covered when the switch happened.
        head_sequence: u64,
    },
    /// The connection was lost; the client is reconnecting.
    Reconnecting {
        /// Reconnect attempt number (0 when the loss was just noticed).
        attempt: u32,
        /// Why the connection ended.
        cause: String,
    },
    /// The connection is back and the subscription resumed after
    /// `resumed_after`; no event between that sequence and the next delivered
    /// one is missing.
    Reconnected {
        /// The last sequence delivered before the interruption.
        resumed_after: u64,
    },
    /// Replay was impossible, so state was rebuilt from a snapshot. Events up
    /// to `snapshot.last_event_sequence` are *not* delivered individually;
    /// events after it are.
    Resynced {
        /// What made replay impossible.
        reason: ResyncReason,
        /// The fresh snapshot.
        snapshot: Box<SessionSnapshot>,
    },
}

/// Facts about the server-side subscription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionInfo {
    /// The subscription id (changes after a reconnect).
    pub subscription_id: SubscriptionId,
    /// The session.
    pub session_id: SessionId,
    /// The cursor the subscription started from.
    pub after_sequence: u64,
    /// Highest sequence covered by the replay phase when subscribing.
    pub replayed_through: u64,
    /// The server suggests fetching a snapshot instead of replaying.
    pub snapshot_recommended: bool,
}

// ----- routing of inbound batches ---------------------------------------------

pub(crate) struct RouteShared {
    sub_id: Mutex<Option<SubscriptionId>>,
    overflowed: AtomicBool,
    slow_timeout: Duration,
    /// Stream updates dropped on this side because a buffer was full.
    stream_dropped: AtomicU64,
}

/// What the connection reader hands to a subscription.
enum RouteMsg {
    /// A durable batch: never dropped (the reader waits for space).
    Batch(EventBatch),
    /// Live-only updates: dropped when there is no space.
    Stream(StreamNotifyParams),
}

impl RouteShared {
    fn sub_id(&self) -> Option<SubscriptionId> {
        lock(&self.sub_id).clone()
    }

    fn set_sub_id(&self, id: SubscriptionId) {
        *lock(&self.sub_id) = Some(id);
    }

    /// While (re)subscribing the new id is unknown: accept everything for the
    /// session, the subscription filters by id once it is known.
    fn clear_sub_id(&self) {
        *lock(&self.sub_id) = None;
    }
}

struct RouteEntry {
    session_id: SessionId,
    tx: mpsc::Sender<RouteMsg>,
    shared: Arc<RouteShared>,
}

/// Registry of live subscriptions on a client; survives reconnects.
#[derive(Default)]
pub(crate) struct Routes {
    map: Mutex<HashMap<u64, RouteEntry>>,
    next: AtomicU64,
}

impl Routes {
    fn register(
        &self,
        session_id: SessionId,
        capacity: usize,
        slow_timeout: Duration,
    ) -> (u64, mpsc::Receiver<RouteMsg>, Arc<RouteShared>) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let shared = Arc::new(RouteShared {
            sub_id: Mutex::new(None),
            overflowed: AtomicBool::new(false),
            slow_timeout,
            stream_dropped: AtomicU64::new(0),
        });
        lock(&self.map).insert(
            id,
            RouteEntry {
                session_id,
                tx,
                shared: shared.clone(),
            },
        );
        (id, rx, shared)
    }

    fn remove(&self, id: u64) {
        lock(&self.map).remove(&id);
    }

    pub(crate) fn len(&self) -> usize {
        lock(&self.map).len()
    }

    /// Delivers a batch to the matching subscriptions, in order. Waits for
    /// buffer space up to each subscription's slow-consumer timeout, then
    /// closes that subscription (see the module docs).
    pub(crate) async fn dispatch(&self, batch: EventBatch) {
        let targets: Vec<(u64, mpsc::Sender<RouteMsg>, Arc<RouteShared>)> = lock(&self.map)
            .iter()
            .filter(|(_, route)| route.session_id == batch.session_id)
            .filter(
                |(_, route)| match (&batch.subscription_id, route.shared.sub_id()) {
                    // A route that is still subscribing has no id yet and keeps
                    // everything for its session; the subscription filters later.
                    (Some(batch_id), Some(route_id)) => *batch_id == route_id,
                    _ => true,
                },
            )
            .map(|(id, route)| (*id, route.tx.clone(), route.shared.clone()))
            .collect();
        for (id, tx, shared) in targets {
            let msg = RouteMsg::Batch(batch.clone());
            match tokio::time::timeout(shared.slow_timeout, tx.send(msg)).await {
                Ok(Ok(())) => {}
                Ok(Err(_closed)) => self.remove(id),
                Err(_elapsed) => {
                    tracing::warn!(
                        session_id = %batch.session_id,
                        waited = ?shared.slow_timeout,
                        "slow consumer: closing subscription instead of buffering without bound"
                    );
                    shared.overflowed.store(true, Ordering::SeqCst);
                    self.remove(id);
                }
            }
        }
    }
}

impl Routes {
    /// Offers live-only stream updates to the matching subscriptions without
    /// ever waiting: a subscription whose buffer is full loses them. The
    /// subscription notices through `stream_seq` and reports `gap`.
    pub(crate) fn dispatch_stream(&self, params: &StreamNotifyParams) {
        let map = lock(&self.map);
        for route in map.values() {
            if route.session_id != params.session_id {
                continue;
            }
            if let (Some(theirs), Some(ours)) = (&params.subscription_id, route.shared.sub_id())
                && *theirs != ours
            {
                continue;
            }
            if route.tx.try_send(RouteMsg::Stream(params.clone())).is_err() {
                route
                    .shared
                    .stream_dropped
                    .fetch_add(params.updates.len() as u64, Ordering::Relaxed);
            }
        }
    }
}

struct RouteGuard {
    core: Arc<Core>,
    id: u64,
    armed: bool,
}

impl RouteGuard {
    fn new(core: Arc<Core>, id: u64) -> Self {
        Self {
            core,
            id,
            armed: true,
        }
    }

    /// Hands responsibility for removing the route to another owner.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RouteGuard {
    fn drop(&mut self) {
        if self.armed {
            self.core.routes.remove(self.id);
        }
    }
}

// ----- the subscription handle -----------------------------------------------

/// A stream of [`SessionEvent`]s for one session. Created by
/// [`Client::subscribe_session`](crate::Client::subscribe_session).
///
/// The stream ends after yielding at most one `Err`. Dropping it (or calling
/// [`SessionSubscription::close`]) unsubscribes on the server.
pub struct SessionSubscription {
    rx: mpsc::Receiver<SessionEvent>,
    terminal: Arc<Mutex<Option<SubscriptionError>>>,
    delivered: Arc<AtomicU64>,
    info: SubscriptionInfo,
    cancel: CancellationToken,
    done: Option<oneshot::Receiver<()>>,
    session_id: SessionId,
    client: Client,
    finished: bool,
    /// Wakes the background task when enough events were polled to ack.
    ack_signal: Arc<Notify>,
    ack_every: Option<u64>,
    last_signalled: u64,
    route: Arc<RouteShared>,
}

impl std::fmt::Debug for SessionSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionSubscription")
            .field("session_id", &self.session_id)
            .field("delivered", &self.delivered.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl SessionSubscription {
    /// Facts about the subscription as established initially.
    #[must_use]
    pub fn info(&self) -> &SubscriptionInfo {
        &self.info
    }

    /// The session this subscription follows.
    #[must_use]
    pub fn session_id(&self) -> &SessionId {
        &self.session_id
    }

    /// The highest sequence handed to the consumer so far. Persist it to
    /// resume later with [`SubscribeOptions::after_sequence`].
    #[must_use]
    pub fn last_sequence(&self) -> u64 {
        self.delivered.load(Ordering::SeqCst)
    }

    /// Live stream updates this subscription dropped locally because its
    /// buffers were full (the consumer was not polling fast enough). Each
    /// affected entity's next update is delivered with `gap == true`.
    #[must_use]
    pub fn stream_updates_dropped(&self) -> u64 {
        self.route.stream_dropped.load(Ordering::Relaxed)
    }

    /// Acknowledges `sequence` explicitly (`event.ack`); for [`AckMode::Manual`].
    ///
    /// # Errors
    ///
    /// Any [`ClientError`] of the call.
    pub async fn ack(&self, sequence: u64) -> Result<u64, ClientError> {
        let params = AckParams {
            session_id: self.session_id.clone(),
            subscription_id: Some(self.info.subscription_id.clone()),
            sequence,
        };
        match self.client.call(TypedRequest::EventAck(params)).await? {
            TypedResponse::EventAck(result) => Ok(result.last_acknowledged_sequence),
            other => Err(ClientError::Protocol(format!(
                "unexpected response {} to event.ack",
                other.method()
            ))),
        }
    }

    /// Closes the subscription: flushes the final acknowledgement, unsubscribes
    /// on the server and waits (bounded) for the background task to finish.
    pub async fn close(mut self) {
        self.cancel.cancel();
        if let Some(done) = self.done.take() {
            let _ = tokio::time::timeout(Duration::from_secs(3), done).await;
        }
    }
}

impl Drop for SessionSubscription {
    fn drop(&mut self) {
        // The background task flushes the acknowledgement, unsubscribes and
        // removes its route.
        self.cancel.cancel();
    }
}

impl Stream for SessionSubscription {
    type Item = Result<SessionEvent, SubscriptionError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.finished {
            return Poll::Ready(None);
        }
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(event)) => {
                match &event {
                    SessionEvent::Event(e) => {
                        let delivered = e
                            .sequence
                            .max(self.delivered.fetch_max(e.sequence, Ordering::SeqCst));
                        if let Some(every) = self.ack_every
                            && delivered.saturating_sub(self.last_signalled) >= every
                        {
                            self.last_signalled = delivered;
                            self.ack_signal.notify_one();
                        }
                    }
                    SessionEvent::Resynced { snapshot, .. } => {
                        self.delivered
                            .fetch_max(snapshot.last_event_sequence, Ordering::SeqCst);
                    }
                    _ => {}
                }
                Poll::Ready(Some(Ok(event)))
            }
            Poll::Ready(None) => {
                self.finished = true;
                let terminal = lock(&self.terminal).take();
                Poll::Ready(terminal.map(Err))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

// ----- the background task -----------------------------------------------------

enum Exit {
    /// The consumer dropped or closed the subscription.
    Cancelled,
    /// The whole client is shutting down.
    ClientClosed,
    /// The subscription ended with an error.
    Failed(SubscriptionError),
}

struct SubTask {
    core: Arc<Core>,
    session_id: SessionId,
    opts: SubscribeOptions,
    route_id: u64,
    rx: mpsc::Receiver<RouteMsg>,
    shared: Arc<RouteShared>,
    out: mpsc::Sender<SessionEvent>,
    gaps: GapDetector,
    /// Duplicate and loss detection of live stream updates.
    streams: StreamSequencer,
    cursor_known: bool,
    live_marked: bool,
    acked: u64,
    delivered: Arc<AtomicU64>,
    cancel: CancellationToken,
    link: Arc<Link>,
    last_reconnect_attempt: Option<u32>,
    info: Option<SubscriptionInfo>,
    ack_signal: Arc<Notify>,
}

fn is_cursor_error(error: &ClientError) -> Option<ResyncReason> {
    match error.kind() {
        Some(ErrorKind::CursorExpired) => Some(ResyncReason::CursorExpired),
        Some(ErrorKind::CursorInvalid) => Some(ResyncReason::CursorInvalid),
        _ => None,
    }
}

fn to_subscription_error(error: ClientError) -> SubscriptionError {
    match error {
        ClientError::Rpc(e) => SubscriptionError::Rejected(e),
        ClientError::Subscription(e) => e,
        other => SubscriptionError::ConnectionClosed(other.to_string()),
    }
}

impl SubTask {
    fn cursor(&self) -> Option<u64> {
        self.cursor_known.then(|| self.gaps.last_sequence())
    }

    /// Sends an event to the consumer. `false` when the consumer is gone or
    /// the task was cancelled.
    async fn emit(&self, event: SessionEvent) -> bool {
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => false,
            () = self.core.root.cancelled() => false,
            sent = self.out.send(event) => sent.is_ok(),
        }
    }

    /// `session.subscribe`, repairing expired cursors with a snapshot.
    async fn establish(&mut self) -> Result<(), ClientError> {
        let mut resyncs = 0;
        self.shared.clear_sub_id();
        loop {
            let params = SubscribeParams {
                session_id: self.session_id.clone(),
                after_sequence: self.cursor(),
                filter: self.opts.filter.clone(),
                batch: self.opts.batch.clone(),
            };
            let outcome = self
                .core
                .call_detailed(
                    TypedRequest::SessionSubscribe(params),
                    CallOptions::default(),
                )
                .await;
            match outcome {
                Ok(done) => {
                    let TypedResponse::SessionSubscribe(result) = done.response else {
                        return Err(ClientError::Protocol(
                            "unexpected response to session.subscribe".into(),
                        ));
                    };
                    self.shared.set_sub_id(result.subscription_id.clone());
                    // A new server-side subscription: whatever was in flight
                    // on the old one is gone. Forgetting the per-entity
                    // positions makes the first update of every entity still
                    // streaming surface with `gap`, so consumers rebuild from
                    // durable state.
                    self.streams.reset();
                    if !self.cursor_known {
                        self.gaps.reset(result.after_sequence);
                        self.cursor_known = true;
                    }
                    self.live_marked = false;
                    if self.info.is_none() {
                        self.info = Some(SubscriptionInfo {
                            subscription_id: result.subscription_id,
                            session_id: self.session_id.clone(),
                            after_sequence: result.after_sequence,
                            replayed_through: result.replayed_through,
                            snapshot_recommended: result.snapshot_recommended,
                        });
                    }
                    return Ok(());
                }
                Err(error) => match is_cursor_error(&error) {
                    Some(reason) if self.opts.resync_with_snapshot && resyncs < 1 => {
                        resyncs += 1;
                        self.resync(reason).await?;
                    }
                    _ => return Err(error),
                },
            }
        }
    }

    /// Replaces replay with a snapshot: `event.snapshot`, rebase the detector.
    async fn resync(&mut self, reason: ResyncReason) -> Result<(), ClientError> {
        let params = EventSnapshotParams {
            session_id: self.session_id.clone(),
            max_turns: None,
            max_items: None,
        };
        let done = self
            .core
            .call_detailed(TypedRequest::EventSnapshot(params), CallOptions::default())
            .await?;
        let TypedResponse::EventSnapshot(result) = done.response else {
            return Err(ClientError::Protocol(
                "unexpected response to event.snapshot".into(),
            ));
        };
        let snapshot = result.snapshot;
        self.gaps.reset(snapshot.last_event_sequence);
        self.cursor_known = true;
        let sequence = snapshot.last_event_sequence;
        let delivered = self.emit(SessionEvent::Resynced {
            reason,
            snapshot: Box::new(snapshot),
        });
        if !delivered.await {
            return Err(ClientError::Closed);
        }
        tracing::info!(session_id = %self.session_id, sequence, ?reason, "subscription resynced from snapshot");
        Ok(())
    }

    /// Hands live stream updates to the consumer without ever waiting.
    /// `false` when the consumer is gone.
    fn deliver_stream(&mut self, params: StreamNotifyParams) -> bool {
        for mut update in params.updates {
            match self.streams.observe(&update) {
                StreamObservation::Duplicate => continue,
                StreamObservation::Loss { .. } => update.gap = true,
                StreamObservation::Fresh | StreamObservation::Untracked => {}
            }
            let key = update.entity_key();
            match self.out.try_send(SessionEvent::Stream(update)) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => {
                    // The consumer is not polling: drop, and forget the
                    // entity so its next update reports the loss.
                    self.shared.stream_dropped.fetch_add(1, Ordering::Relaxed);
                    if let Some(key) = key {
                        self.streams.forget(&key);
                    }
                }
                Err(mpsc::error::TrySendError::Closed(_)) => return false,
            }
        }
        true
    }

    /// Delivers the fresh events of an accepted batch.
    async fn deliver(&self, fresh: Vec<EventEnvelope>) -> bool {
        for event in fresh {
            if !self.emit(SessionEvent::Event(event)).await {
                return false;
            }
        }
        true
    }

    /// Applies one batch (from the wire or from an `event.replay` answer).
    /// `Ok(false)` means the consumer is gone.
    async fn apply(&mut self, batch: &EventBatch) -> Result<bool, SubscriptionError> {
        batch.validate().map_err(SubscriptionError::InvalidBatch)?;
        let last = self.gaps.last_sequence();
        let fresh: Vec<EventEnvelope> = if batch.after_sequence > last {
            // Includes empty marker batches, which the detector classifies as
            // duplicates because they cover nothing.
            if !self.recover_gap(last + 1, batch.through_sequence).await? {
                return Ok(false);
            }
            Vec::new()
        } else {
            match self.gaps.process_batch(batch) {
                BatchOutcome::Accepted { fresh } => fresh.into_iter().cloned().collect(),
                BatchOutcome::Duplicate => {
                    tracing::debug!(through = batch.through_sequence, "dropping duplicate batch");
                    Vec::new()
                }
                BatchOutcome::Gap(gap) => {
                    if !self
                        .recover_gap(gap.expected, batch.through_sequence)
                        .await?
                    {
                        return Ok(false);
                    }
                    Vec::new()
                }
            }
        };
        if !self.deliver(fresh).await {
            return Ok(false);
        }
        // Only switch to live once the batch is actually covered (a postponed
        // repair leaves the hole open).
        if batch.phase == SubscriptionPhase::Live
            && !self.live_marked
            && self.gaps.last_sequence() >= batch.after_sequence
        {
            self.live_marked = true;
            let head = self.gaps.last_sequence();
            if !self
                .emit(SessionEvent::Live {
                    head_sequence: head,
                })
                .await
            {
                return Ok(false);
            }
        }
        self.maybe_ack(false);
        Ok(true)
    }

    /// Repairs a hole: `event.replay` from the last delivered sequence until
    /// `target` is covered; falls back to a snapshot when the cursor is no
    /// longer valid.
    async fn recover_gap(&mut self, expected: u64, target: u64) -> Result<bool, SubscriptionError> {
        tracing::info!(session_id = %self.session_id, expected, target, "sequence gap detected; requesting replay");
        let mut attempts = 0;
        while self.gaps.last_sequence() < target {
            if attempts >= self.opts.max_recovery_attempts {
                return Err(SubscriptionError::GapUnrecoverable {
                    last_sequence: self.gaps.last_sequence(),
                    reason: format!("replay did not cover sequence {target}"),
                });
            }
            attempts += 1;
            let mut params: ReplayParams = self.gaps.replay_request(self.session_id.clone());
            params.filter = self.opts.filter.clone();
            let before = self.gaps.last_sequence();
            match self
                .core
                .call_detailed(TypedRequest::EventReplay(params), CallOptions::default())
                .await
            {
                Ok(done) => {
                    let TypedResponse::EventReplay(result) = done.response else {
                        return Err(SubscriptionError::GapUnrecoverable {
                            last_sequence: before,
                            reason: "unexpected response to event.replay".into(),
                        });
                    };
                    let batch = EventBatch {
                        subscription_id: self.shared.sub_id(),
                        session_id: self.session_id.clone(),
                        phase: SubscriptionPhase::Replay,
                        after_sequence: result.after_sequence,
                        through_sequence: result.through_sequence,
                        events: result.events,
                    };
                    batch.validate().map_err(SubscriptionError::InvalidBatch)?;
                    let fresh: Vec<EventEnvelope> = match self.gaps.process_batch(&batch) {
                        BatchOutcome::Accepted { fresh } => fresh.into_iter().cloned().collect(),
                        BatchOutcome::Duplicate | BatchOutcome::Gap(_) => Vec::new(),
                    };
                    if !self.deliver(fresh).await {
                        return Ok(false);
                    }
                    if self.gaps.last_sequence() == before && !result.has_more {
                        // The server's head is behind what the batch claimed;
                        // let a later batch or the reconnect path reconcile.
                        return Err(SubscriptionError::GapUnrecoverable {
                            last_sequence: before,
                            reason: "replay made no progress".into(),
                        });
                    }
                }
                Err(error) => {
                    if let Some(reason) = is_cursor_error(&error)
                        && self.opts.resync_with_snapshot
                    {
                        self.resync(reason).await.map_err(to_subscription_error)?;
                    } else if error.is_retryable() || matches!(error, ClientError::Closed) {
                        // Transient: the next batch re-triggers repair, and a
                        // reconnect resubscribes from the last sequence.
                        tracing::warn!(%error, "gap repair postponed");
                        return Ok(true);
                    } else {
                        return Err(to_subscription_error(error));
                    }
                }
            }
        }
        self.maybe_ack(false);
        Ok(true)
    }

    /// Sends a batched `event.ack` as a notification (never blocks).
    fn maybe_ack(&mut self, timer: bool) {
        let AckMode::Auto(policy) = &self.opts.ack else {
            return;
        };
        let want = self.delivered.load(Ordering::SeqCst);
        if want <= self.acked {
            return;
        }
        if !timer && want - self.acked < u64::from(policy.every_events.max(1)) {
            return;
        }
        self.send_ack(want);
    }

    fn send_ack(&mut self, sequence: u64) {
        let Some(link) = self.core.current_link_now() else {
            return;
        };
        let params = AckParams {
            session_id: self.session_id.clone(),
            subscription_id: self.shared.sub_id(),
            sequence,
        };
        let notification =
            Notification::new(Method::EventAck.as_str(), serde_json::to_value(params).ok());
        if link.try_send_control(notification.into()) {
            self.acked = sequence;
        }
    }

    /// After a reconnect: resubscribe from the last delivered sequence.
    async fn resubscribe(&mut self) -> Result<(), Exit> {
        let mut failures: u32 = 0;
        loop {
            match self.establish().await {
                Ok(()) => return Ok(()),
                Err(ClientError::Closed) if self.core.root.is_cancelled() => {
                    return Err(Exit::ClientClosed);
                }
                Err(error)
                    if error.is_retryable() || matches!(error, ClientError::Transport(_)) =>
                {
                    failures += 1;
                    if failures > self.opts.max_recovery_attempts {
                        return Err(Exit::Failed(to_subscription_error(error)));
                    }
                    tracing::debug!(%error, failures, "resubscribe failed; retrying");
                    tokio::select! {
                        biased;
                        () = self.cancel.cancelled() => return Err(Exit::Cancelled),
                        () = self.core.root.cancelled() => return Err(Exit::ClientClosed),
                        () = tokio::time::sleep(self.core.cfg.reconnect.backoff().delay(failures - 1)) => {}
                    }
                }
                Err(error) => return Err(Exit::Failed(to_subscription_error(error))),
            }
        }
    }

    async fn notify_reconnecting(&mut self, attempt: u32, cause: &str) -> bool {
        if self.last_reconnect_attempt == Some(attempt) {
            return true;
        }
        self.last_reconnect_attempt = Some(attempt);
        self.emit(SessionEvent::Reconnecting {
            attempt,
            cause: cause.to_owned(),
        })
        .await
    }

    async fn pump(&mut self) -> Exit {
        let mut link_rx = self.core.watch();
        // The connection may have been replaced between establishing the
        // subscription and starting this loop (the actor is spawned
        // asynchronously): evaluate the current state once up front instead of
        // waiting for a change that already happened.
        link_rx.mark_changed();
        let ack_period = match &self.opts.ack {
            AckMode::Auto(policy) => policy.max_delay.max(Duration::from_millis(10)),
            AckMode::Manual => Duration::from_secs(3600),
        };
        let mut ack_tick = tokio::time::interval(ack_period);
        ack_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut dead_noted = false;
        let ack_signal = self.ack_signal.clone();
        loop {
            let link_dead = self.link.dead.clone();
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => return Exit::Cancelled,
                () = self.core.root.cancelled() => return Exit::ClientClosed,
                msg = self.rx.recv() => {
                    let Some(msg) = msg else {
                        return if self.shared.overflowed.load(Ordering::SeqCst) {
                            Exit::Failed(SubscriptionError::SlowConsumer {
                                waited: self.shared.slow_timeout,
                            })
                        } else {
                            Exit::Failed(SubscriptionError::ConnectionClosed("event route closed".into()))
                        };
                    };
                    let batch = match msg {
                        RouteMsg::Batch(batch) => batch,
                        RouteMsg::Stream(params) => {
                            if let (Some(theirs), Some(current)) = (&params.subscription_id, self.shared.sub_id())
                                && *theirs != current
                            {
                                tracing::debug!("dropping stream updates of a previous subscription");
                                continue;
                            }
                            if !self.deliver_stream(params) {
                                return Exit::Cancelled;
                            }
                            continue;
                        }
                    };
                    if let (Some(batch_id), Some(current)) = (&batch.subscription_id, self.shared.sub_id())
                        && *batch_id != current
                    {
                        tracing::debug!("dropping batch of a previous subscription");
                        continue;
                    }
                    match self.apply(&batch).await {
                        Ok(true) => {}
                        Ok(false) => return Exit::Cancelled,
                        Err(error) => return Exit::Failed(error),
                    }
                }
                () = link_dead.cancelled(), if !dead_noted => {
                    dead_noted = true;
                    if !self.notify_reconnecting(0, "connection lost").await {
                        return Exit::Cancelled;
                    }
                }
                changed = link_rx.changed() => {
                    if changed.is_err() {
                        return Exit::Failed(SubscriptionError::ConnectionClosed("client closed".into()));
                    }
                    let state = link_rx.borrow_and_update().clone();
                    match state {
                        LinkState::Connected(link) if link.generation != self.link.generation => {
                            if !self.notify_reconnecting(0, "connection replaced").await {
                                return Exit::Cancelled;
                            }
                            self.link = link;
                            dead_noted = false;
                            let resumed_after = self.gaps.last_sequence();
                            if let Err(exit) = self.resubscribe().await {
                                return exit;
                            }
                            self.last_reconnect_attempt = None;
                            if !self.emit(SessionEvent::Reconnected { resumed_after }).await {
                                return Exit::Cancelled;
                            }
                        }
                        LinkState::Connected(_) => {}
                        LinkState::Reconnecting { attempt, cause } => {
                            if !self.notify_reconnecting(attempt, &cause).await {
                                return Exit::Cancelled;
                            }
                        }
                        LinkState::Closed(cause) => {
                            return Exit::Failed(SubscriptionError::ConnectionClosed(cause.describe()));
                        }
                    }
                }
                () = ack_signal.notified() => self.maybe_ack(false),
                _ = ack_tick.tick() => self.maybe_ack(true),
            }
        }
    }

    /// Best-effort goodbye after the consumer left: flush the ack, unsubscribe.
    async fn say_goodbye(&mut self) {
        let want = self.delivered.load(Ordering::SeqCst);
        if matches!(self.opts.ack, AckMode::Auto(_)) && want > self.acked {
            self.send_ack(want);
        }
        let Some(link) = self.core.current_link_now() else {
            return;
        };
        let request = TypedRequest::SessionUnsubscribe(SessionUnsubscribeParams {
            session_id: self.session_id.clone(),
            subscription_id: self.shared.sub_id(),
        });
        let _ = self
            .core
            .dispatch_on(
                &link,
                request,
                RequestMeta::default(),
                Duration::from_secs(1),
            )
            .await;
    }

    async fn run(
        mut self,
        terminal: Arc<Mutex<Option<SubscriptionError>>>,
        done: oneshot::Sender<()>,
    ) {
        let _guard = RouteGuard::new(self.core.clone(), self.route_id);
        let exit = self.pump().await;
        match exit {
            Exit::Cancelled => self.say_goodbye().await,
            Exit::ClientClosed => {}
            Exit::Failed(error) => {
                *lock(&terminal) = Some(error);
                self.say_goodbye().await;
            }
        }
        // Dropping `self` closes the consumer's channel: it drains buffered
        // events, then sees the terminal error.
        drop(self);
        let _ = done.send(());
    }
}

impl Client {
    /// Subscribes to a session's durable event stream (PRD 8.4).
    ///
    /// The returned [`SessionSubscription`] first yields replayed events
    /// (everything after `options.after_sequence`), then
    /// [`SessionEvent::Live`], then live events. It survives reconnects and
    /// repairs gaps; see the [module documentation](crate::subscription).
    ///
    /// When the client connected with the `streaming` capability the stream
    /// also yields best-effort [`SessionEvent::Stream`] updates once live.
    ///
    /// Several subscriptions (also to the same session) can share one client.
    ///
    /// # Errors
    ///
    /// * [`SubscriptionError::Unsupported`] (wrapped) on transports without
    ///   server push (HTTP);
    /// * the server's error (`not_found`, `authorization`, ...) if the initial
    ///   `session.subscribe` is rejected. An expired or invalid cursor is *not*
    ///   an error: it is repaired with a snapshot ([`SessionEvent::Resynced`]).
    pub async fn subscribe_session(
        &self,
        session_id: SessionId,
        options: SubscribeOptions,
    ) -> Result<SessionSubscription, ClientError> {
        let core = self.core().clone();
        let link = core.current_link(core.cfg.request_timeout).await?;
        if !link.features.server_push {
            return Err(SubscriptionError::Unsupported.into());
        }
        let (route_id, rx, shared) = core.routes.register(
            session_id.clone(),
            options.route_buffer,
            options.slow_consumer_timeout,
        );
        let (out_tx, out_rx) = mpsc::channel(options.buffer.max(1));
        let delivered_start = options.after_sequence.unwrap_or(0);
        let delivered = Arc::new(AtomicU64::new(delivered_start));
        let cancel = core.root.child_token();
        let ack_signal = Arc::new(Notify::new());
        let ack_every = match &options.ack {
            AckMode::Auto(policy) => Some(u64::from(policy.every_events.max(1))),
            AckMode::Manual => None,
        };
        let mut task = SubTask {
            core: core.clone(),
            session_id: session_id.clone(),
            gaps: GapDetector::new(options.after_sequence.unwrap_or(0)),
            streams: StreamSequencer::default(),
            cursor_known: options.after_sequence.is_some(),
            live_marked: false,
            acked: options.after_sequence.unwrap_or(0),
            opts: options,
            route_id,
            rx,
            shared: shared.clone(),
            out: out_tx,
            delivered: delivered.clone(),
            cancel: cancel.clone(),
            link,
            last_reconnect_attempt: None,
            info: None,
            ack_signal: ack_signal.clone(),
        };
        // Establish inline so server rejections surface from this call. The
        // guard removes the route if we bail out.
        let mut guard = RouteGuard::new(core.clone(), route_id);
        task.establish().await?;
        let info = task
            .info
            .clone()
            .ok_or_else(|| ClientError::Protocol("subscription established without info".into()))?;
        let terminal = Arc::new(Mutex::new(None));
        let (done_tx, done_rx) = oneshot::channel();
        let run_terminal = terminal.clone();
        self.spawn_task(task.run(run_terminal, done_tx));
        // The task owns its own guard from here on.
        guard.disarm();
        Ok(SessionSubscription {
            rx: out_rx,
            terminal,
            delivered,
            info,
            cancel,
            done: Some(done_rx),
            session_id,
            client: self.clone(),
            finished: false,
            ack_signal,
            ack_every,
            last_signalled: delivered_start,
            route: shared,
        })
    }
}
