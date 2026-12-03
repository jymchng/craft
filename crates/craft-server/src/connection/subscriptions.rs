//! Session subscriptions: the bridge from
//! [`EventService::subscribe`](craft_application::services::EventService::subscribe)
//! frames to `event.notify` batches.
//!
//! One bridge task per subscription, owned by the connection's task set and
//! stopped by its cancellation token (unsubscribe, connection close, server
//! shutdown). The bridge never keeps state that is not recoverable from the
//! durable log: its only memory is the cursor it has written, which is also the
//! client's resume point.
//!
//! Protocol of one subscription (`docs/api/events.md`):
//!
//! 1. `session.subscribe` is answered with `replayed_through = H`, the head
//!    observed when the subscription was registered;
//! 2. batches with `phase = replay` cover `(after, H]`;
//! 3. an empty `phase = live` batch marks the switch;
//! 4. live batches follow with contiguous coverage
//!    (`next.after_sequence == previous.through_sequence`), also over sequences
//!    withheld by the filter or by capability gating.
//!
//! # Server shutdown
//!
//! When the server enters the close phase of a shutdown (after the control
//! plane has parked its turns and the outbox relay has delivered the final
//! committed events to the hub), every bridge takes what the hub has already
//! queued for it (without waiting, bounded by [`CLOSE_DRAIN_FRAMES`]),
//! writes it, and ends. Only then are connections closed, and the writer
//! flushes the outbound queue before the transport closes, so a subscriber
//! receives the events that describe the shutdown (for example
//! `runtime.recovering`) before its connection ends.
//!
//! A subscription whose hub buffer overflows is terminated by the hub
//! (`ResyncRequired`); the bridge reports it with a `system.notice`
//! notification (`kind = "resync_required"`, carrying the cursor to resume
//! from) and ends. If the connection's own outbound queue overflows the whole
//! connection is closed instead (see [`super::outbound`]).
//!
//! # Ephemeral stream updates (`stream.notify`, ADR 0015)
//!
//! A connection that negotiated the `streaming` capability subscribes with
//! ephemeral frames included. The bridge maps each one to a
//! [`StreamUpdate`] and sends them in `stream.notify` notifications,
//! interleaved with the `event.notify` batches in the order the hub delivered
//! them, and only once the subscription is live (after the switch marker).
//! They carry no sequence number and never move the cursor.
//!
//! Stream updates are **droppable**: they are queued with
//! [`ConnectionCtx::send_droppable`], which refuses them while the connection
//! is slow instead of closing it. A refused notification is dropped, counted
//! (`craft_server_stream_updates_total{outcome="dropped_slow_consumer"}`) and
//! remembered per entity, so the next update of an entity that lost some is
//! sent with `gap: true` and the client refetches the durable snapshot.
//! Durable batches are never refused, delayed or reordered on their account.
//! While the connection has no room for droppable traffic the bridge drops
//! updates *before* mapping and serializing them
//! ([`ConnectionCtx::droppable_has_room`]), so a slow client costs no CPU
//! for output it will never receive.

use std::sync::Arc;
use std::time::Duration;

use craft_application::ports::EphemeralEvent;
use craft_application::services::{
    CloseReason as HubClose, Principal, ResyncReason, SubscribeRequest, Subscription,
    SubscriptionFilter, SubscriptionFrame,
};
use craft_domain::events::{Event, EventKind, EventPayload};
use craft_domain::ids::SessionId as DomainSessionId;
use craft_domain::sequence::Sequence;
use craft_protocol::capabilities::{CapabilitySet, names};
use craft_protocol::events::{
    EventBatch, EventEnvelope, ServerNotification, StreamNotifyParams, StreamUpdate,
    SubscribeResult, SubscriptionPhase,
};
use craft_protocol::ids::{SessionId, SubscriptionId};
use craft_protocol::jsonrpc::Notification;
use craft_protocol::methods::{Response, SessionUnsubscribeResult};
use serde_json::json;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::ctx::{ConnectionCtx, SubEntry};
use crate::dispatch::Call;
use crate::error_map::{rate_limited_error, validation_error};
use crate::mapping::{
    HandlerError, HandlerResult, dom, event_payload, stream as stream_mapping, wire,
};
use crate::state::ServerShared;

/// How long the first notification waits for the subscribe response to be
/// queued before giving up on ordering (the response may never be delivered
/// if the connection died).
const GATE_TIMEOUT: Duration = Duration::from_secs(5);
/// While replaying, how long an empty wait is tolerated before the bridge
/// checks whether replay has finished behind filtered-out sequences.
const REPLAY_IDLE_POLL: Duration = Duration::from_millis(50);
/// Entities remembered as "lost updates at this hop" per subscription. When
/// the list is full the oldest marker is forgotten: the client still sees the
/// hole through `stream_seq`.
const MAX_STREAM_GAP_MARKERS: usize = 256;
/// A `stream.notify` is written as soon as the text it carries reaches this
/// size, so one notification stays far below frame limits however large the
/// producer's chunks are.
const STREAM_NOTIFY_SOFT_BYTES: usize = 256 * 1024;
/// Upper bound of hub frames a bridge takes when the server closes: what is
/// already queued is written, nothing is awaited.
const CLOSE_DRAIN_FRAMES: usize = 4096;

/// `session.subscribe`.
pub(crate) async fn subscribe(
    call: &Call<'_>,
    params: craft_protocol::events::SubscribeParams,
) -> HandlerResult<Response> {
    let conn = call.conn;
    let shared = call.shared;
    if !conn.is_bidirectional() {
        return Err(crate::error_map::not_implemented(
            "session.subscribe",
            "this transport cannot push; use GET /sse/sessions/{id}/events or poll event.replay",
        )
        .into());
    }
    let limits = &shared.config.limits;
    if conn.subscription_count() >= limits.max_subscriptions_per_connection {
        return Err(rate_limited_error("subscriptions_per_connection", 1000).into());
    }
    let session: DomainSessionId = dom(params.session_id.as_str(), "session_id")?;
    // Head first: it authorizes the caller (`not_found` for invisible
    // sessions) and fixes the replay/live boundary.
    let head = call.svc.events.head(&call.principal, &session).await?;
    let head_seq = head.map_or(0, Sequence::get);
    let after: Option<Sequence> = match params.after_sequence {
        None => head,
        Some(0) => None,
        Some(n) => Some(Sequence::new(n).map_err(|_| {
            HandlerError::Rpc(validation_error("after_sequence", "invalid sequence"))
        })?),
    };
    let mut filter = SubscriptionFilter::default();
    let mut exclude: Vec<String> = Vec::new();
    if let Some(f) = &params.filter {
        for t in &f.types {
            filter
                .types
                .push(EventKind::parse(t).map_err(|e| {
                    HandlerError::Rpc(validation_error("filter.types", &e.message))
                })?);
        }
        exclude.clone_from(&f.exclude_types);
        if let Some(turn) = &f.turn_id {
            filter.turn_id = Some(dom(turn.as_str(), "filter.turn_id")?);
        }
    }
    let negotiated = conn.capabilities();
    let mut req = SubscribeRequest::new(session).filter(filter).capabilities(
        crate::dispatch::handlers::domain_render_capabilities(&negotiated),
    );
    if let Some(a) = after {
        req = req.after(a);
    }
    // Live-only stream updates are delivered only to connections that
    // negotiated `streaming`.
    let streaming = negotiated.contains(names::STREAMING);
    if streaming {
        req = req.with_ephemeral();
    }
    let sub = call.svc.events.subscribe(&call.principal, req).await?;

    let after_seq = after.map_or(0, Sequence::get);
    let replayed_through = head_seq.max(after_seq);
    let sub_id = SubscriptionId::new(format!("sub_{}", uuid::Uuid::new_v4().simple()))
        .map_err(|e| HandlerError::Rpc(crate::error_map::internal_error(&e.to_string(), None)))?;
    let wire_session: SessionId = wire(&session)?;
    let cancel = conn.token().child_token();
    let gate = conn.gate_for(call.request_id);
    conn.add_subscription(
        sub_id.clone(),
        SubEntry {
            session_id: wire_session.to_string(),
            cancel: cancel.clone(),
        },
    );
    shared.metrics.subscription_delta(1);
    let bridge = Bridge {
        conn: conn.clone(),
        shared: Arc::clone(shared),
        sub_id: sub_id.clone(),
        session: wire_session.clone(),
        caps: negotiated,
        exclude,
        cursor: after_seq,
        replayed_through,
        phase: if after_seq >= replayed_through {
            SubscriptionPhase::Live
        } else {
            SubscriptionPhase::Replay
        },
        principal: call.principal.clone(),
        streaming,
        stream: Vec::new(),
        stream_bytes: 0,
        stream_gaps: Vec::new(),
    };
    let closing = shared.lifecycle.closing().clone();
    conn.spawn(run(bridge, sub, gate, cancel, closing));
    Ok(Response::SessionSubscribe(SubscribeResult {
        subscription_id: sub_id,
        session_id: wire_session,
        after_sequence: after_seq,
        replayed_through,
        snapshot_recommended: false,
        attachment: None,
    }))
}

/// `session.unsubscribe`.
pub(crate) fn unsubscribe(
    call: &Call<'_>,
    params: &craft_protocol::methods::SessionUnsubscribeParams,
) -> Response {
    let conn = call.conn;
    let ids = match &params.subscription_id {
        Some(id) => vec![id.clone()],
        None => conn.subscriptions_of_session(params.session_id.as_str()),
    };
    let mut any = false;
    for id in ids {
        // Only subscriptions of the named session may be removed.
        if conn.subscription_session(&id).as_deref() == Some(params.session_id.as_str()) {
            any |= conn.remove_subscription(&id);
        }
    }
    Response::SessionUnsubscribe(SessionUnsubscribeResult { unsubscribed: any })
}

struct Bridge {
    conn: ConnectionCtx,
    shared: Arc<ServerShared>,
    sub_id: SubscriptionId,
    session: SessionId,
    caps: CapabilitySet,
    exclude: Vec<String>,
    cursor: u64,
    replayed_through: u64,
    phase: SubscriptionPhase,
    #[allow(dead_code)] // used by the interactive-approval hook
    principal: Principal,
    /// The connection negotiated `streaming`.
    streaming: bool,
    /// Stream updates taken from the hub and not yet written.
    stream: Vec<StreamUpdate>,
    /// Text bytes carried by `stream`.
    stream_bytes: usize,
    /// Entities whose updates were dropped at this hop (bounded).
    stream_gaps: Vec<String>,
}

enum End {
    Closed(HubClose),
    Resync {
        from: Option<Sequence>,
        reason: ResyncReason,
    },
    StreamEnded,
}

async fn run(
    mut b: Bridge,
    mut sub: Subscription,
    gate: oneshot::Receiver<()>,
    cancel: CancellationToken,
    closing: CancellationToken,
) {
    tokio::select! {
        _ = gate => {}
        () = tokio::time::sleep(GATE_TIMEOUT) => {}
        () = cancel.cancelled() => { finish(&b, &mut sub); return; }
    }
    if b.phase == SubscriptionPhase::Live {
        b.send_marker();
    }
    let max_batch = b.shared.config.limits.max_event_batch;
    let delay = b.shared.config.limits.batch_delay;
    let mut end: Option<End> = None;
    while end.is_none() && !cancel.is_cancelled() {
        let mut batch: Vec<Event> = Vec::new();
        let first = if b.phase == SubscriptionPhase::Replay {
            tokio::select! {
                () = cancel.cancelled() => break,
                () = closing.cancelled() => { drain_on_close(&mut b, &mut sub, &mut end).await; break }
                r = tokio::time::timeout(REPLAY_IDLE_POLL, sub.next()) => match r {
                    Ok(f) => f,
                    Err(_) => {
                        // Idle while replaying: replay may have ended behind
                        // sequences the filter withheld.
                        let dt = sub.delivered_through().map_or(0, Sequence::get);
                        if dt >= b.replayed_through {
                            b.flush(Vec::new(), dt);
                        }
                        continue;
                    }
                },
            }
        } else {
            tokio::select! {
                () = cancel.cancelled() => break,
                () = closing.cancelled() => { drain_on_close(&mut b, &mut sub, &mut end).await; break }
                f = sub.next() => f,
            }
        };
        let dt = sub.delivered_through().map_or(0, Sequence::get);
        b.take(first, &mut batch, &mut end, dt).await;
        // Bounded by frames taken (not by batch size): stream updates do not
        // grow the batch, and the cancellation check above must stay reachable
        // under a continuous stream.
        let mut taken = 1;
        while end.is_none() && taken < max_batch {
            match tokio::time::timeout(delay, sub.next()).await {
                Ok(frame) => {
                    let dt = sub.delivered_through().map_or(0, Sequence::get);
                    b.take(frame, &mut batch, &mut end, dt).await;
                    taken += 1;
                }
                Err(_) => break,
            }
        }
        let dt = sub.delivered_through().map_or(0, Sequence::get);
        b.shared.metrics.subscription_backlog(sub.buffered_len().0);
        b.flush_events(batch, dt).await;
        b.flush_stream();
    }
    if let Some(end) = end {
        b.notify_end(&end);
    }
    finish(&b, &mut sub);
}

/// The server is closing: write what the hub already queued for this
/// subscription, without waiting for more, then let the bridge end.
async fn drain_on_close(b: &mut Bridge, sub: &mut Subscription, end: &mut Option<End>) {
    use futures::FutureExt;

    let mut batch: Vec<Event> = Vec::new();
    let mut taken = 0;
    while end.is_none() && taken < CLOSE_DRAIN_FRAMES {
        let Some(frame) = sub.next().now_or_never() else {
            break;
        };
        let dt = sub.delivered_through().map_or(0, Sequence::get);
        b.take(frame, &mut batch, end, dt).await;
        taken += 1;
        if batch.len() >= b.shared.config.limits.max_event_batch {
            b.flush_events(std::mem::take(&mut batch), dt).await;
        }
    }
    let dt = sub.delivered_through().map_or(0, Sequence::get);
    b.flush_events(batch, dt).await;
    b.flush_stream();
}

/// Bytes of text an ephemeral frame carries (what dominates its wire size).
fn text_len(frame: &EphemeralEvent) -> usize {
    match &frame.event.payload {
        EventPayload::ItemDelta(p) => p.text.len(),
        EventPayload::ToolExecutionOutput(p) => p.text.len(),
        EventPayload::ProcessOutput(p) => p.text.len(),
        EventPayload::AgentProgress(p) => p.message.len(),
        _ => 0,
    }
}

fn finish(b: &Bridge, sub: &mut Subscription) {
    sub.close();
    b.conn.remove_subscription(&b.sub_id);
    b.shared.metrics.subscription_delta(-1);
}

impl Bridge {
    /// Consumes one hub frame. `delivered_through` is the subscription's
    /// durable position after this frame.
    async fn take(
        &mut self,
        frame: Option<SubscriptionFrame>,
        batch: &mut Vec<Event>,
        end: &mut Option<End>,
        delivered_through: u64,
    ) {
        match frame {
            None => *end = Some(End::StreamEnded),
            Some(SubscriptionFrame::Event(ev)) => {
                // Gate on the type before mapping: a withheld event costs no
                // record read. The batch is mapped to the wire when flushed.
                let event_type = ev.envelope.event_type.as_str();
                let wanted = self.caps.accepts_event_type(event_type)
                    && !self.exclude.iter().any(|x| x == event_type);
                if wanted {
                    // Stream updates the hub delivered before this event go
                    // out before the batch that will carry it.
                    self.flush_stream();
                    batch.push(ev);
                }
            }
            Some(SubscriptionFrame::Ephemeral(frame)) => {
                if !self.streaming {
                    // The hub only delivers these to streaming subscriptions.
                    self.shared.metrics.stream_updates("dropped_filtered", 1);
                    return;
                }
                if !self.conn.droppable_has_room() {
                    // The connection is slow: drop now, before any mapping or
                    // serialization, and remember that the entity lost one.
                    self.shared
                        .metrics
                        .stream_updates("dropped_slow_consumer", 1);
                    self.note_stream_gap(stream_mapping::entity_key(&frame));
                    return;
                }
                let Ok(mut update) = stream_mapping::stream_update(&frame) else {
                    self.shared
                        .metrics
                        .stream_updates("dropped_unrepresentable", 1);
                    return;
                };
                if self.exclude.contains(&update.kind) {
                    self.shared.metrics.stream_updates("dropped_filtered", 1);
                    return;
                }
                // Durable events the hub delivered first are written first,
                // and nothing ephemeral precedes the live switch marker.
                self.flush_events(std::mem::take(batch), delivered_through)
                    .await;
                if self.phase != SubscriptionPhase::Live {
                    self.shared.metrics.stream_updates("dropped_filtered", 1);
                    return;
                }
                if let Some(key) = update.entity_key()
                    && let Some(at) = self.stream_gaps.iter().position(|k| *k == key)
                {
                    self.stream_gaps.swap_remove(at);
                    update.gap = true;
                }
                self.stream.push(update);
                self.stream_bytes = self.stream_bytes.saturating_add(text_len(&frame));
                if self.stream_bytes >= STREAM_NOTIFY_SOFT_BYTES {
                    self.flush_stream();
                }
            }
            Some(SubscriptionFrame::ResyncRequired {
                from_sequence,
                reason,
            }) => {
                *end = Some(End::Resync {
                    from: from_sequence,
                    reason,
                });
            }
            Some(SubscriptionFrame::Closed { reason }) => *end = Some(End::Closed(reason)),
        }
    }

    fn send_batch(&mut self, phase: SubscriptionPhase, through: u64, events: Vec<EventEnvelope>) {
        let batch = EventBatch {
            subscription_id: Some(self.sub_id.clone()),
            session_id: self.session.clone(),
            phase,
            after_sequence: self.cursor,
            through_sequence: through,
            events,
        };
        self.cursor = through;
        let label = match phase {
            SubscriptionPhase::Replay => "replay",
            _ => "live",
        };
        let note = ServerNotification::Event(batch).into_notification();
        if self.conn.send_notification(&note).is_ok() {
            self.shared.metrics.event_batch(label);
        } else {
            self.shared.metrics.slow_consumer("connection");
        }
    }

    fn send_marker(&mut self) {
        self.send_batch(SubscriptionPhase::Live, self.cursor, Vec::new());
    }

    /// Writes the pending stream updates as one `stream.notify`. Best effort:
    /// a slow connection loses them (and learns so through `gap` later), it is
    /// never closed for it.
    fn flush_stream(&mut self) {
        if self.stream.is_empty() {
            return;
        }
        let updates = std::mem::take(&mut self.stream);
        self.stream_bytes = 0;
        let count = updates.len();
        let keys: Vec<Option<String>> = updates.iter().map(StreamUpdate::entity_key).collect();
        let note = ServerNotification::Stream(StreamNotifyParams {
            subscription_id: Some(self.sub_id.clone()),
            session_id: self.session.clone(),
            updates,
        })
        .into_notification();
        match self.conn.send_droppable(&note) {
            Ok(()) => self.shared.metrics.stream_updates("sent", count),
            Err(_) => {
                self.shared
                    .metrics
                    .stream_updates("dropped_slow_consumer", count);
                for key in keys {
                    self.note_stream_gap(key);
                }
            }
        }
    }

    /// Remembers that an update of `key` was dropped at this hop: the next
    /// update of that entity is sent with `gap: true`.
    fn note_stream_gap(&mut self, key: Option<String>) {
        let Some(key) = key else { return };
        if self.stream_gaps.contains(&key) {
            return;
        }
        if self.stream_gaps.len() >= MAX_STREAM_GAP_MARKERS {
            self.stream_gaps.remove(0);
        }
        self.stream_gaps.push(key);
    }

    /// Maps a batch of committed events to the wire
    /// ([`event_payload::envelopes`]: one batched, deduplicated load of the
    /// records the events refer to) and writes it. An event that cannot be
    /// represented is logged and skipped; coverage still advances over it.
    async fn flush_events(&mut self, events: Vec<Event>, delivered_through: u64) {
        let mut wire_events = Vec::with_capacity(events.len());
        if !events.is_empty() {
            let ports = &self.shared.services.ctx.ports;
            for (ev, mapped) in events
                .iter()
                .zip(event_payload::envelopes(ports, events.iter()).await)
            {
                match mapped {
                    Ok(env) => wire_events.push(env),
                    Err(_) => {
                        self.shared.metrics.rejected_frame("event_unmappable");
                        tracing::error!(
                            component = "server",
                            session_id = %self.session,
                            sequence = ev.sequence.get(),
                            event_type = ev.envelope.event_type.as_str(),
                            "event could not be mapped to the wire; skipped"
                        );
                    }
                }
            }
        }
        self.flush(wire_events, delivered_through);
    }

    /// Writes `events` (ascending) plus whatever coverage `delivered_through`
    /// adds, switching from replay to live at the high watermark.
    fn flush(&mut self, events: Vec<EventEnvelope>, delivered_through: u64) {
        let last = events.last().map_or(0, |e| e.sequence);
        let through = delivered_through.max(last).max(self.cursor);
        if events.is_empty() && through == self.cursor {
            return;
        }
        if self.phase == SubscriptionPhase::Replay {
            let boundary = self.replayed_through;
            let (replay, live): (Vec<_>, Vec<_>) =
                events.into_iter().partition(|e| e.sequence <= boundary);
            if through > boundary {
                self.send_batch(SubscriptionPhase::Replay, boundary.max(self.cursor), replay);
                self.phase = SubscriptionPhase::Live;
                self.send_marker();
                self.send_batch(SubscriptionPhase::Live, through, live);
            } else {
                self.send_batch(SubscriptionPhase::Replay, through, replay);
                if self.cursor >= boundary {
                    self.phase = SubscriptionPhase::Live;
                    self.send_marker();
                }
            }
        } else {
            self.send_batch(SubscriptionPhase::Live, through, events);
        }
    }

    fn notice(&self, kind: &str, extra: serde_json::Value) {
        let mut params = json!({
            "kind": kind,
            "subscription_id": self.sub_id,
            "session_id": self.session,
        });
        if let (Some(p), Some(e)) = (params.as_object_mut(), extra.as_object()) {
            p.extend(e.clone());
        }
        let _ = self
            .conn
            .send_notification(&Notification::new("system.notice", Some(params)));
    }

    fn notify_end(&self, end: &End) {
        match end {
            End::Resync { from, reason } => {
                self.shared.metrics.slow_consumer("subscription");
                self.notice(
                    "resync_required",
                    json!({
                        "after_sequence": from.map_or(self.cursor, Sequence::get),
                        "reason": match reason {
                            ResyncReason::SlowConsumer => "slow_consumer",
                            ResyncReason::HistoryUnavailable => "history_unavailable",
                        },
                    }),
                );
            }
            End::Closed(HubClose::Unsubscribed) | End::StreamEnded => {}
            End::Closed(HubClose::Resync) => {}
            End::Closed(HubClose::SessionDeleted) => {
                self.notice(
                    "subscription_closed",
                    json!({ "reason": "session_deleted" }),
                );
            }
            End::Closed(HubClose::SessionClosed(why)) => {
                self.notice(
                    "subscription_closed",
                    json!({ "reason": "session_closed", "detail": why }),
                );
            }
        }
    }
}
