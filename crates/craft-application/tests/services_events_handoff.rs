//! Adversarial replay-to-live handoff tests.
//!
//! A seeded scheduler interleaves producer appends and relay passes with the
//! subscriber's registration, high-watermark read and replay pages (through the
//! hub's test hook), then asserts that every sequence is delivered exactly once
//! and in order, for hundreds of schedules.
#![cfg(feature = "memory")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "services_events_common/mod.rs"]
mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use craft_application::services::hub::{
    InterleaveHook, InterleavePoint, SubscribeRequest, Subscription, SubscriptionHub,
};
use craft_application::services::relay::{OutboxRelay, RelayHandle};
use craft_application::services::testing::Harness;
use craft_domain::ids::SessionId;
use futures::future::BoxFuture;
use proptest::prelude::*;

use common::{Choices, append, drain, limits, seq, seqs};

struct Chaos {
    h: Arc<Harness>,
    sid: SessionId,
    relay: Arc<RelayHandle>,
    ch: Choices,
    budget: AtomicU32,
}

impl Chaos {
    fn take_budget(&self, n: u32) -> u32 {
        let cur = self.budget.load(Ordering::SeqCst);
        let n = n.min(cur);
        self.budget.fetch_sub(n, Ordering::SeqCst);
        n
    }

    async fn step(&self) {
        match self.ch.below(5) {
            0 | 1 => {
                let n = self.take_budget(1 + self.ch.below(3) as u32);
                if n > 0 {
                    append(&self.h, self.sid, n as usize).await;
                }
            }
            2 | 3 => {
                self.relay.run_once().await.unwrap();
            }
            _ => {}
        }
    }
}

impl InterleaveHook for Chaos {
    fn at(&self, _point: InterleavePoint) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            for _ in 0..self.ch.below(4) {
                self.step().await;
            }
        })
    }
}

struct Follower {
    sub: Subscription,
    got: Vec<u64>,
    resyncs: usize,
}

impl Follower {
    fn poll(&mut self) {
        for f in drain(&mut self.sub) {
            match f {
                craft_application::services::hub::SubscriptionFrame::Event(e) => {
                    self.got.push(e.sequence.get());
                }
                craft_application::services::hub::SubscriptionFrame::ResyncRequired { .. } => {
                    self.resyncs += 1;
                }
                _ => {}
            }
        }
    }
}

async fn run_schedule(ch: Choices) {
    let h = Arc::new(Harness::with_limits(limits(4096, 16)).await);
    let session = h.seed_session("handoff").await;
    let sid = session.id;
    let hub = SubscriptionHub::new(h.ctx.clone());
    let relay = Arc::new(OutboxRelay::manual(h.ctx.clone(), hub.clone()));

    // History before anyone subscribes; some of it already relayed.
    append(&h, sid, ch.below(6) as usize).await;
    if ch.below(2) == 0 {
        relay.run_once().await.unwrap();
    }
    let chaos = Arc::new(Chaos {
        h: h.clone(),
        sid,
        relay: relay.clone(),
        ch: ch.clone(),
        budget: AtomicU32::new(4 + ch.below(24) as u32),
    });
    hub.set_interleave_hook(Some(chaos.clone()));

    let head_now = h
        .ctx
        .ports
        .events
        .last_sequence(&sid)
        .await
        .unwrap()
        .unwrap();
    let a_after = if ch.below(2) == 0 {
        None
    } else {
        Some(seq(1 + ch.below(head_now.get())))
    };
    let mut req = SubscribeRequest::new(sid);
    req.after_sequence = a_after;
    let mut a = Follower {
        sub: hub.subscribe(&h.owner, req).await.unwrap(),
        got: Vec::new(),
        resyncs: 0,
    };
    let mut b: Option<Follower> = None;
    let b_at = ch.below(40);

    for i in 0..80u64 {
        if i == b_at {
            b = Some(Follower {
                sub: hub
                    .subscribe(&h.owner, SubscribeRequest::new(sid))
                    .await
                    .unwrap(),
                got: Vec::new(),
                resyncs: 0,
            });
        }
        match ch.below(6) {
            0 => chaos.step().await,
            1 => {
                relay.run_once().await.unwrap();
            }
            2 | 3 => a.poll(),
            _ => {
                if let Some(b) = b.as_mut() {
                    b.poll();
                }
            }
        }
    }
    if b.is_none() {
        b = Some(Follower {
            sub: hub
                .subscribe(&h.owner, SubscribeRequest::new(sid))
                .await
                .unwrap(),
            got: Vec::new(),
            resyncs: 0,
        });
    }
    let mut b = b.unwrap();
    hub.set_interleave_hook(None);

    // Quiesce: the outbox is empty and every follower has read everything.
    relay.drain().await.unwrap();
    for _ in 0..4 {
        a.poll();
        b.poll();
    }

    let head = h
        .ctx
        .ports
        .events
        .last_sequence(&sid)
        .await
        .unwrap()
        .unwrap()
        .get();
    let a_expected: Vec<u64> = (a_after.map_or(1, |s| s.get() + 1)..=head).collect();
    let b_expected: Vec<u64> = (1..=head).collect();
    assert_eq!(a.got, a_expected, "follower A (after {a_after:?})");
    assert_eq!(b.got, b_expected, "follower B");
    assert_eq!(a.resyncs + b.resyncs, 0);
}

#[tokio::test(flavor = "current_thread")]
async fn two_hundred_fifty_seeded_schedules_deliver_exactly_once_in_order() {
    for seed in 0..250u64 {
        run_schedule(Choices::seeded(seed)).await;
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn arbitrary_choice_lists_deliver_exactly_once_in_order(
        choices in proptest::collection::vec(any::<u8>(), 1..200)
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(run_schedule(Choices::list(choices)));
    }
}

/// Real threads: a producer, the relay task and a consumer race; the consumer
/// must still see every sequence exactly once, in order.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_producer_relay_and_consumer_see_every_sequence_once() {
    for round in 0..20u64 {
        let h = Arc::new(Harness::with_limits(limits(4096, 16)).await);
        let session = h.seed_session("threads").await;
        let sid = session.id;
        let hub = SubscriptionHub::new(h.ctx.clone());
        let relay = OutboxRelay::start(h.ctx.clone(), hub.clone());
        let total: u64 = 60;

        let producer = {
            let h = h.clone();
            tokio::spawn(async move {
                for i in 0..total {
                    append(&h, sid, 1).await;
                    if i % 7 == round % 7 {
                        tokio::task::yield_now().await;
                    }
                }
            })
        };
        let mut sub = hub
            .subscribe(&h.owner, SubscribeRequest::new(sid))
            .await
            .unwrap();
        let mut got = Vec::new();
        while got.len() < (total + 1) as usize {
            match sub.next().await.unwrap() {
                craft_application::services::hub::SubscriptionFrame::Event(e) => {
                    got.push(e.sequence.get());
                }
                other => panic!("unexpected frame {other:?}"),
            }
        }
        producer.await.unwrap();
        assert_eq!(got, (1..=total + 1).collect::<Vec<_>>());
        assert!(
            relay
                .shutdown(std::time::Duration::from_secs(2))
                .await
                .graceful
        );
        let _ = seqs(&[]);
    }
}
