//! Outbox relay: at-least-once delivery, restart redelivery, graceful
//! shutdown with a deadline, no leaked tasks.
#![cfg(feature = "memory")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "services_events_common/mod.rs"]
mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use craft_application::services::ErrorKind;
use craft_application::services::hub::{SubscribeRequest, SubscriptionHub};
use craft_application::services::relay::{OutboxRelay, RelaySink, RelaySinkError};
use craft_application::services::testing::Harness;
use craft_domain::events::Event;

use common::{append, drain, limits, seqs};

/// Fails the first `fail_times` deliveries, records everything it accepts.
struct FlakySink {
    inner: Arc<SubscriptionHub>,
    fail_times: AtomicUsize,
    attempts: AtomicUsize,
}

#[async_trait]
impl RelaySink for FlakySink {
    async fn deliver(&self, events: &[Event]) -> Result<(), RelaySinkError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        if self
            .fail_times
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(RelaySinkError("sink down".into()));
        }
        self.inner.publish(events);
        Ok(())
    }
}

/// Never completes (a wedged subscriber bridge).
struct StuckSink {
    entered: tokio::sync::Notify,
    started: AtomicBool,
}

#[async_trait]
impl RelaySink for StuckSink {
    async fn deliver(&self, _events: &[Event]) -> Result<(), RelaySinkError> {
        self.started.store(true, Ordering::SeqCst);
        self.entered.notify_one();
        std::future::pending::<()>().await;
        Ok(())
    }
}

#[tokio::test]
async fn failed_delivery_is_retried_and_subscriber_sees_each_event_once() {
    let h = Harness::with_limits(limits(64, 8)).await;
    let session = h.seed_session("relay").await;
    let hub = SubscriptionHub::new(h.ctx.clone());
    let mut sub = hub
        .subscribe(&h.owner, SubscribeRequest::new(session.id))
        .await
        .unwrap();
    drain(&mut sub);
    let sink = Arc::new(FlakySink {
        inner: hub.clone(),
        fail_times: AtomicUsize::new(1),
        attempts: AtomicUsize::new(0),
    });
    let relay = OutboxRelay::manual(h.ctx.clone(), sink.clone());
    // Row 1 (session.created) was enqueued by seed_session; add two more.
    append(&h, session.id, 2).await;
    let before = h.ctx.ports.outbox.pending_count().await.unwrap();
    assert_eq!(before, 3);

    let err = relay.run_once().await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unavailable);
    assert!(err.retryable());
    assert_eq!(
        h.ctx.ports.outbox.pending_count().await.unwrap(),
        3,
        "nothing marked delivered after a failed delivery"
    );
    let rows = h.ctx.ports.outbox.fetch_undelivered(10).await.unwrap();
    assert!(rows.iter().all(|r| r.attempts == 1), "attempt recorded");

    assert_eq!(relay.run_once().await.unwrap(), 3);
    assert_eq!(relay.run_once().await.unwrap(), 0);
    assert_eq!(sink.attempts.load(Ordering::SeqCst), 2);
    assert_eq!(
        seqs(&drain(&mut sub)),
        vec![2, 3],
        "event 1 was replayed at subscribe"
    );
    assert_eq!(h.ctx.ports.outbox.pending_count().await.unwrap(), 0);
}

#[tokio::test]
async fn at_least_once_redelivery_is_deduplicated_by_the_hub() {
    let h = Harness::with_limits(limits(64, 8)).await;
    let session = h.seed_session("dup").await;
    let hub = SubscriptionHub::new(h.ctx.clone());
    let mut sub = hub
        .subscribe(&h.owner, SubscribeRequest::new(session.id))
        .await
        .unwrap();
    drain(&mut sub);
    let evs = append(&h, session.id, 2).await;
    // Delivered, but the relay "crashed" before mark_delivered: deliver again.
    hub.publish(&evs);
    let relay = OutboxRelay::manual(h.ctx.clone(), hub.clone());
    relay.drain().await.unwrap();
    assert_eq!(seqs(&drain(&mut sub)), vec![2, 3]);
}

#[tokio::test(start_paused = true)]
async fn restart_redelivers_undelivered_rows() {
    let h = Harness::with_limits(limits(64, 8)).await;
    let session = h.seed_session("restart").await;
    let hub1 = SubscriptionHub::new(h.ctx.clone());
    let relay1 = OutboxRelay::start(h.ctx.clone(), hub1.clone());
    relay1.drain().await.unwrap();
    // The first relay dies before it sees the next events.
    assert!(relay1.shutdown(Duration::from_secs(1)).await.graceful);
    append(&h, session.id, 3).await;
    assert_eq!(h.ctx.ports.outbox.pending_count().await.unwrap(), 3);

    // "Restart": a new hub (empty subscriber set) and a new relay.
    let hub2 = SubscriptionHub::new(h.ctx.clone());
    let mut sub = hub2
        .subscribe(
            &h.owner,
            SubscribeRequest::new(session.id).after(common::seq(1)),
        )
        .await
        .unwrap();
    let relay2 = OutboxRelay::start(h.ctx.clone(), hub2.clone());
    relay2.wake();
    let mut got = Vec::new();
    while got.len() < 3 {
        if let Some(craft_application::services::hub::SubscriptionFrame::Event(e)) =
            sub.next().await
        {
            got.push(e.sequence.get());
        }
    }
    assert_eq!(got, vec![2, 3, 4]);
    // Wait for the relay to mark the rows (it polls); no sleeping for sync:
    // drain() serializes with the task through the pass lock.
    relay2.drain().await.unwrap();
    assert_eq!(h.ctx.ports.outbox.pending_count().await.unwrap(), 0);
    assert!(relay2.shutdown(Duration::from_secs(1)).await.graceful);
}

#[tokio::test(start_paused = true)]
async fn polling_relay_delivers_without_a_wake_and_retries_after_failure() {
    let h = Harness::with_limits(limits(64, 8)).await;
    let session = h.seed_session("poll").await;
    let hub = SubscriptionHub::new(h.ctx.clone());
    let sink = Arc::new(FlakySink {
        inner: hub.clone(),
        fail_times: AtomicUsize::new(2),
        attempts: AtomicUsize::new(0),
    });
    let relay = OutboxRelay::start_with_sink(h.ctx.clone(), sink.clone());
    let mut sub = hub
        .subscribe(
            &h.owner,
            SubscribeRequest::new(session.id).after(common::seq(1)),
        )
        .await
        .unwrap();
    append(&h, session.id, 1).await;
    // Paused time auto-advances while we wait: backoff + poll are exercised.
    let mut got = Vec::new();
    while got.is_empty() {
        if let Some(craft_application::services::hub::SubscriptionFrame::Event(e)) =
            sub.next().await
        {
            got.push(e.sequence.get());
        }
    }
    assert_eq!(got, vec![2]);
    assert!(
        sink.attempts.load(Ordering::SeqCst) >= 3,
        "two failures then success"
    );
    assert!(relay.shutdown(Duration::from_secs(1)).await.graceful);
}

#[tokio::test(start_paused = true)]
async fn graceful_shutdown_finishes_and_leaves_no_task() {
    let h = Harness::with_limits(limits(64, 8)).await;
    let _ = h.seed_session("shutdown").await;
    let hub = SubscriptionHub::new(h.ctx.clone());
    let relay = OutboxRelay::start(h.ctx.clone(), hub);
    assert!(relay.is_running());
    let report = relay.shutdown_default().await;
    assert!(report.graceful);
    assert_eq!(report.aborted, 0);
    assert!(!relay.is_running());
    // Idempotent.
    assert!(relay.shutdown(Duration::from_millis(1)).await.graceful);
}

#[tokio::test(start_paused = true)]
async fn shutdown_aborts_a_stuck_delivery_after_the_deadline() {
    let h = Harness::with_limits(limits(64, 8)).await;
    let _ = h.seed_session("stuck").await;
    let sink = Arc::new(StuckSink {
        entered: tokio::sync::Notify::new(),
        started: AtomicBool::new(false),
    });
    let relay = OutboxRelay::start_with_sink(h.ctx.clone(), sink.clone());
    relay.wake();
    if !sink.started.load(Ordering::SeqCst) {
        sink.entered.notified().await;
    }
    let started = tokio::time::Instant::now();
    let report = relay.shutdown(Duration::from_secs(2)).await;
    assert!(!report.graceful);
    assert_eq!(report.aborted, 1);
    assert!(started.elapsed() >= Duration::from_secs(2));
    assert!(!relay.is_running(), "no leaked task after abort");
    assert_eq!(
        h.ctx.ports.outbox.pending_count().await.unwrap(),
        1,
        "the undelivered row is still there for the next relay"
    );
}

#[tokio::test(start_paused = true)]
async fn dropping_the_handle_aborts_the_task() {
    let h = Harness::with_limits(limits(64, 8)).await;
    let _ = h.seed_session("drop").await;
    let hub = SubscriptionHub::new(h.ctx.clone());
    let relay = OutboxRelay::start(h.ctx.clone(), hub.clone());
    drop(relay);
    append(&h, h.seed_session("other").await.id, 1).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    // The aborted relay did not deliver: rows are still pending.
    assert!(h.ctx.ports.outbox.pending_count().await.unwrap() >= 1);
}
