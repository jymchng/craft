//! Cross-crate streaming path (ADR 0015), end to end over a real socket:
//!
//! ```text
//! scripted producer ──► StoreGateway ──► SubscriptionHub ──► subscription bridge
//!   (craft-runtime)      ephemeral: EphemeralSink              stream.notify
//!                        durable:   event store ─► outbox ─►   event.notify
//!                                                                  │
//!                                   craft-client SessionSubscription + ItemTextTracker
//! ```
//!
//! The producer follows the agent loop's protocol for one assistant message
//! (create the item, coalesced deltas, periodic snapshots, completion) through
//! the **production gateway**, wired to the hub exactly as a daemon wires it.
//! Two SDK consumers reconstruct the text: one attached from the start, one
//! joining mid-stream.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Duration as ChronoDuration;
use common::{Options, TestServer};
use craft_application::ports::{
    AppendOptions, EphemeralSink, EventFilter, ItemRepo, LeaseRepo, MAX_PAGE_LIMIT,
    RandomIdGenerator, RuntimeRepo, WorkerGateway,
};
use craft_client::{
    Auth, Client, ConnectOptions, Endpoint, ItemTextTracker, SessionEvent, SubscribeOptions,
    TextState,
};
use craft_domain::clock::Clock;
use craft_domain::entities::{
    AssistantMessage, ExecutionLease, FencingToken, Item, ItemPayload, Runtime, StreamingText,
};
use craft_domain::events::payloads::{
    ItemCompletedPayload, ItemCreatedPayload, ItemDeltaPayload, ItemRefPayload,
    MessageUpdatedPayload,
};
use craft_domain::events::{EventPayload, NewEvent};
use craft_domain::ids::{SessionId, TurnId, WorkerId};
use craft_protocol::capabilities::CapabilitySet;
use craft_protocol::events::{ItemEventPayload, MessageEventPayload};
use craft_protocol::methods::ItemGetParams;
use craft_runtime::worker::{EventFactory, GatewayConfig, StoreGateway};
use futures::StreamExt;

const WAIT: Duration = Duration::from_secs(20);
const CHUNKS: [&str; 9] = [
    "The ", "quick ", "brown ", "fox ", "jumps ", "over ", "the ", "lazy ", "dog",
];
/// A snapshot is persisted with every third delta.
const SNAPSHOT_EVERY: usize = 3;
/// The late consumer joins after this many deltas.
const LATE_JOIN_AFTER: usize = 4;
const FINAL_TEXT: &str = "The quick brown fox jumps over the lazy dog.";

/// What one SDK consumer observed.
#[derive(Debug, Default, Clone)]
struct Observed {
    stream_updates: usize,
    gaps: usize,
    refetches: usize,
    text: String,
    state: Option<TextState>,
    completed: bool,
    durable_types: Vec<String>,
    durable_sequences: Vec<u64>,
    /// `item.*` / `message.updated` events decoded as their documented type.
    typed_payloads: usize,
}

type Shared = Arc<Mutex<Observed>>;

/// A scripted worker holding a live lease, writing through the production
/// gateway.
struct Producer {
    gateway: StoreGateway,
    factory: EventFactory,
    token: FencingToken,
    session: SessionId,
    turn: TurnId,
}

impl Producer {
    fn event(&self, payload: EventPayload) -> NewEvent {
        self.factory
            .event(self.factory.correlation(), self.session, payload)
            .unwrap()
            .with_turn(self.turn)
    }

    async fn publish(&self, payloads: Vec<EventPayload>) {
        let events = payloads.into_iter().map(|p| self.event(p)).collect();
        self.gateway
            .publish_events(&self.token, events, AppendOptions::default())
            .await
            .unwrap();
    }
}

async fn producer(ts: &TestServer, session: SessionId) -> Producer {
    let store = ts.harness.store.clone();
    let clock = ts.harness.clock.clone();
    let now = Clock::now(clock.as_ref());
    let mut runtime = Runtime::new(session, None, now);
    runtime.assign_worker(WorkerId::new()).unwrap();
    runtime.begin_start().unwrap();
    runtime.mark_running(now).unwrap();
    RuntimeRepo::create(&store, runtime.clone()).await.unwrap();
    let token = runtime.fencing_token().unwrap();
    LeaseRepo::issue(
        &store,
        ExecutionLease::issue(token, now, ChronoDuration::minutes(10)).unwrap(),
        now,
    )
    .await
    .unwrap();
    let factory = EventFactory::new(clock, Arc::new(RandomIdGenerator));
    // The daemon hookup: the hub is the gateway's ephemeral sink.
    let hub: Arc<dyn EphemeralSink> = ts.services.events.hub().clone();
    let gateway = StoreGateway::new(
        ts.harness.ctx.ports.clone(),
        factory.clone(),
        GatewayConfig::default(),
    )
    .with_ephemeral_sink(hub);
    Producer {
        gateway,
        factory,
        token,
        session,
        turn: TurnId::new(),
    }
}

async fn sdk_client(ts: &TestServer) -> Client {
    let caps = CapabilitySet::try_from_names(["streaming", "transcript.read"]).unwrap();
    let options = ConnectOptions::new(Endpoint::Unix(ts.handle.unix_path().unwrap().to_owned()))
        .with_auth(Auth::LocalOwnerSocket)
        .with_capabilities(caps);
    tokio::time::timeout(WAIT, Client::connect(options))
        .await
        .expect("connect in time")
        .unwrap()
}

/// Consumes the session until the item completes, driving an
/// `ItemTextTracker` and refetching through `item.get` whenever it asks.
async fn consume(client: Client, session: SessionId, after: u64, shared: Shared) {
    let session_id: craft_protocol::ids::SessionId = session.to_string().parse().unwrap();
    let mut sub = client
        .subscribe_session(
            session_id,
            SubscribeOptions::default().after_sequence(after),
        )
        .await
        .unwrap();
    let mut tracker = ItemTextTracker::default();
    let mut item_id = None;
    while let Some(next) = sub.next().await {
        let event = next.expect("no subscription error");
        match &event {
            SessionEvent::Stream(u) => {
                let mut o = shared.lock().unwrap();
                o.stream_updates += 1;
                o.gaps += usize::from(u.gap);
                if item_id.is_none() {
                    item_id.clone_from(&u.item_id);
                }
            }
            SessionEvent::Event(e) => {
                // The server sends the documented payload types, nothing
                // else: the SDK's typed views decode real events.
                let mut typed = 0;
                if e.event_type.starts_with("item.") {
                    let p: ItemEventPayload = e
                        .payload_as()
                        .unwrap_or_else(|err| panic!("{}: {err}: {}", e.event_type, e.payload));
                    assert!(p.item.raw.is_some(), "items carry their fallback");
                    assert!(e.payload.get("item_id").is_none(), "no stored shape");
                    typed += 1;
                }
                if e.event_type == "message.updated" {
                    let p: MessageEventPayload = e.payload_as().unwrap();
                    assert!(p.snapshot.is_some(), "the snapshot notice");
                    assert!(p.entry.content.is_empty(), "no text in the notice");
                    typed += 1;
                }
                let mut o = shared.lock().unwrap();
                o.typed_payloads += typed;
                o.durable_types.push(e.event_type.clone());
                o.durable_sequences.push(e.sequence);
            }
            _ => {}
        }
        let changed = tracker.apply_session_event(&event);
        if item_id.is_none() {
            item_id = changed.first().cloned();
        }
        // The refetch hook: fetch the durable snapshot of every item the
        // tracker could not keep contiguous.
        for id in changed {
            if tracker.state(&id) == Some(TextState::NeedsRefetch) {
                let fetched = client
                    .items()
                    .get(ItemGetParams {
                        item_id: id.clone(),
                    })
                    .await
                    .unwrap();
                tracker.apply_item(&fetched.item);
                shared.lock().unwrap().refetches += 1;
            }
        }
        if let Some(id) = &item_id {
            let mut o = shared.lock().unwrap();
            o.text = tracker.text(id).unwrap_or_default().to_owned();
            o.state = tracker.state(id);
            if o.state == Some(TextState::Complete) {
                o.completed = true;
                break;
            }
        }
    }
    sub.close().await;
    client.close().await;
}

async fn wait_for(what: &str, shared: &Shared, pred: impl Fn(&Observed) -> bool) -> Observed {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let snapshot = shared.lock().unwrap().clone();
        if pred(&snapshot) {
            return snapshot;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}: {snapshot:?}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_sdk_reconstructs_streamed_text_and_then_sees_the_durable_completion() {
    let ts = TestServer::start(Options::default()).await;
    let session = ts.harness.seed_session("streaming e2e").await.id;
    let p = producer(&ts, session).await;

    // Consumer A is attached before anything is produced.
    let early: Shared = Shared::default();
    let early_task = tokio::spawn(consume(sdk_client(&ts).await, session, 0, early.clone()));
    let hub = ts.services.events.hub().clone();
    tokio::time::timeout(WAIT, async {
        while hub.subscriber_count(&session) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the early consumer subscribed");

    // 1. The item is created once (durable).
    let now = Clock::now(ts.harness.clock.as_ref());
    let ordinal = ItemRepo::next_ordinal(&ts.harness.store, &session)
        .await
        .unwrap();
    let mut item = Item::new(
        session,
        p.turn,
        ordinal,
        ItemPayload::AssistantMessage(AssistantMessage {
            content: StreamingText::partial(),
            model: None,
        }),
        now,
    );
    item.start().unwrap();
    p.gateway.put_item(&p.token, item.clone()).await.unwrap();
    p.publish(vec![
        EventPayload::ItemCreated(ItemCreatedPayload {
            item_id: item.id,
            ordinal: item.ordinal,
            kind: item.kind(),
            payload: item.payload.clone(),
        }),
        EventPayload::ItemStarted(ItemRefPayload { item_id: item.id }),
    ])
    .await;

    // 2. Coalesced deltas (ephemeral) with periodic snapshots (durable row +
    //    `message.updated`), exactly in the agent loop's order.
    let late: Shared = Shared::default();
    let mut late_task = None;
    let mut streamed = String::new();
    for (i, chunk) in CHUNKS.iter().enumerate() {
        let index = i as u64 + 1;
        item.apply_delta(index, chunk).unwrap();
        streamed.push_str(chunk);
        let mut events = vec![EventPayload::ItemDelta(ItemDeltaPayload {
            item_id: item.id,
            delta_index: index,
            text: (*chunk).to_owned(),
        })];
        if (i + 1).is_multiple_of(SNAPSHOT_EVERY) {
            p.gateway.put_item(&p.token, item.clone()).await.unwrap();
            events.push(EventPayload::MessageUpdated(MessageUpdatedPayload {
                message_id: item.id,
                through_delta_index: index,
                chars: streamed.len() as u64,
            }));
        }
        p.publish(events).await;
        // The early consumer keeps up with every delta.
        wait_for("the early consumer", &early, |o| o.stream_updates == i + 1).await;
        if i + 1 == LATE_JOIN_AFTER {
            // Consumer B joins mid-stream: live deltas only from here on.
            late_task = Some(tokio::spawn(consume(
                sdk_client(&ts).await,
                session,
                0,
                late.clone(),
            )));
            tokio::time::timeout(WAIT, async {
                while hub.subscriber_count(&session) < 2 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("the late consumer subscribed");
        }
    }

    // Before completion: the early consumer rebuilt the whole streamed text
    // from deltas alone, without a single refetch.
    let a = wait_for("the early text", &early, |o| o.text == streamed).await;
    assert_eq!(a.state, Some(TextState::Streaming));
    assert_eq!(a.stream_updates, CHUNKS.len());
    assert_eq!((a.gaps, a.refetches), (0, 0), "{a:?}");
    assert!(!a.completed);
    // The late consumer healed from a durable snapshot plus live deltas.
    let b = wait_for("the late text", &late, |o| {
        o.text == streamed && o.state == Some(TextState::Streaming)
    })
    .await;
    assert!(b.gaps >= 1, "joining mid-stream is announced: {b:?}");
    assert!(b.refetches >= 1, "it fetched the durable snapshot: {b:?}");
    assert!(
        b.stream_updates < CHUNKS.len(),
        "deltas produced before it joined were never replayed: {b:?}"
    );

    // 3. Completion with the authoritative final text (durable).
    item.complete(Some(FINAL_TEXT.to_owned()), now).unwrap();
    p.gateway.put_item(&p.token, item.clone()).await.unwrap();
    p.publish(vec![EventPayload::ItemCompleted(ItemCompletedPayload {
        item_id: item.id,
        payload: item.payload.clone(),
    })])
    .await;

    for (name, shared, task) in [
        ("early", &early, Some(early_task)),
        ("late", &late, late_task),
    ] {
        tokio::time::timeout(WAIT, task.unwrap())
            .await
            .unwrap_or_else(|_| panic!("{name} consumer finished"))
            .unwrap();
        let o = shared.lock().unwrap().clone();
        assert!(o.completed, "{name}: {o:?}");
        assert_eq!(o.text, FINAL_TEXT, "{name}: the durable final text wins");
        assert_eq!(o.state, Some(TextState::Complete));
        // Durable events arrived exactly once, in order, without holes, and
        // none of them is a delta.
        assert!(
            o.durable_sequences.windows(2).all(|w| w[0] + 1 == w[1]),
            "{name}: {:?}",
            o.durable_sequences
        );
        assert_eq!(o.durable_sequences.first(), Some(&1), "{name}");
        assert!(
            !o.durable_types.iter().any(|t| t == "item.delta"),
            "{name}: {:?}",
            o.durable_types
        );
        assert!(
            o.typed_payloads >= 6,
            "{name}: item.created, item.started, 3 snapshot notices, item.completed: {o:?}"
        );
        for expected in ["item.created", "message.updated", "item.completed"] {
            assert!(
                o.durable_types.iter().any(|t| t == expected),
                "{name} missed {expected}: {:?}",
                o.durable_types
            );
        }
    }

    // The log holds no stream event and its sequences are contiguous: the
    // deltas never consumed a sequence number.
    let log = ts
        .harness
        .ctx
        .ports
        .events
        .read_range(
            &session,
            None,
            None,
            MAX_PAGE_LIMIT,
            &EventFilter::default(),
        )
        .await
        .unwrap();
    assert!(
        log.iter()
            .all(|e| e.envelope.event_type.to_string() != "item.delta")
    );
    assert_eq!(
        log.iter().map(|e| e.sequence.get()).collect::<Vec<_>>(),
        (1..=log.len() as u64).collect::<Vec<_>>()
    );
    // 1 session.created + 2 (created, started) + 3 snapshots + 1 completed.
    assert_eq!(log.len(), 1 + 2 + CHUNKS.len() / SNAPSHOT_EVERY + 1);
    let stats = p.gateway.ephemeral_stats();
    assert_eq!(stats.routed, CHUNKS.len() as u64);
    assert_eq!((stats.no_sink, stats.unplaced, stats.stale), (0, 0, 0));
    ts.shutdown().await;
}
