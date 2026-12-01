//! Session subscriptions: replay to live, dedupe, gaps, resync, reconnection,
//! acknowledgements, slow consumers.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use craft_client::{
    AckMode, AckPolicy, Client, ResyncReason, SessionEvent, SessionSubscription, SubscribeOptions,
    SubscriptionError,
};
use craft_protocol::events::SubscriptionPhase;
use futures::StreamExt;
use support::{FakeServer, batch, eventually, fast_options, session_id, within};

async fn connect(endpoint: craft_client::Endpoint) -> Client {
    within(5, Client::connect(fast_options(endpoint)))
        .await
        .unwrap()
}

async fn next(sub: &mut SessionSubscription) -> Result<SessionEvent, SubscriptionError> {
    within(5, sub.next())
        .await
        .expect("the stream is still open")
}

async fn next_ok(sub: &mut SessionSubscription) -> SessionEvent {
    next(sub).await.expect("no subscription error")
}

/// Pulls the next event and asserts it is the event with `sequence`.
async fn expect_event(sub: &mut SessionSubscription, sequence: u64) {
    match next_ok(sub).await {
        SessionEvent::Event(e) => assert_eq!(e.sequence, sequence),
        other => panic!("expected event {sequence}, got {other:?}"),
    }
}

async fn expect_live(sub: &mut SessionSubscription, head: u64) {
    match next_ok(sub).await {
        SessionEvent::Live { head_sequence } => assert_eq!(head_sequence, head),
        other => panic!("expected Live({head}), got {other:?}"),
    }
}

#[tokio::test]
async fn replay_then_live_handoff() {
    let (server, endpoint) = FakeServer::memory();
    server.append_silent(5);
    let client = connect(endpoint).await;
    let mut sub = within(
        5,
        client.subscribe_session(session_id(), SubscribeOptions::default().after_sequence(2)),
    )
    .await
    .unwrap();
    assert_eq!(sub.info().after_sequence, 2);
    assert_eq!(sub.info().replayed_through, 5);
    for sequence in 3..=5 {
        expect_event(&mut sub, sequence).await;
    }
    expect_live(&mut sub, 5).await;
    server.append_live(2);
    expect_event(&mut sub, 6).await;
    expect_event(&mut sub, 7).await;
    assert_eq!(sub.last_sequence(), 7);
    client.close().await;
}

#[tokio::test]
async fn replay_arrives_in_several_batches() {
    let (server, endpoint) = FakeServer::memory();
    server.configure(|c| c.replay_batch_size = 3);
    server.append_silent(10);
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default().after_sequence(0))
        .await
        .unwrap();
    for sequence in 1..=10 {
        expect_event(&mut sub, sequence).await;
    }
    expect_live(&mut sub, 10).await;
    client.close().await;
}

#[tokio::test]
async fn without_a_cursor_the_subscription_is_live_only() {
    let (server, endpoint) = FakeServer::memory();
    server.append_silent(4);
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    assert_eq!(sub.info().after_sequence, 4);
    expect_live(&mut sub, 4).await;
    server.append_live(1);
    expect_event(&mut sub, 5).await;
    client.close().await;
}

#[tokio::test]
async fn duplicates_are_dropped_idempotently() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    expect_live(&mut sub, 0).await;
    server.append_live(3);
    for sequence in 1..=3 {
        expect_event(&mut sub, sequence).await;
    }
    // Redelivery of whole and partial ranges, then something new.
    server.push_raw_batch(&batch(SubscriptionPhase::Live, 0, 3, &[1, 2, 3]));
    server.push_raw_batch(&batch(SubscriptionPhase::Live, 1, 2, &[2]));
    server.push_raw_batch(&batch(SubscriptionPhase::Live, 3, 4, &[4]));
    server.push_raw_batch(&batch(SubscriptionPhase::Live, 3, 4, &[4]));
    server.append_silent(1); // keep the fake's log consistent with the pushes
    expect_event(&mut sub, 4).await;
    // Nothing else is queued: the next frame is the next new event.
    server.append_live(1);
    expect_event(&mut sub, 5).await;
    assert!(
        server.requests("event.replay").is_empty(),
        "duplicates need no repair"
    );
    client.close().await;
}

#[tokio::test]
async fn a_gap_triggers_replay_and_delivers_exactly_once_in_order() {
    let (server, endpoint) = FakeServer::memory();
    server.append_silent(5);
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default().after_sequence(0))
        .await
        .unwrap();
    for sequence in 1..=5 {
        expect_event(&mut sub, sequence).await;
    }
    expect_live(&mut sub, 5).await;
    // Events 6 and 7 are durable but their live notification is "lost";
    // event 8 is pushed, leaving a hole.
    server.append_silent(2);
    server.append_live(1);
    for sequence in 6..=8 {
        expect_event(&mut sub, sequence).await;
    }
    let replays = server.requests("event.replay");
    assert_eq!(replays.len(), 1);
    assert_eq!(replays[0].params.as_ref().unwrap()["after_sequence"], 5);
    // Live delivery continues normally afterwards.
    server.append_live(1);
    expect_event(&mut sub, 9).await;
    client.close().await;
}

#[tokio::test]
async fn out_of_order_batches_are_repaired_without_duplicates() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    expect_live(&mut sub, 0).await;
    server.append_silent(4);
    // The later batch overtakes the earlier one on the wire.
    server.push_raw_batch(&batch(SubscriptionPhase::Live, 2, 4, &[3, 4]));
    server.push_raw_batch(&batch(SubscriptionPhase::Live, 0, 2, &[1, 2]));
    for sequence in 1..=4 {
        expect_event(&mut sub, sequence).await;
    }
    server.append_live(1);
    expect_event(&mut sub, 5).await;
    client.close().await;
}

#[tokio::test]
async fn long_gaps_are_repaired_over_several_replay_pages() {
    let (server, endpoint) = FakeServer::memory();
    server.configure(|c| c.replay_limit = 4);
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    expect_live(&mut sub, 0).await;
    server.append_silent(9);
    server.append_live(1);
    for sequence in 1..=10 {
        expect_event(&mut sub, sequence).await;
    }
    assert!(server.requests("event.replay").len() >= 3);
    client.close().await;
}

#[tokio::test]
async fn expired_cursor_on_subscribe_fetches_a_snapshot_and_resubscribes() {
    let (server, endpoint) = FakeServer::memory();
    server.append_silent(10);
    server.compact_before(8);
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default().after_sequence(2))
        .await
        .unwrap();
    match next_ok(&mut sub).await {
        SessionEvent::Resynced { reason, snapshot } => {
            assert_eq!(reason, ResyncReason::CursorExpired);
            assert_eq!(snapshot.last_event_sequence, 10);
        }
        other => panic!("expected Resynced, got {other:?}"),
    }
    expect_live(&mut sub, 10).await;
    server.append_live(1);
    expect_event(&mut sub, 11).await;
    let subscribes = server.requests("session.subscribe");
    assert_eq!(
        subscribes.len(),
        2,
        "first rejected, second after the snapshot"
    );
    assert_eq!(subscribes[1].params.as_ref().unwrap()["after_sequence"], 10);
    assert_eq!(server.requests("event.snapshot").len(), 1);
    client.close().await;
}

#[tokio::test]
async fn invalid_cursor_also_resynchronizes_from_a_snapshot() {
    let (server, endpoint) = FakeServer::memory();
    server.append_silent(3);
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(
            session_id(),
            SubscribeOptions::default().after_sequence(500),
        )
        .await
        .unwrap();
    match next_ok(&mut sub).await {
        SessionEvent::Resynced { reason, snapshot } => {
            assert_eq!(reason, ResyncReason::CursorInvalid);
            assert_eq!(snapshot.last_event_sequence, 3);
        }
        other => panic!("expected Resynced, got {other:?}"),
    }
    expect_live(&mut sub, 3).await;
    client.close().await;
}

#[tokio::test]
async fn resync_can_be_disabled() {
    let (server, endpoint) = FakeServer::memory();
    server.append_silent(3);
    let client = connect(endpoint).await;
    let mut options = SubscribeOptions::default().after_sequence(500);
    options.resync_with_snapshot = false;
    let error = client
        .subscribe_session(session_id(), options)
        .await
        .unwrap_err();
    assert_eq!(
        error.kind(),
        Some(craft_protocol::error::ErrorKind::CursorInvalid)
    );
    client.close().await;
}

#[tokio::test]
async fn replay_failing_with_expired_cursor_mid_stream_resyncs() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    expect_live(&mut sub, 0).await;
    server.append_live(2);
    expect_event(&mut sub, 1).await;
    expect_event(&mut sub, 2).await;
    // A hole, and the history that would fill it was compacted away.
    server.append_silent(10);
    server.compact_before(10);
    server.append_live(1);
    match next_ok(&mut sub).await {
        SessionEvent::Resynced { reason, snapshot } => {
            assert_eq!(reason, ResyncReason::CursorExpired);
            assert_eq!(snapshot.last_event_sequence, 13);
        }
        other => panic!("expected Resynced, got {other:?}"),
    }
    server.append_live(1);
    expect_event(&mut sub, 14).await;
    client.close().await;
}

#[tokio::test]
async fn reconnect_resumes_from_the_last_sequence_without_duplicates_or_gaps() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    expect_live(&mut sub, 0).await;
    server.append_live(3);
    for sequence in 1..=3 {
        expect_event(&mut sub, sequence).await;
    }
    // The connection dies and events 4..5 are committed while the client is away.
    server.drop_connections();
    server.append_silent(2);
    match next_ok(&mut sub).await {
        SessionEvent::Reconnecting { .. } => {}
        other => panic!("expected Reconnecting, got {other:?}"),
    }
    // Possibly several Reconnecting notifications; then Reconnected.
    let resumed = loop {
        match next_ok(&mut sub).await {
            SessionEvent::Reconnecting { .. } => {}
            SessionEvent::Reconnected { resumed_after } => break resumed_after,
            other => panic!("unexpected {other:?}"),
        }
    };
    assert_eq!(resumed, 3);
    expect_event(&mut sub, 4).await;
    expect_event(&mut sub, 5).await;
    expect_live(&mut sub, 5).await;
    server.append_live(1);
    expect_event(&mut sub, 6).await;
    // The second hello resumed the same client id.
    let hellos = server.requests("client.hello");
    assert_eq!(hellos.len(), 2);
    assert_eq!(
        hellos[1].params.as_ref().unwrap()["resume_client_id"],
        "cli_fake"
    );
    // And re-authentication would have used the session credential (no auth
    // configured here, so none was sent).
    assert!(server.requests("auth.authenticate").is_empty());
    let resubscribe = &server.requests("session.subscribe")[1];
    assert_eq!(resubscribe.params.as_ref().unwrap()["after_sequence"], 3);
    client.close().await;
}

#[tokio::test]
async fn reconnect_reauthenticates_with_the_session_credential() {
    let (server, endpoint) = FakeServer::memory();
    server.configure(|c| c.auth_required = true);
    let options = fast_options(endpoint).with_auth(craft_client::Auth::Token(
        craft_client::Secret::new("test-token"),
    ));
    let client = within(5, Client::connect(options)).await.unwrap();
    server.drop_connections();
    within(5, client.system().health()).await.unwrap();
    let auths = server.requests("auth.authenticate");
    assert_eq!(auths.len(), 2);
    assert_eq!(
        auths[0].params.as_ref().unwrap()["credentials"]["type"],
        "api_token"
    );
    assert_eq!(
        auths[1].params.as_ref().unwrap()["credentials"]["type"],
        "session"
    );
    client.close().await;
}

#[tokio::test]
async fn no_reconnect_means_the_subscription_ends_with_a_typed_error() {
    let (server, endpoint) = FakeServer::memory();
    let options = fast_options(endpoint).with_reconnect(craft_client::ReconnectPolicy::disabled());
    let client = within(5, Client::connect(options)).await.unwrap();
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    expect_live(&mut sub, 0).await;
    server.drop_connections();
    let mut saw_error = false;
    while let Some(item) = within(5, sub.next()).await {
        match item {
            Ok(SessionEvent::Reconnecting { .. }) => {}
            Ok(other) => panic!("unexpected {other:?}"),
            Err(error) => {
                assert!(
                    matches!(error, SubscriptionError::ConnectionClosed(_)),
                    "{error:?}"
                );
                saw_error = true;
            }
        }
    }
    assert!(
        saw_error,
        "the stream must end with an error, never silently"
    );
}

mod randomized {
    use super::*;
    use proptest::prelude::*;

    #[derive(Debug, Clone)]
    enum Op {
        Append(u64),
        AppendWhileAway(u64),
        Drop,
        Pause(u64),
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            (1u64..6).prop_map(Op::Append),
            (1u64..4).prop_map(Op::AppendWhileAway),
            Just(Op::Drop),
            (0u64..4).prop_map(Op::Pause),
        ]
    }

    async fn run(ops: Vec<Op>) {
        let (server, endpoint) = FakeServer::memory();
        let client = connect(endpoint).await;
        let mut sub = client
            .subscribe_session(session_id(), SubscribeOptions::default())
            .await
            .unwrap();
        let seen = Arc::new(Mutex::new(Vec::<u64>::new()));
        let record = seen.clone();
        let consumer = tokio::spawn(async move {
            while let Some(item) = sub.next().await {
                if let Ok(SessionEvent::Event(e)) = item {
                    record.lock().unwrap().push(e.sequence);
                }
            }
        });
        for op in ops {
            match op {
                Op::Append(n) => {
                    server.append_live(n);
                }
                Op::AppendWhileAway(n) => {
                    server.drop_connections();
                    server.append_silent(n);
                }
                Op::Drop => server.drop_connections(),
                Op::Pause(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
            }
        }
        // Whatever happened, the client reconnects, resumes from its last
        // sequence and ends up having delivered everything committed.
        let head = server.head();
        let caught_up = eventually(Duration::from_secs(10), || {
            seen.lock().unwrap().last().copied().unwrap_or(0) == head
        })
        .await;
        let sequences = seen.lock().unwrap().clone();
        assert!(caught_up, "delivered {sequences:?} but head is {head}");
        // Exactly 1..=head, in order: no duplicates and no holes.
        let expected: Vec<u64> = (1..=head).collect();
        assert_eq!(
            sequences, expected,
            "delivery must be contiguous and unique"
        );
        client.close().await;
        within(10, consumer).await.unwrap();
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 24, max_shrink_iters: 0, failure_persistence: None, ..ProptestConfig::default() })]

        #[test]
        fn random_drop_points_never_duplicate_or_skip(ops in prop::collection::vec(op(), 1..14)) {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(run(ops));
        }
    }
}

#[tokio::test]
async fn slow_consumer_gets_a_typed_error_instead_of_unbounded_buffering() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let options = SubscribeOptions::default()
        .buffer(2)
        .route_buffer(1)
        .slow_consumer_timeout(Duration::from_millis(60));
    let mut sub = client
        .subscribe_session(session_id(), options)
        .await
        .unwrap();
    expect_live(&mut sub, 0).await;
    // The consumer stops polling while the server keeps publishing.
    for _ in 0..40 {
        server.append_live(1);
    }
    assert!(
        eventually(Duration::from_secs(5), || client.stats().subscriptions == 0).await,
        "the route is closed once the consumer is too slow"
    );
    // Draining yields a contiguous prefix, then the typed error, then the end.
    let mut last = 0;
    let mut error = None;
    while let Some(item) = within(5, sub.next()).await {
        match item {
            Ok(SessionEvent::Event(e)) => {
                assert_eq!(e.sequence, last + 1, "prefix has no holes");
                last = e.sequence;
            }
            Ok(other) => panic!("unexpected {other:?}"),
            Err(e) => error = Some(e),
        }
    }
    assert!(
        matches!(error, Some(SubscriptionError::SlowConsumer { .. })),
        "{error:?}"
    );
    assert!(last < 40, "buffering was bounded (delivered {last} of 40)");
    // The connection itself is fine and a new subscription can resume.
    let mut again = client
        .subscribe_session(
            session_id(),
            SubscribeOptions::default().after_sequence(last),
        )
        .await
        .unwrap();
    expect_event(&mut again, last + 1).await;
    client.close().await;
}

#[tokio::test]
async fn automatic_acks_are_batched_and_follow_the_consumer() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let options = SubscribeOptions::default().ack(AckMode::Auto(AckPolicy {
        every_events: 3,
        max_delay: Duration::from_secs(60),
    }));
    let mut sub = client
        .subscribe_session(session_id(), options)
        .await
        .unwrap();
    expect_live(&mut sub, 0).await;
    server.append_live(7);
    for sequence in 1..=7 {
        expect_event(&mut sub, sequence).await;
    }
    // Crossing 3 and 6 polled events triggers acknowledgements.
    assert!(
        eventually(Duration::from_secs(2), || {
            server.acks().last().is_some_and(|last| *last >= 6)
        })
        .await
    );
    let acks = server.acks();
    assert!(acks.windows(2).all(|w| w[0] < w[1]), "monotonic: {acks:?}");
    assert!(
        acks.iter().all(|a| *a <= 7),
        "never ahead of the consumer: {acks:?}"
    );
    assert!(acks.len() <= 3, "batched, not one per event: {acks:?}");
    // Closing flushes the final acknowledgement.
    sub.close().await;
    assert!(eventually(Duration::from_secs(2), || server.acks().last() == Some(&7)).await);
    client.close().await;
}

#[tokio::test]
async fn manual_ack_mode_never_acks_on_its_own() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(
            session_id(),
            SubscribeOptions::default().ack(AckMode::Manual),
        )
        .await
        .unwrap();
    expect_live(&mut sub, 0).await;
    server.append_live(3);
    for sequence in 1..=3 {
        expect_event(&mut sub, sequence).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(server.acks().is_empty());
    assert_eq!(sub.ack(3).await.unwrap(), 3);
    assert_eq!(server.acks(), vec![3]);
    client.close().await;
}

#[tokio::test]
async fn dropping_the_subscription_unsubscribes_cleanly() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    assert_eq!(client.stats().subscriptions, 1);
    drop(sub);
    assert!(
        eventually(Duration::from_secs(3), || {
            !server.requests("session.unsubscribe").is_empty() && client.stats().subscriptions == 0
        })
        .await
    );
    client.close().await;
}

#[tokio::test]
async fn several_subscriptions_share_one_connection() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let mut a = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    let mut b = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    assert_ne!(a.info().subscription_id, b.info().subscription_id);
    expect_live(&mut a, 0).await;
    expect_live(&mut b, 0).await;
    server.append_live(3);
    for sequence in 1..=3 {
        expect_event(&mut a, sequence).await;
        expect_event(&mut b, sequence).await;
    }
    assert_eq!(server.connection_count(), 1);
    // Dropping one leaves the other running.
    drop(a);
    server.append_live(1);
    expect_event(&mut b, 4).await;
    client.close().await;
}

#[tokio::test]
async fn filtered_subscription_sends_the_filter_to_the_server() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let filter = craft_protocol::events::EventFilter {
        types: vec!["item.*".into()],
        ..Default::default()
    };
    let _sub = client
        .subscribe_session(session_id(), SubscribeOptions::default().filter(filter))
        .await
        .unwrap();
    let params = server.requests("session.subscribe")[0]
        .params
        .clone()
        .unwrap();
    assert_eq!(params["filter"]["types"], serde_json::json!(["item.*"]));
    client.close().await;
}

#[tokio::test]
async fn malformed_frames_from_the_server_are_ignored() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    expect_live(&mut sub, 0).await;
    server.push_text("{this is not json");
    server.push_text("[1,2,3]");
    server.push_text(r#"{"jsonrpc":"2.0","method":"event.notify","params":{"nonsense":1}}"#);
    server.append_live(1);
    expect_event(&mut sub, 1).await;
    client.close().await;
}

#[tokio::test]
async fn invalid_batches_end_the_subscription_with_a_typed_error() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(endpoint).await;
    let mut sub = client
        .subscribe_session(session_id(), SubscribeOptions::default())
        .await
        .unwrap();
    expect_live(&mut sub, 0).await;
    // Events outside the declared range violate the batch rules.
    server.push_raw_batch(&batch(SubscriptionPhase::Live, 0, 1, &[7]));
    let item = next(&mut sub).await;
    assert!(
        matches!(item, Err(SubscriptionError::InvalidBatch(_))),
        "{item:?}"
    );
    assert!(within(5, sub.next()).await.is_none());
    client.close().await;
}
