//! The hub's ephemeral path (ADR 0015): live-only delivery of stream updates
//! through the `EphemeralSink` port.
#![cfg(feature = "memory")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "services_events_common/mod.rs"]
mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use craft_application::ports::{
    AppendOptions, EphemeralEvent, EphemeralRejected, EphemeralSink, EventFilter, StreamKey,
};
use craft_application::services::hub::{
    SubscribeRequest, Subscription, SubscriptionFrame, SubscriptionHub,
};
use craft_application::services::testing::Harness;
use craft_domain::entities::{CapabilitySet, ClientCapability};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{AgentProgressPayload, OutputStream, ProcessOutputPayload};
use craft_domain::ids::{DelegationId, ItemId, ProcessId, SessionId};

use common::{append, delta, drain, heartbeat, limits, seq, seqs, turn_queued};

struct Rig {
    h: Harness,
    sid: SessionId,
    hub: Arc<SubscriptionHub>,
    sink: Arc<dyn EphemeralSink>,
}

async fn rig(buffer: usize, eph: usize) -> Rig {
    let h = Harness::with_limits(limits(buffer, eph)).await;
    let session = h.seed_session("stream").await;
    let hub = SubscriptionHub::new(h.ctx.clone());
    Rig {
        sid: session.id,
        h,
        sink: hub.clone(),
        hub,
    }
}

impl Rig {
    async fn streaming_sub(&self, sid: SessionId) -> Subscription {
        let caps: CapabilitySet = [ClientCapability::Streaming].into_iter().collect();
        let mut sub = self
            .hub
            .subscribe(
                &self.h.owner,
                SubscribeRequest::new(sid)
                    .capabilities(caps)
                    .with_ephemeral(),
            )
            .await
            .unwrap();
        drain(&mut sub);
        sub
    }

    fn offer(&self, sid: SessionId, item: ItemId, index: u64) -> usize {
        self.sink
            .offer(
                EphemeralEvent::new(delta(&self.h, sid, item, index), index)
                    .with_offset((index - 1) * 2),
            )
            .unwrap()
            .offered_to
    }

    async fn durable_count(&self, sid: SessionId) -> u64 {
        self.h
            .ctx
            .ports
            .events
            .count(&sid, &EventFilter::default())
            .await
            .unwrap()
    }
}

fn ephemeral(frames: Vec<SubscriptionFrame>) -> Vec<EphemeralEvent> {
    frames
        .into_iter()
        .filter_map(|f| match f {
            SubscriptionFrame::Ephemeral(e) => Some(e),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn updates_reach_only_live_streaming_subscribers_of_their_session() {
    let r = rig(64, 16).await;
    let other = r.h.seed_session("other").await.id;
    let item = ItemId::new();

    // Nobody is watching yet: accepted, counted, gone.
    assert_eq!(r.offer(r.sid, item, 1), 0);
    assert_eq!(r.hub.ephemeral_stats().unobserved, 1);

    let mut a = r.streaming_sub(r.sid).await;
    let mut b = r.streaming_sub(r.sid).await;
    let mut foreign = r.streaming_sub(other).await;
    // Subscribed but did not ask for ephemeral frames.
    let mut durable_only = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid))
        .await
        .unwrap();
    drain(&mut durable_only);

    assert_eq!(r.offer(r.sid, item, 2), 2, "both streaming subscribers");
    assert_eq!(r.offer(r.sid, item, 3), 2);
    for sub in [&mut a, &mut b] {
        let got = ephemeral(drain(sub));
        assert_eq!(
            got.iter().map(|e| e.stream_seq).collect::<Vec<_>>(),
            vec![2, 3],
            "the update published before subscribing is never replayed"
        );
        assert_eq!(got[0].offset, Some(2));
        assert!(got.iter().all(|e| !e.gap));
        assert!(got.iter().all(|e| e.session_id == r.sid));
    }
    assert!(drain(&mut foreign).is_empty(), "no cross-session leakage");
    assert!(drain(&mut durable_only).is_empty());

    // Unsubscribing stops delivery immediately.
    drop(a);
    b.close();
    assert_eq!(r.offer(r.sid, item, 4), 0);
    let stats = r.hub.ephemeral_stats();
    assert_eq!(stats.published, 4);
    assert_eq!(stats.queued, 4);
    assert_eq!(stats.unobserved, 2);
    assert_eq!(stats.dropped, 0);
}

#[tokio::test]
async fn nothing_ephemeral_reaches_the_store_or_the_sequence_space() {
    let r = rig(64, 16).await;
    let item = ItemId::new();
    let mut sub = r.streaming_sub(r.sid).await;
    let before_count = r.durable_count(r.sid).await;
    let before_head = r.h.store.head(&r.sid);
    let before_outbox = r.h.ctx.ports.outbox.pending_count().await.unwrap();

    for i in 1..=50 {
        r.offer(r.sid, item, i);
    }
    assert_eq!(ephemeral(drain(&mut sub)).len(), 16, "bounded queue");

    assert_eq!(r.durable_count(r.sid).await, before_count);
    assert_eq!(r.h.store.head(&r.sid), before_head);
    assert_eq!(
        r.h.ctx.ports.outbox.pending_count().await.unwrap(),
        before_outbox
    );
    // The next durable event takes the very next sequence number.
    let ev = append(&r.h, r.sid, 1).await;
    assert_eq!(Some(ev[0].sequence), before_head.map(|h| h.next()));
    // The subscriber's durable cursor never moved for ephemeral frames.
    assert_eq!(sub.delivered_through(), before_head);
}

#[tokio::test]
async fn a_stalled_subscriber_is_bounded_and_never_delays_durable_frames() {
    const CAP: usize = 8;
    let r = rig(64, CAP).await;
    let item = ItemId::new();
    let mut stalled = r.streaming_sub(r.sid).await;
    let mut healthy = r.streaming_sub(r.sid).await;

    // 5000 updates while `stalled` reads nothing; `healthy` keeps up.
    let started = Instant::now();
    let mut healthy_seen = 0usize;
    for i in 1..=5000u64 {
        r.offer(r.sid, item, i);
        assert!(
            stalled.buffered_len().1 <= CAP,
            "ephemeral queue is bounded"
        );
        assert_eq!(stalled.buffered_len().0, 0, "durable queue is untouched");
        healthy_seen += ephemeral(drain(&mut healthy)).len();
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "publishing never waits for a stalled subscriber"
    );
    assert_eq!(healthy_seen, 5000, "a healthy subscriber loses nothing");

    // A durable event published now is the very next thing the stalled
    // subscriber sees, ahead of everything ephemeral, and it was not
    // terminated as a slow consumer.
    let durable = append(&r.h, r.sid, 1).await;
    r.hub.publish(&durable);
    let frames = drain(&mut stalled);
    assert!(
        matches!(&frames[0], SubscriptionFrame::Event(e) if e.sequence == durable[0].sequence),
        "durable first: {:?}",
        frames.first()
    );
    assert_eq!(seqs(&frames), vec![durable[0].sequence.get()]);
    let late = ephemeral(frames);
    assert_eq!(late.len(), CAP);
    // What survived is the newest tail, in order, and the first survivor
    // tells the consumer that updates were lost.
    assert_eq!(
        late.iter().map(|e| e.stream_seq).collect::<Vec<_>>(),
        (5000 - CAP as u64 + 1..=5000).collect::<Vec<_>>()
    );
    assert!(late[0].gap);
    assert!(late[1..].iter().all(|e| !e.gap));
    assert_eq!(r.hub.ephemeral_stats().dropped, 5000 - CAP as u64);
}

#[tokio::test]
async fn overflow_evicts_the_oldest_overall_and_marks_the_entity_that_lost() {
    let r = rig(64, 2).await;
    let mut sub = r.streaming_sub(r.sid).await;
    let process = ProcessId::new();
    let delegation = DelegationId::new();
    let cmd = r.h.ctx.system_command("test");
    let chunk = |index: u64| {
        r.h.ctx
            .event(
                &cmd,
                r.sid,
                EventPayload::ProcessOutput(ProcessOutputPayload {
                    process_id: process,
                    stream: OutputStream::Stdout,
                    chunk_index: index,
                    text: format!("line {index}\n"),
                }),
            )
            .unwrap()
    };
    let progress = |n: u64| {
        r.h.ctx
            .event(
                &cmd,
                r.sid,
                EventPayload::AgentProgress(AgentProgressPayload {
                    delegation_id: delegation,
                    message: format!("step {n}"),
                    percent: None,
                    tool_call_count: None,
                    last_tool: None,
                }),
            )
            .unwrap()
    };
    r.sink.offer(EphemeralEvent::new(chunk(1), 1)).unwrap();
    r.sink.offer(EphemeralEvent::new(chunk(2), 2)).unwrap();
    // Full, and the delegation has nothing queued: the oldest overall
    // (process chunk 1) makes room.
    r.sink.offer(EphemeralEvent::new(progress(1), 1)).unwrap();
    let got = ephemeral(drain(&mut sub));
    assert_eq!(
        got.iter()
            .map(|e| (e.key().unwrap(), e.stream_seq, e.gap))
            .collect::<Vec<_>>(),
        vec![
            (StreamKey::Process(process), 2, true),
            (StreamKey::Delegation(delegation), 1, false),
        ]
    );
    // The marker is consumed: later updates of the process are clean.
    r.sink.offer(EphemeralEvent::new(chunk(3), 3)).unwrap();
    assert!(!ephemeral(drain(&mut sub))[0].gap);
}

#[tokio::test]
async fn the_sink_rejects_durable_and_telemetry_types() {
    let r = rig(64, 8).await;
    let mut sub = r.streaming_sub(r.sid).await;
    assert!(matches!(
        r.sink
            .offer(EphemeralEvent::new(heartbeat(&r.h, r.sid), 1)),
        Err(EphemeralRejected::NotEphemeral { event_type }) if event_type == "runtime.heartbeat"
    ));
    assert!(matches!(
        r.sink
            .offer(EphemeralEvent::new(turn_queued(&r.h, r.sid), 1)),
        Err(EphemeralRejected::NotEphemeral { .. })
    ));
    let mut foreign = EphemeralEvent::new(delta(&r.h, r.sid, ItemId::new(), 1), 1);
    foreign.session_id = SessionId::new();
    assert_eq!(
        r.sink.offer(foreign),
        Err(EphemeralRejected::SessionMismatch)
    );
    assert!(drain(&mut sub).is_empty());
    assert_eq!(r.hub.ephemeral_stats().published, 0);
    assert_eq!(r.h.store.head(&r.sid), Some(seq(1)));
}

#[tokio::test]
async fn durable_and_ephemeral_frames_interleave_without_reordering_durable_ones() {
    let r = rig(64, 64).await;
    let item = ItemId::new();
    let mut sub = r.streaming_sub(r.sid).await;
    let mut durable_seen = Vec::new();
    let mut stream_seen = Vec::new();
    for round in 1..=20u64 {
        r.offer(r.sid, item, round);
        let ev =
            r.h.ctx
                .ports
                .events
                .append(
                    &r.sid,
                    vec![turn_queued(&r.h, r.sid)],
                    AppendOptions::default(),
                )
                .await
                .unwrap();
        r.hub.publish(&ev);
        for f in drain(&mut sub) {
            match f {
                SubscriptionFrame::Event(e) => durable_seen.push(e.sequence.get()),
                SubscriptionFrame::Ephemeral(e) => stream_seen.push(e.stream_seq),
                other => panic!("unexpected frame {other:?}"),
            }
        }
    }
    assert_eq!(durable_seen, (2..=21).collect::<Vec<_>>());
    assert_eq!(stream_seen, (1..=20).collect::<Vec<_>>());
}
