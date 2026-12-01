//! Live stream updates (`stream.notify`) in the SDK: `SessionEvent::Stream`,
//! deduplication by `stream_seq`, `gap` on loss, the slow-consumer policy,
//! reconnection, and `ItemTextTracker` combining durable snapshots with live
//! deltas.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use craft_client::{
    Client, ItemTextTracker, SessionEvent, SessionSubscription, SubscribeOptions, TextState,
};
use craft_protocol::events::{StreamUpdate, SubscriptionPhase};
use craft_protocol::ids::ItemId;
use futures::{FutureExt, StreamExt};
use serde_json::{Value, json};
use support::{FakeServer, SESSION, batch, eventually, fast_options, session_id, within};

const ITEM: &str = "itm_01JSTREAM";

fn item_id() -> ItemId {
    ITEM.parse().unwrap()
}

async fn connect(endpoint: craft_client::Endpoint) -> Client {
    within(5, Client::connect(fast_options(endpoint)))
        .await
        .unwrap()
}

async fn next_ok(sub: &mut SessionSubscription) -> SessionEvent {
    within(5, sub.next())
        .await
        .expect("the stream is still open")
        .expect("no subscription error")
}

async fn live(server_head: u64, sub: &mut SessionSubscription) {
    match next_ok(sub).await {
        SessionEvent::Live { head_sequence } => assert_eq!(head_sequence, server_head),
        other => panic!("expected Live, got {other:?}"),
    }
}

async fn expect_stream(sub: &mut SessionSubscription) -> StreamUpdate {
    match next_ok(sub).await {
        SessionEvent::Stream(u) => u,
        other => panic!("expected a stream update, got {other:?}"),
    }
}

async fn expect_event(sub: &mut SessionSubscription, sequence: u64) {
    match next_ok(sub).await {
        SessionEvent::Event(e) => assert_eq!(e.sequence, sequence),
        other => panic!("expected event {sequence}, got {other:?}"),
    }
}

fn delta(stream_seq: u64, offset: u64, text: &str) -> Value {
    json!({
        "kind": "item.delta", "item_id": ITEM, "turn_id": "trn_01JT",
        "stream_seq": stream_seq, "base_sequence": 0,
        "occurred_at": "2026-12-01T10:00:00Z",
        "payload": {"item_id": ITEM, "field": "text", "offset": offset, "delta": text},
    })
}

fn push(server: &FakeServer, updates: Vec<Value>) {
    server.push_notification(
        "stream.notify",
        json!({"session_id": SESSION, "updates": updates}),
    );
}

/// Pushes a durable item event with the given type and payload as the next
/// live batch.
fn push_item_event(server: &FakeServer, event_type: &str, payload: Value) -> u64 {
    let (before, after) = server.append_silent(1);
    let mut b = batch(SubscriptionPhase::Live, before, after, &[after]);
    b.events[0].event_type = event_type.to_owned();
    b.events[0].payload = payload;
    server.push_batch_to_subscribers(&b);
    after
}

#[tokio::test]
async fn stream_updates_surface_in_arrival_order_outside_the_sequence_space() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    live(0, &mut sub).await;

    push(&server, vec![delta(1, 0, "Hel"), delta(2, 3, "lo")]);
    let a = expect_stream(&mut sub).await;
    let b = expect_stream(&mut sub).await;
    assert_eq!((a.stream_seq, b.stream_seq), (1, 2));
    assert!(!a.gap && !b.gap);
    assert_eq!(a.item_id, Some(item_id()));
    assert_eq!(sub.last_sequence(), 0, "stream updates are not sequenced");

    server.append_live(1);
    expect_event(&mut sub, 1).await;
    push(&server, vec![delta(3, 5, "!")]);
    assert_eq!(expect_stream(&mut sub).await.stream_seq, 3);
    assert_eq!(sub.last_sequence(), 1);
    assert_eq!(sub.stream_updates_dropped(), 0);

    // Only durable events are acknowledged.
    sub.close().await;
    assert!(server.acks().iter().all(|a| *a <= 1), "{:?}", server.acks());
    client.close().await;
}

#[tokio::test]
async fn duplicates_are_dropped_and_loss_is_surfaced_as_gap() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    live(0, &mut sub).await;

    push(&server, vec![delta(1, 0, "a")]);
    push(&server, vec![delta(1, 0, "a")]); // redelivered
    push(&server, vec![delta(4, 3, "d")]); // 2 and 3 were lost on the way
    push(&server, vec![delta(5, 4, "e")]);
    // The server itself announcing a drop.
    let mut flagged = delta(6, 9, "j");
    flagged["gap"] = json!(true);
    push(&server, vec![flagged]);
    // A kind this SDK version does not know is passed through untouched.
    push(
        &server,
        vec![json!({
            "kind": "x.future", "stream_seq": 1, "occurred_at": "2026-12-01T10:00:00Z",
            "payload": {"anything": 1},
        })],
    );

    let seen: Vec<(u64, bool)> = [
        expect_stream(&mut sub).await,
        expect_stream(&mut sub).await,
        expect_stream(&mut sub).await,
        expect_stream(&mut sub).await,
    ]
    .iter()
    .map(|u| (u.stream_seq, u.gap))
    .collect();
    assert_eq!(seen, vec![(1, false), (4, true), (5, false), (6, true)]);
    let future = expect_stream(&mut sub).await;
    assert_eq!(future.kind, "x.future");
    assert!(!future.is_known_kind());
    client.close().await;
}

#[tokio::test]
async fn a_late_subscriber_sees_gap_on_the_first_update_of_a_running_stream() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    live(0, &mut sub).await;
    // The item has been streaming for a while before this client joined.
    push(&server, vec![delta(37, 4096, "tail")]);
    let u = expect_stream(&mut sub).await;
    assert!(u.gap, "joined mid-stream: the snapshot must be fetched");
    let mut tracker = ItemTextTracker::default();
    assert_eq!(
        tracker.apply_session_event(&SessionEvent::Stream(u)),
        vec![item_id()]
    );
    assert_eq!(tracker.needs_refetch(), vec![item_id()]);
    client.close().await;
}

#[tokio::test]
async fn a_slow_consumer_loses_stream_updates_but_never_durable_events() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(
            session_id(),
            SubscribeOptions::default().buffer(4).route_buffer(4),
        )
        .await
        .unwrap();
    live(0, &mut sub).await;

    // The consumer does not poll while 200 updates arrive one by one.
    for i in 1..=200u64 {
        push(&server, vec![delta(i, i - 1, "x")]);
    }
    assert!(
        eventually(Duration::from_secs(5), || sub.stream_updates_dropped() > 0).await,
        "updates are dropped, not buffered without bound"
    );
    // Let the reader finish with everything that was pushed.
    loop {
        let before = sub.stream_updates_dropped();
        tokio::time::sleep(Duration::from_millis(50)).await;
        if sub.stream_updates_dropped() == before {
            break;
        }
    }
    // What was buffered is a bounded, ordered subset.
    let mut buffered = Vec::new();
    while let Some(Some(Ok(SessionEvent::Stream(u)))) = sub.next().now_or_never() {
        buffered.push(u.stream_seq);
        // Give the background task a chance to refill from the route buffer.
        tokio::task::yield_now().await;
    }
    assert!(buffered.len() < 200, "bounded: {}", buffered.len());
    assert!(buffered.windows(2).all(|w| w[0] < w[1]), "{buffered:?}");
    let dropped = sub.stream_updates_dropped();
    assert!(dropped > 0);

    // Durable events are untouched by all of this, and the next update of
    // the entity reports the loss.
    server.append_live(3);
    let mut durable = Vec::new();
    let mut resumed = None;
    push(&server, vec![delta(201, 200, "y")]);
    while durable.len() < 3 || resumed.is_none() {
        match next_ok(&mut sub).await {
            SessionEvent::Event(e) => durable.push(e.sequence),
            SessionEvent::Stream(u) if u.stream_seq == 201 => resumed = Some(u),
            SessionEvent::Stream(_) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(durable, vec![1, 2, 3]);
    assert!(resumed.unwrap().gap, "the loss is announced");
    client.close().await;
}

#[tokio::test]
async fn reconnect_drops_in_flight_deltas_and_the_tracker_rebuilds_from_durable_state() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    live(0, &mut sub).await;
    let mut tracker = ItemTextTracker::default();
    let id = item_id();

    push(&server, vec![delta(1, 0, "Hel"), delta(2, 3, "lo")]);
    for _ in 0..2 {
        let ev = next_ok(&mut sub).await;
        tracker.apply_session_event(&ev);
    }
    assert_eq!(tracker.text(&id), Some("Hello"));
    assert_eq!(tracker.state(&id), Some(TextState::Streaming));

    // The connection dies; deltas 3 and 4 (" worl") are produced meanwhile
    // and are gone for good: stream updates are never replayed.
    server.drop_connections();
    loop {
        match next_ok(&mut sub).await {
            SessionEvent::Reconnecting { .. } => {}
            SessionEvent::Reconnected { resumed_after } => {
                assert_eq!(resumed_after, 0);
                break;
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    live(0, &mut sub).await;

    // Delta 5 continues the stream: flagged, and it cannot be spliced.
    push(&server, vec![delta(5, 10, "d")]);
    let ev = next_ok(&mut sub).await;
    let SessionEvent::Stream(u) = &ev else {
        panic!("expected a stream update, got {ev:?}");
    };
    assert_eq!(u.stream_seq, 5);
    assert!(
        u.gap,
        "after a reconnect the first update announces the loss"
    );
    assert_eq!(tracker.apply_session_event(&ev), vec![id.clone()]);
    assert_eq!(tracker.state(&id), Some(TextState::NeedsRefetch));
    assert_eq!(tracker.text(&id), Some("Hello"), "no invented text");

    // Refetch hook: the durable snapshot (as `item.get` returns it).
    assert_eq!(tracker.needs_refetch(), vec![id.clone()]);
    let snapshot: craft_protocol::dto::Item = serde_json::from_value(json!({
        "id": ITEM, "session_id": SESSION, "kind": "assistant_message",
        "status": "in_progress", "sequence": 2, "created_at": "2026-12-01T10:00:00Z",
        "payload": {"text": "Hello worl"},
    }))
    .unwrap();
    assert_eq!(tracker.apply_item(&snapshot), Some(id.clone()));
    assert_eq!(
        tracker.text(&id),
        Some("Hello world"),
        "parked delta spliced"
    );
    assert_eq!(tracker.state(&id), Some(TextState::Streaming));
    assert!(tracker.needs_refetch().is_empty());

    // Live deltas continue, then the durable completion settles it.
    push(&server, vec![delta(6, 11, "!")]);
    let ev = next_ok(&mut sub).await;
    tracker.apply_session_event(&ev);
    assert_eq!(tracker.text(&id), Some("Hello world!"));
    let sequence = push_item_event(
        &server,
        "item.completed",
        json!({"item": {
            "id": ITEM, "session_id": SESSION, "kind": "assistant_message",
            "status": "completed", "sequence": 2, "created_at": "2026-12-01T10:00:00Z",
            "payload": {"text": "Hello, world!"},
        }}),
    );
    let ev = next_ok(&mut sub).await;
    assert!(matches!(&ev, SessionEvent::Event(e) if e.sequence == sequence));
    assert_eq!(tracker.apply_session_event(&ev), vec![id.clone()]);
    assert_eq!(tracker.text(&id), Some("Hello, world!"), "final text wins");
    assert_eq!(tracker.state(&id), Some(TextState::Complete));
    // A straggling delta after completion changes nothing.
    push(&server, vec![delta(7, 12, "?")]);
    let ev = next_ok(&mut sub).await;
    assert!(tracker.apply_session_event(&ev).is_empty());
    assert_eq!(tracker.text(&id), Some("Hello, world!"));
    client.close().await;
}

#[tokio::test]
async fn updates_of_another_session_or_subscription_are_not_delivered() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    live(0, &mut sub).await;
    server.push_notification(
        "stream.notify",
        json!({"session_id": "ses_OTHER", "updates": [delta(1, 0, "leak")]}),
    );
    server.push_notification(
        "stream.notify",
        json!({"session_id": SESSION, "subscription_id": "sub_stale",
               "updates": [delta(1, 0, "stale")]}),
    );
    // Malformed params are ignored, the connection survives.
    server.push_notification("stream.notify", json!({"updates": 7}));
    push(&server, vec![delta(1, 0, "mine")]);
    let u = expect_stream(&mut sub).await;
    assert_eq!(u.payload["delta"], "mine");
    assert!(!u.gap);
    client.close().await;
}

// ---- ItemTextTracker ----------------------------------------------------------

mod tracker {
    use super::*;
    use craft_protocol::events::EventEnvelope;
    use proptest::prelude::*;

    fn update(stream_seq: u64, offset: u64, text: &str) -> StreamUpdate {
        serde_json::from_value(delta(stream_seq, offset, text)).unwrap()
    }

    fn event(sequence: u64, event_type: &str, payload: Value) -> EventEnvelope {
        serde_json::from_value(json!({
            "event_id": format!("evt_{sequence}"), "event_type": event_type,
            "sequence": sequence, "session_id": SESSION,
            "timestamp": "2026-12-01T10:00:00Z", "correlation_id": "cor-1",
            "payload": payload,
        }))
        .unwrap()
    }

    #[test]
    fn snapshots_never_shorten_agreeing_text_and_stale_deltas_are_ignored() {
        let id = item_id();
        let mut t = ItemTextTracker::default();
        t.apply_stream(&update(1, 0, "Hello"));
        t.apply_stream(&update(2, 5, " wor"));
        // A durable snapshot that is behind the live text (it usually is).
        assert_eq!(
            t.apply(&event(
                9,
                "item.updated",
                json!({"item_id": ITEM, "payload": {
                    "type": "assistant_message",
                    "content": {"text": "Hello", "state": {"state": "partial", "last_delta_index": 1}},
                }})
            )),
            None,
            "nothing changed"
        );
        assert_eq!(t.text(&id), Some("Hello wor"));
        // A delta whose range precedes the snapshot is stale.
        assert_eq!(t.apply_stream(&update(1, 0, "Hello")), None);
        assert_eq!(t.apply_stream(&update(2, 5, " wor")), None);
        // A snapshot that is ahead replaces, and later deltas splice on.
        assert!(t.apply_snapshot(&id, "Hello world, this"));
        assert_eq!(t.apply_stream(&update(7, 17, " is")), Some(id.clone()));
        // An overlapping delta contributes only its new suffix.
        assert_eq!(t.apply_stream(&update(8, 18, "is it")), Some(id.clone()));
        assert_eq!(t.text(&id), Some("Hello world, this is it"));
        assert_eq!(t.state(&id), Some(TextState::Streaming));
    }

    #[test]
    fn both_durable_payload_shapes_are_understood() {
        let id = item_id();
        // The documented shape.
        let mut t = ItemTextTracker::default();
        t.apply_stream(&update(1, 0, "par"));
        assert_eq!(
            t.apply(&event(
                3,
                "item.completed",
                json!({"item": {"id": ITEM, "session_id": SESSION, "kind": "assistant_message",
                       "status": "completed", "sequence": 1, "created_at": "2026-12-01T10:00:00Z",
                       "payload": {"text": "final"}}})
            )),
            Some(id.clone())
        );
        assert_eq!(t.text(&id), Some("final"));
        // The shape emitted for worker-produced items.
        let mut t = ItemTextTracker::default();
        t.apply_stream(&update(1, 0, "par"));
        assert_eq!(
            t.apply(&event(
                3,
                "item.completed",
                json!({"item_id": ITEM, "payload": {
                    "type": "assistant_message", "model": "m",
                    "content": {"text": "final", "state": {"state": "finalized"}},
                }})
            )),
            Some(id.clone())
        );
        assert_eq!(t.text(&id), Some("final"));
        assert_eq!(t.state(&id), Some(TextState::Complete));
        // A cancelled item keeps its partial text, marked incomplete.
        let mut t = ItemTextTracker::default();
        t.apply_stream(&update(1, 0, "par"));
        t.apply(&event(
            4,
            "item.cancelled",
            json!({"item_id": ITEM, "reason": "interrupted"}),
        ));
        assert_eq!(t.text(&id), Some("par"));
        assert_eq!(t.state(&id), Some(TextState::Incomplete));
        assert_eq!(t.apply_stream(&update(2, 3, "tial")), None);
    }

    /// `message.updated` as the server sends it: the transcript entry
    /// without content plus what the stored snapshot covers.
    fn snapshot_notice(through_stream_seq: u64, text_bytes: u64) -> Value {
        let payload = json!({
            "entry": {
                "id": "msg_01JSTREAM", "session_id": SESSION, "kind": "assistant_message",
                "state": "streaming", "sequence": 2, "updated_sequence": 2,
                "partial": true, "item_id": ITEM, "created_at": "2026-12-01T10:00:00Z",
            },
            "snapshot": {"through_stream_seq": through_stream_seq, "text_bytes": text_bytes},
        });
        // It is the documented payload type.
        let typed: craft_protocol::events::MessageEventPayload =
            serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(typed.snapshot.unwrap().text_bytes, text_bytes);
        assert!(typed.entry.content.is_empty());
        payload
    }

    #[test]
    fn a_hole_asks_for_a_refetch_again_when_a_newer_snapshot_is_announced() {
        let id = item_id();
        let mut t = ItemTextTracker::default();
        // Joined mid-stream: the first delta is far ahead.
        assert_eq!(t.apply_stream(&update(9, 20, "uvw")), Some(id.clone()));
        assert_eq!(t.state(&id), Some(TextState::NeedsRefetch));
        // More deltas while the hole is open: parked, no new signal.
        assert_eq!(t.apply_stream(&update(10, 23, "xyz")), None);
        // The refetched snapshot is older than the parked deltas.
        t.apply_snapshot(&id, "0123456789");
        assert_eq!(t.state(&id), Some(TextState::NeedsRefetch));
        assert_eq!(t.text(&id), Some("0123456789"));
        // The server announces a newer durable snapshot: refetch now.
        assert_eq!(
            t.apply(&event(12, "message.updated", snapshot_notice(9, 23))),
            Some(id.clone())
        );
        t.apply_snapshot(&id, "0123456789abcdefghijuvw");
        assert_eq!(t.text(&id), Some("0123456789abcdefghijuvwxyz"));
        assert_eq!(t.state(&id), Some(TextState::Streaming));
        // No hole, no refetch request.
        assert_eq!(
            t.apply(&event(13, "message.updated", snapshot_notice(10, 26))),
            None
        );
    }

    #[test]
    fn a_resync_invalidates_everything_unfinished() {
        let mut t = ItemTextTracker::default();
        t.apply_stream(&update(1, 0, "abc"));
        let done: ItemId = "itm_done".parse().unwrap();
        t.apply(&event(
            2,
            "item.completed",
            json!({"item_id": "itm_done", "payload": {"text": "done"}}),
        ));
        assert_eq!(t.invalidate_streaming(), vec![item_id()]);
        assert_eq!(t.state(&item_id()), Some(TextState::NeedsRefetch));
        assert_eq!(t.state(&done), Some(TextState::Complete));
        // The refetched item turned out to be complete.
        let item: craft_protocol::dto::Item = serde_json::from_value(json!({
            "id": ITEM, "session_id": SESSION, "kind": "assistant_message",
            "status": "completed", "sequence": 2, "created_at": "2026-12-01T10:00:00Z",
            "payload": {"text": "abcdef"},
        }))
        .unwrap();
        assert_eq!(t.apply_item(&item), Some(item_id()));
        assert_eq!(t.state(&item_id()), Some(TextState::Complete));
        assert_eq!(t.text(&item_id()), Some("abcdef"));
        assert_eq!(t.len(), 2);
    }

    /// One step of a legal history of a streaming item.
    #[derive(Debug, Clone)]
    enum Step {
        /// The live delta with this index arrives (possibly again).
        Delta(usize),
        /// A durable snapshot through this many deltas arrives.
        Snapshot(usize),
    }

    /// Splits `text` into chunks at char boundaries.
    fn chunks(text: &str, cuts: &[prop::sample::Index]) -> Vec<(u64, String)> {
        let mut bounds: Vec<usize> = cuts
            .iter()
            .map(|i| {
                let mut at = i.index(text.len() + 1);
                while !text.is_char_boundary(at) {
                    at -= 1;
                }
                at
            })
            .collect();
        bounds.push(0);
        bounds.push(text.len());
        bounds.sort_unstable();
        bounds.dedup();
        bounds
            .windows(2)
            .map(|w| (w[0] as u64, text[w[0]..w[1]].to_owned()))
            .collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        /// Equivalence: whatever legal interleaving of live deltas (in order,
        /// with duplicates and arbitrary losses) and durable snapshots (each a
        /// true prefix of the text, arriving at any time, ahead of or behind
        /// the deltas) the tracker sees,
        ///
        /// * its text is always a prefix of the true text (nothing invented);
        /// * its text never shrinks;
        /// * it is `Streaming` exactly when no fragment is waiting behind a
        ///   hole, `NeedsRefetch` otherwise;
        /// * a snapshot covering everything produced so far always closes
        ///   every hole;
        /// * after `item.completed` the text equals the final text.
        #[test]
        fn snapshot_and_deltas_in_any_legal_interleaving_equal_the_final_text(
            text in "\\PC{1,80}",
            cuts in prop::collection::vec(any::<prop::sample::Index>(), 0..10),
            script in prop::collection::vec((any::<prop::sample::Index>(), 0u8..10), 0..40),
            final_differs in any::<bool>(),
        ) {
            let parts = chunks(&text, &cuts);
            let n = parts.len();
            let prefix = |deltas: usize| -> &str {
                let end = parts.get(deltas).map_or(text.len(), |(o, _)| *o as usize);
                &text[..end]
            };
            // Deltas arrive in production order; each step either delivers the
            // next one, loses it, repeats an old one, or delivers a snapshot.
            let mut steps = Vec::new();
            let mut produced = 0usize;
            for (pick, kind) in &script {
                match kind {
                    0..=4 if produced < n => {
                        steps.push(Step::Delta(produced));
                        produced += 1;
                    }
                    5 if produced < n => produced += 1, // lost
                    6 if produced > 0 => steps.push(Step::Delta(pick.index(produced))),
                    // A snapshot of anything already produced.
                    _ => steps.push(Step::Snapshot(pick.index(produced + 1))),
                }
            }
            let id = item_id();
            let mut t = ItemTextTracker::default();
            let mut longest = 0usize;
            for step in &steps {
                match step {
                    Step::Delta(i) => {
                        let (offset, chunk) = &parts[*i];
                        t.apply_stream(&update(*i as u64 + 1, *offset, chunk));
                    }
                    Step::Snapshot(through) => {
                        t.apply_snapshot(&id, prefix(*through));
                    }
                }
                let now = t.text(&id).unwrap_or("");
                prop_assert!(text.starts_with(now), "invented text: {now:?} vs {text:?}");
                prop_assert!(now.len() >= longest, "the text shrank");
                longest = now.len();
                if let Some(state) = t.state(&id) {
                    prop_assert!(matches!(state, TextState::Streaming | TextState::NeedsRefetch));
                }
            }
            // A snapshot of everything produced closes every hole.
            if produced > 0 || !steps.is_empty() {
                t.apply_snapshot(&id, prefix(produced));
                prop_assert_eq!(t.state(&id), Some(TextState::Streaming));
                prop_assert!(t.text(&id).unwrap_or("").len() >= prefix(produced).len());
                prop_assert!(t.needs_refetch().is_empty());
            }
            // The remaining deltas arrive, then the durable completion.
            for (i, (offset, chunk)) in parts.iter().enumerate().skip(produced) {
                t.apply_stream(&update(i as u64 + 1, *offset, chunk));
            }
            if n > 0 {
                prop_assert_eq!(t.text(&id), Some(text.as_str()));
            }
            let final_text = if final_differs { format!("{text} (final)") } else { text.clone() };
            t.apply(&event(99, "item.completed", json!({"item_id": ITEM, "payload": {"text": final_text}})));
            prop_assert_eq!(t.text(&id), Some(final_text.as_str()));
            prop_assert_eq!(t.state(&id), Some(TextState::Complete));
        }
    }
}
