//! The gateway's ephemeral path (ADR 0015): stream events are routed to the
//! `EphemeralSink`, never to the event store; the fence still applies.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use craft_application::ports::{
    AppendOptions, EphemeralEvent, EphemeralReceipt, EphemeralRejected, EphemeralSink, LeaseRepo,
    PortError, PortResult, StreamKey, WorkerGateway,
};
use craft_domain::clock::Clock;
use craft_domain::entities::{
    AssistantMessage, ExecutionLease, FencingToken, Item, ItemPayload, StreamingText,
};
use craft_domain::events::payloads::{
    AgentProgressPayload, ItemDeltaPayload, OutputStream, ToolExecutionOutputPayload,
};
use craft_domain::events::{EventPayload, NewEvent};
use craft_domain::ids::{DelegationId, ItemId, SessionId, ToolExecutionId, TurnId, WorkerId};
use craft_domain::sequence::Ordinal;
use craft_runtime::worker::{EphemeralRouting, GatewayConfig, StoreGateway, is_fenced};
use support_supervisor::helpers::{factory, plain_event};
use support_supervisor::{ScriptedRunner, Stack, StackOptions, World};

/// Records what the gateway offers.
#[derive(Default)]
struct Recorder(Mutex<Vec<EphemeralEvent>>);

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

struct Rig {
    world: World,
    stack: Stack,
    session: SessionId,
    turn: TurnId,
    token: FencingToken,
    sink: Arc<Recorder>,
    /// A gateway over the same store with the recorder wired.
    gw: StoreGateway,
}

async fn rig_with(routing: EphemeralRouting) -> Rig {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "work").await;
    runner.wait_started(1).await;
    let token = runner.log()[0].token;
    let sink = Arc::new(Recorder::default());
    let gw = StoreGateway::new(
        world.ports(),
        factory(&world.clock),
        GatewayConfig::default(),
    )
    .with_ephemeral_routing(routing)
    .with_ephemeral_sink(sink.clone());
    Rig {
        world,
        stack,
        session,
        turn,
        token,
        sink,
        gw,
    }
}

async fn rig() -> Rig {
    rig_with(EphemeralRouting::default()).await
}

impl Rig {
    fn event(&self, payload: EventPayload) -> NewEvent {
        let f = factory(&self.world.clock);
        f.event(f.correlation(), self.session, payload)
            .unwrap()
            .with_turn(self.turn)
    }

    fn delta(&self, item: ItemId, index: u64, text: &str) -> NewEvent {
        self.event(EventPayload::ItemDelta(ItemDeltaPayload {
            item_id: item,
            delta_index: index,
            text: text.to_owned(),
        }))
    }

    /// A streaming assistant message, inserted through the gateway.
    async fn streaming_item(&self) -> Item {
        let mut item = Item::new(
            self.session,
            self.turn,
            Ordinal::new(40).unwrap(),
            ItemPayload::AssistantMessage(AssistantMessage {
                content: StreamingText::partial(),
                model: None,
            }),
            self.world.clock.now(),
        );
        item.start().unwrap();
        self.gw.put_item(&self.token, item.clone()).await.unwrap();
        item
    }

    async fn head(&self) -> u64 {
        self.stack
            .ports
            .events
            .last_sequence(&self.session)
            .await
            .unwrap()
            .map_or(0, |s| s.get())
    }

    /// Supersede the worker: the token of this rig becomes stale.
    async fn supersede(&self) {
        let ports = &self.stack.ports;
        let mut rt = ports.runtimes.get(&self.token.runtime_id).await.unwrap();
        rt.begin_recovery().unwrap();
        ports
            .runtimes
            .update(rt.clone(), rt.generation)
            .await
            .unwrap();
        ports
            .runtimes
            .bump_generation(&self.token.runtime_id, rt.generation, WorkerId::new())
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn ephemeral_types_go_to_the_sink_and_durable_types_to_the_store() {
    let r = rig().await;
    let item = r.streaming_item().await;
    let before = r.stack.events(r.session).await.len();
    let head_before = r.head().await;

    // One mixed batch, the way the agent loop flushes a delta with the
    // durable events that follow it.
    let stored =
        r.gw.publish_events(
            &r.token,
            vec![
                r.delta(item.id, 1, "Hel"),
                plain_event(&r.world.clock, r.session),
                r.delta(item.id, 2, "lo"),
            ],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(stored.len(), 1, "only the durable event is persisted");
    assert_eq!(stored[0].envelope.event_type.to_string(), "turn.queued");
    assert_eq!(stored[0].sequence.get(), head_before + 1);

    // An ephemeral-only batch persists nothing and consumes no sequence.
    let stored =
        r.gw.publish_events(
            &r.token,
            vec![r.delta(item.id, 3, " world")],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    assert!(stored.is_empty());
    assert_eq!(r.stack.events(r.session).await.len(), before + 1);
    assert_eq!(r.head().await, head_before + 1);
    assert_eq!(r.stack.count_events(r.session, "item.delta").await, 0);

    let got = r.sink.take();
    assert_eq!(
        got.iter()
            .map(|e| (e.stream_seq, e.offset, e.gap))
            .collect::<Vec<_>>(),
        vec![
            (1, Some(0), false),
            (2, Some(3), false),
            (3, Some(5), false)
        ]
    );
    for e in &got {
        assert_eq!(e.session_id, r.session);
        assert_eq!(e.key(), Some(StreamKey::Item(item.id)));
        // Stamped with the writer like a durable event would be.
        assert_eq!(e.event.runtime_id, Some(r.token.runtime_id));
        assert_eq!(e.event.runtime_generation, Some(r.token.generation));
        assert_eq!(e.event.turn_id, Some(r.turn));
    }
    // The anchor is the durable head this gateway had seen: the third delta
    // was emitted after the durable event of the first batch.
    assert_eq!(got[2].anchor.map(|s| s.get()), Some(head_before + 1));
    let stats = r.gw.ephemeral_stats();
    assert_eq!((stats.routed, stats.no_sink, stats.unplaced), (3, 0, 0));
    r.stack.shutdown_all().await;
}

#[tokio::test]
async fn tool_output_and_agent_progress_are_routed_too() {
    let r = rig().await;
    let tool = ToolExecutionId::new();
    let delegation = DelegationId::new();
    let before = r.stack.events(r.session).await.len();
    let chunk = |index, stream, text: &str| {
        r.event(EventPayload::ToolExecutionOutput(
            ToolExecutionOutputPayload {
                tool_execution_id: tool,
                stream,
                chunk_index: index,
                text: text.to_owned(),
            },
        ))
    };
    let progress = |message: &str| {
        r.event(EventPayload::AgentProgress(AgentProgressPayload {
            delegation_id: delegation,
            message: message.to_owned(),
            percent: None,
            tool_call_count: None,
            last_tool: None,
        }))
    };
    r.gw.publish_events(
        &r.token,
        vec![
            chunk(1, OutputStream::Stdout, "compiling\n"),
            chunk(2, OutputStream::Stderr, "warning\n"),
            chunk(3, OutputStream::Stdout, "done\n"),
            progress("reading"),
            progress("writing"),
        ],
        AppendOptions::default(),
    )
    .await
    .unwrap();
    let got = r.sink.take();
    assert_eq!(
        got.iter()
            .map(|e| (e.key().unwrap(), e.stream_seq, e.offset))
            .collect::<Vec<_>>(),
        vec![
            (StreamKey::ToolExecution(tool), 1, Some(0)),
            (StreamKey::ToolExecution(tool), 2, Some(0)),
            (StreamKey::ToolExecution(tool), 3, Some(10)),
            (StreamKey::Delegation(delegation), 1, None),
            (StreamKey::Delegation(delegation), 2, None),
        ]
    );
    assert_eq!(r.stack.events(r.session).await.len(), before);
    r.stack.shutdown_all().await;
}

#[tokio::test]
async fn without_a_sink_stream_events_are_counted_and_dropped_not_stored() {
    let r = rig().await;
    // The stack's own gateway was built with the plain constructor.
    let gw = &r.stack.gateway;
    let before = r.stack.events(r.session).await.len();
    let stored = gw
        .publish_events(
            &r.token,
            vec![
                r.delta(ItemId::new(), 1, "x"),
                r.delta(ItemId::new(), 1, "y"),
            ],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    assert!(stored.is_empty());
    assert_eq!(r.stack.events(r.session).await.len(), before);
    let stats = gw.ephemeral_stats();
    assert_eq!(stats.no_sink, 2);
    assert_eq!(stats.routed, 0);
    assert!(r.sink.take().is_empty());
    r.stack.shutdown_all().await;
}

#[tokio::test]
async fn a_stale_token_delivers_nothing() {
    // Zero TTL: every ephemeral batch is checked against the store.
    let r = rig_with(EphemeralRouting {
        fence_ttl: Duration::zero(),
        ..EphemeralRouting::default()
    })
    .await;
    let item = r.streaming_item().await;
    r.gw.publish_events(
        &r.token,
        vec![r.delta(item.id, 1, "a")],
        AppendOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(r.sink.take().len(), 1);

    r.supersede().await;
    let before = r.stack.events(r.session).await.len();
    let err =
        r.gw.publish_events(
            &r.token,
            vec![r.delta(item.id, 2, "b")],
            AppendOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(is_fenced(&err), "{err}");
    // A mixed batch from the stale worker: nothing delivered, nothing stored.
    let err =
        r.gw.publish_events(
            &r.token,
            vec![
                r.delta(item.id, 2, "b"),
                plain_event(&r.world.clock, r.session),
            ],
            AppendOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(is_fenced(&err), "{err}");
    assert!(r.sink.take().is_empty(), "a stale worker delivers nothing");
    assert_eq!(r.stack.events(r.session).await.len(), before);
    r.stack.shutdown_all().await;
}

#[tokio::test]
async fn the_cached_fence_expires_and_any_durable_call_invalidates_it() {
    let r = rig().await; // default TTL: 1 s on the injected clock
    let item = r.streaming_item().await;
    let rr = &r;
    let item_id = item.id;
    let send = move |index: u64| {
        let ev = rr.delta(item_id, index, "x");
        async move {
            rr.gw
                .publish_events(&rr.token, vec![ev], AppendOptions::default())
                .await
        }
    };
    send(1).await.unwrap();
    r.supersede().await;

    // Documented trade-off: within the TTL the cached verdict still vouches
    // for ephemeral-only batches of the superseded worker...
    send(2).await.unwrap();
    assert_eq!(r.sink.take().len(), 2);
    // ...but not once it expired.
    r.world.clock.advance(Duration::milliseconds(1001));
    assert!(is_fenced(&send(3).await.unwrap_err()));
    assert!(r.sink.take().is_empty());

    // And never past a durable call: the snapshot write is fenced, which
    // invalidates the verdict immediately (no clock advance needed).
    let r2 = rig().await;
    let item2 = r2.streaming_item().await;
    r2.gw
        .publish_events(
            &r2.token,
            vec![r2.delta(item2.id, 1, "x")],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    r2.supersede().await;
    assert!(is_fenced(
        &r2.gw.put_item(&r2.token, item2.clone()).await.unwrap_err()
    ));
    let err = r2
        .gw
        .publish_events(
            &r2.token,
            vec![r2.delta(item2.id, 2, "y")],
            AppendOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(is_fenced(&err), "{err}");
    assert_eq!(r2.sink.take().len(), 1, "only the pre-fence delta");
    r.stack.shutdown_all().await;
    r2.stack.shutdown_all().await;
}

#[tokio::test]
async fn stream_events_of_another_session_or_runtime_are_rejected() {
    let r = rig().await;
    let other = r.stack.create_session(&r.world).await;
    let f = factory(&r.world.clock);
    let foreign = f
        .event(
            f.correlation(),
            other,
            EventPayload::ItemDelta(ItemDeltaPayload {
                item_id: ItemId::new(),
                delta_index: 1,
                text: "leak".into(),
            }),
        )
        .unwrap();
    let err =
        r.gw.publish_events(&r.token, vec![foreign], AppendOptions::default())
            .await
            .unwrap_err();
    assert!(is_fenced(&err), "{err}");

    let mut misattributed = r.delta(ItemId::new(), 1, "x");
    misattributed.runtime_id = Some(craft_domain::ids::RuntimeId::new());
    let err =
        r.gw.publish_events(&r.token, vec![misattributed], AppendOptions::default())
            .await
            .unwrap_err();
    assert!(is_fenced(&err), "{err}");
    assert!(r.sink.take().is_empty());
    r.stack.shutdown_all().await;
}

#[tokio::test]
async fn snapshots_keep_offsets_exact_and_completion_ends_the_stream() {
    let r = rig().await;
    let mut item = r.streaming_item().await;
    let rr = &r;
    let publish = move |ev: NewEvent| async move {
        rr.gw
            .publish_events(&rr.token, vec![ev], AppendOptions::default())
            .await
            .unwrap();
    };
    publish(r.delta(item.id, 1, "Hello")).await;
    item.apply_delta(1, "Hello").unwrap();
    // The agent loop persists the snapshot *before* publishing the delta the
    // snapshot already includes.
    item.apply_delta(2, ", wor").unwrap();
    r.gw.put_item(&r.token, item.clone()).await.unwrap();
    publish(r.delta(item.id, 2, ", wor")).await;
    publish(r.delta(item.id, 3, "ld")).await;
    assert_eq!(
        r.sink
            .take()
            .iter()
            .map(|e| (e.stream_seq, e.offset))
            .collect::<Vec<_>>(),
        vec![(1, Some(0)), (2, Some(5)), (3, Some(10))]
    );

    // Completion settles the item: a late delta of it is not delivered.
    item.apply_delta(3, "ld").unwrap();
    item.complete(Some("Hello, world".into()), r.world.clock.now())
        .unwrap();
    r.gw.put_item(&r.token, item.clone()).await.unwrap();
    publish(r.delta(item.id, 4, "!")).await;
    assert!(r.sink.take().is_empty());
    assert_eq!(r.gw.ephemeral_stats().unplaced, 1);
    r.stack.shutdown_all().await;
}

/// A `LeaseRepo` whose fence check can be made to fail transiently.
struct FlakyLeases {
    inner: Arc<dyn LeaseRepo>,
    down: AtomicBool,
}

#[async_trait::async_trait]
impl LeaseRepo for FlakyLeases {
    async fn issue(&self, lease: ExecutionLease, now: DateTime<Utc>) -> PortResult<()> {
        self.inner.issue(lease, now).await
    }

    async fn get(&self, session: &SessionId) -> PortResult<Option<ExecutionLease>> {
        self.inner.get(session).await
    }

    async fn validate(
        &self,
        token: &FencingToken,
        now: DateTime<Utc>,
    ) -> PortResult<ExecutionLease> {
        if self.down.load(Ordering::SeqCst) {
            return Err(PortError::Unavailable("db down".into()));
        }
        self.inner.validate(token, now).await
    }

    async fn renew(
        &self,
        token: &FencingToken,
        now: DateTime<Utc>,
        ttl: Duration,
    ) -> PortResult<ExecutionLease> {
        self.inner.renew(token, now, ttl).await
    }

    async fn release(&self, token: &FencingToken, now: DateTime<Utc>) -> PortResult<()> {
        self.inner.release(token, now).await
    }

    async fn list_expired(&self, now: DateTime<Utc>) -> PortResult<Vec<ExecutionLease>> {
        self.inner.list_expired(now).await
    }
}

#[tokio::test]
async fn a_store_outage_drops_live_output_without_failing_the_producer() {
    let r = rig().await;
    let mut ports = r.world.ports();
    let leases = Arc::new(FlakyLeases {
        inner: ports.leases.clone(),
        down: AtomicBool::new(false),
    });
    ports.leases = leases.clone();
    let gw = StoreGateway::new(ports, factory(&r.world.clock), GatewayConfig::default())
        .with_ephemeral_routing(EphemeralRouting {
            fence_ttl: Duration::zero(),
            ..EphemeralRouting::default()
        })
        .with_ephemeral_sink(r.sink.clone());
    let item = ItemId::new();
    gw.publish_events(
        &r.token,
        vec![r.delta(item, 1, "a")],
        AppendOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(r.sink.take().len(), 1);

    // The fence cannot be checked: the update is dropped (it must not be
    // delivered unverified) and the producer is not failed for live output.
    leases.down.store(true, Ordering::SeqCst);
    let stored = gw
        .publish_events(
            &r.token,
            vec![r.delta(item, 2, "b")],
            AppendOptions::default(),
        )
        .await
        .expect("a stream update never fails the turn on a transient outage");
    assert!(stored.is_empty());
    assert!(r.sink.take().is_empty());
    assert_eq!(gw.ephemeral_stats().unverified, 1);
    // A durable write during the outage still fails, as a transient error.
    let err = gw
        .publish_events(
            &r.token,
            vec![plain_event(&r.world.clock, r.session)],
            AppendOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(err.is_transient(), "{err}");
    assert!(!is_fenced(&err));

    // After the outage delta 3 follows a hole: not delivered until a snapshot.
    leases.down.store(false, Ordering::SeqCst);
    gw.publish_events(
        &r.token,
        vec![r.delta(item, 3, "c")],
        AppendOptions::default(),
    )
    .await
    .unwrap();
    assert!(r.sink.take().is_empty());
    assert_eq!(gw.ephemeral_stats().unplaced, 1);
    r.stack.shutdown_all().await;
}
