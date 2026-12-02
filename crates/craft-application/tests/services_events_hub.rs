//! Subscription hub, event service and snapshot behaviour.
#![cfg(feature = "memory")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "services_events_common/mod.rs"]
mod common;

use std::sync::Arc;

use craft_application::ports::EventFilter;
use craft_application::services::ErrorKind;
use craft_application::services::event::EventService;
use craft_application::services::hub::{
    CloseReason, EphemeralEvent, ResyncReason, SubscribeRequest, SubscriptionFilter,
    SubscriptionFrame, SubscriptionHub, required_capability,
};
use craft_application::services::relay::OutboxRelay;
use craft_application::services::testing::Harness;
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{CapabilitySet, ClientCapability};
use craft_domain::events::payloads::SessionDeletedPayload;
use craft_domain::events::{Event, EventCategory, EventKind, EventPayload, EventType};
use craft_domain::ids::ItemId;
use craft_domain::ids::SessionId;

use common::{
    append, delta, drain, heartbeat, limits, permission_requested, seq, seqs, turn_queued,
};

struct Rig {
    h: Harness,
    sid: SessionId,
    hub: Arc<SubscriptionHub>,
}

async fn rig(buffer: usize, eph: usize) -> Rig {
    let h = Harness::with_limits(limits(buffer, eph)).await;
    let session = h.seed_session("hub").await;
    let hub = SubscriptionHub::new(h.ctx.clone());
    Rig {
        sid: session.id,
        h,
        hub,
    }
}

impl Rig {
    async fn publish(&self, evs: &[Event]) {
        self.hub.publish(evs);
    }
}

#[tokio::test]
async fn replays_history_then_goes_live() {
    let r = rig(64, 8).await;
    append(&r.h, r.sid, 2).await;
    let mut sub = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid))
        .await
        .unwrap();
    assert_eq!(
        seqs(&drain(&mut sub)),
        vec![1, 2, 3],
        "paged replay (page=3)"
    );
    let live = append(&r.h, r.sid, 2).await;
    r.publish(&live).await;
    assert_eq!(seqs(&drain(&mut sub)), vec![4, 5]);
    assert_eq!(sub.delivered_through(), Some(seq(5)));
}

#[tokio::test]
async fn replay_pages_are_read_lazily_and_live_events_buffer_meanwhile() {
    let r = rig(64, 8).await;
    append(&r.h, r.sid, 9).await; // head 10, pages of 3
    let mut sub = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid))
        .await
        .unwrap();
    let live = append(&r.h, r.sid, 2).await; // 11, 12 arrive during replay
    r.publish(&live).await;
    assert_eq!(sub.buffered_len().0, 2);
    assert_eq!(seqs(&drain(&mut sub)), (1..=12).collect::<Vec<_>>());
}

#[tokio::test]
async fn duplicate_publishes_are_dropped() {
    let r = rig(64, 8).await;
    let mut sub = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid).after(seq(1)))
        .await
        .unwrap();
    let evs = append(&r.h, r.sid, 3).await;
    r.publish(&evs).await;
    r.publish(&evs).await;
    r.publish(&evs[..1]).await;
    assert_eq!(seqs(&drain(&mut sub)), vec![2, 3, 4]);
}

#[tokio::test]
async fn two_subscribers_see_identical_ordered_streams() {
    let r = rig(64, 8).await;
    let mut a = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid))
        .await
        .unwrap();
    let mut b = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid))
        .await
        .unwrap();
    for _ in 0..4 {
        let evs = append(&r.h, r.sid, 2).await;
        r.publish(&evs).await;
    }
    let (fa, fb) = (drain(&mut a), drain(&mut b));
    assert_eq!(seqs(&fa), (1..=9).collect::<Vec<_>>());
    assert_eq!(fa, fb);
}

#[tokio::test]
async fn reconnect_resumes_after_last_processed_sequence() {
    let r = rig(64, 8).await;
    append(&r.h, r.sid, 5).await;
    let mut a = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid))
        .await
        .unwrap();
    let mut got = Vec::new();
    for _ in 0..3 {
        if let Some(SubscriptionFrame::Event(e)) = a.next().await {
            got.push(e.sequence.get());
        }
    }
    let resume = a.delivered_through().unwrap();
    drop(a);
    assert_eq!(r.hub.subscriber_count(&r.sid), 0);
    let mut b = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid).after(resume))
        .await
        .unwrap();
    got.extend(seqs(&drain(&mut b)));
    assert_eq!(got, vec![1, 2, 3, 4, 5, 6]);
}

#[tokio::test]
async fn cursor_ahead_of_head_is_invalid() {
    let r = rig(64, 8).await;
    let err = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid).after(seq(99)))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::CursorInvalid);
    assert_eq!(err.details()["head_sequence"], 1);
    assert_eq!(
        r.hub.subscriber_count(&r.sid),
        0,
        "failed subscribe unregisters"
    );
}

#[tokio::test]
async fn archived_history_is_expired_and_unavailable_cursors_resolve_to_expired() {
    let r = rig(64, 8).await;
    append(&r.h, r.sid, 5).await; // head 6
    r.h.ctx
        .ports
        .events
        .archive_range(&r.sid, seq(3))
        .await
        .unwrap();
    let err = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::CursorExpired);
    assert_eq!(err.details()["earliest_available_sequence"], 4);
    assert_eq!(err.details()["snapshot_required"], true);
    let err = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid).after(seq(1)))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::CursorExpired);
    // Exactly at the retained floor is fine.
    let mut ok = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid).after(seq(3)))
        .await
        .unwrap();
    assert_eq!(seqs(&drain(&mut ok)), vec![4, 5, 6]);
}

#[tokio::test]
async fn filters_by_type_category_and_turn() {
    let r = rig(64, 8).await;
    let evs = append(&r.h, r.sid, 3).await;
    // Subscribe live after the history; publish a mix.
    let by_type = SubscriptionFilter {
        types: vec![EventKind::Known(EventType::SessionCreated)],
        ..SubscriptionFilter::default()
    };
    let by_cat = SubscriptionFilter {
        categories: vec![EventCategory::Session],
        ..SubscriptionFilter::default()
    };
    let mut t = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid).filter(by_type))
        .await
        .unwrap();
    let mut c = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid).filter(by_cat))
        .await
        .unwrap();
    assert_eq!(seqs(&drain(&mut t)), vec![1], "replay is filtered by type");
    assert_eq!(
        seqs(&drain(&mut c)),
        vec![1],
        "replay is filtered by category"
    );
    let more = append(&r.h, r.sid, 2).await;
    r.publish(&more).await;
    assert!(seqs(&drain(&mut t)).is_empty());
    assert!(seqs(&drain(&mut c)).is_empty());

    // Turn filter.
    let turn = craft_domain::ids::TurnId::new();
    let ev = turn_queued(&r.h, r.sid).with_turn(turn);
    let stored =
        r.h.ctx
            .ports
            .events
            .append(&r.sid, vec![ev], Default::default())
            .await
            .unwrap();
    let mut f = r
        .hub
        .subscribe(
            &r.h.owner,
            SubscribeRequest::new(r.sid).filter(SubscriptionFilter {
                turn_id: Some(turn),
                ..SubscriptionFilter::default()
            }),
        )
        .await
        .unwrap();
    assert_eq!(seqs(&drain(&mut f)), vec![stored[0].sequence.get()]);
    let _ = evs;
}

#[tokio::test]
async fn durable_permission_events_reach_every_subscriber() {
    // Only ephemeral stream frames are capability-gated. `permission.requested`
    // is session history: a client that did not negotiate interactive
    // approvals (the TUI declares `permission.approve` + `streaming`) must
    // still see it, otherwise the session waits with no visible prompt.
    assert_eq!(
        required_capability(EventType::ItemDelta),
        Some(ClientCapability::Streaming)
    );
    assert_eq!(required_capability(EventType::PermissionRequested), None);
    assert_eq!(required_capability(EventType::PermissionApproved), None);
    assert_eq!(required_capability(EventType::TurnQueued), None);

    let r = rig(64, 8).await;
    let ev = permission_requested(&r.h, r.sid);
    let stored =
        r.h.ctx
            .ports
            .events
            .append(&r.sid, vec![ev], Default::default())
            .await
            .unwrap();
    let plain: CapabilitySet = [ClientCapability::Markdown].into_iter().collect();
    // What the TUI's capability set maps to (no `Approvals`).
    let tui: CapabilitySet = [
        ClientCapability::Streaming,
        ClientCapability::Diffs,
        ClientCapability::Terminal,
        ClientCapability::Notifications,
    ]
    .into_iter()
    .collect();
    let approvals: CapabilitySet = [ClientCapability::Approvals].into_iter().collect();
    let mut subs = Vec::new();
    for caps in [plain, tui, approvals] {
        subs.push(
            r.hub
                .subscribe(&r.h.owner, SubscribeRequest::new(r.sid).capabilities(caps))
                .await
                .unwrap(),
        );
    }
    for sub in &mut subs {
        assert_eq!(seqs(&drain(sub)), vec![1, 2], "replay delivers the request");
    }
    // Live path too.
    let ev2 = permission_requested(&r.h, r.sid);
    let live =
        r.h.ctx
            .ports
            .events
            .append(&r.sid, vec![ev2], Default::default())
            .await
            .unwrap();
    r.publish(&live).await;
    for sub in &mut subs {
        assert_eq!(seqs(&drain(sub)), vec![3], "live delivery of the request");
    }
    let es = EventService::new(r.h.ctx.clone(), r.hub.clone());
    let page = es
        .read_range(&r.h.owner, &r.sid, None, 50, &EventFilter::default())
        .await
        .unwrap();
    assert_eq!(page.events.len(), 3);
    assert_eq!(stored[0].sequence.get(), 2);
}

#[tokio::test]
async fn ephemeral_frames_are_live_only_and_capability_gated() {
    let r = rig(64, 8).await;
    let item = ItemId::new();
    let streaming: CapabilitySet = [ClientCapability::Streaming].into_iter().collect();
    let mut with = r
        .hub
        .subscribe(
            &r.h.owner,
            SubscribeRequest::new(r.sid)
                .capabilities(streaming.clone())
                .with_ephemeral(),
        )
        .await
        .unwrap();
    let mut without_cap = r
        .hub
        .subscribe(
            &r.h.owner,
            SubscribeRequest::new(r.sid)
                .capabilities(CapabilitySet::new())
                .with_ephemeral(),
        )
        .await
        .unwrap();
    let mut not_requested = r
        .hub
        .subscribe(
            &r.h.owner,
            SubscribeRequest::new(r.sid).capabilities(streaming),
        )
        .await
        .unwrap();
    drain(&mut with);
    drain(&mut without_cap);
    drain(&mut not_requested);
    for i in 1..=3 {
        r.hub
            .publish_ephemeral(
                EphemeralEvent::new(delta(&r.h, r.sid, item, i), i).with_anchor(Some(seq(1))),
            )
            .unwrap();
    }
    let frames = drain(&mut with);
    assert_eq!(frames.len(), 3);
    assert!(
        frames
            .iter()
            .all(|f| matches!(f, SubscriptionFrame::Ephemeral(_)))
    );
    assert!(drain(&mut without_cap).is_empty());
    assert!(drain(&mut not_requested).is_empty());

    // Never persisted, never replayed to a late joiner.
    assert_eq!(r.h.store.head(&r.sid), Some(seq(1)));
    let mut late = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid).with_ephemeral())
        .await
        .unwrap();
    assert!(
        drain(&mut late)
            .iter()
            .all(|f| matches!(f, SubscriptionFrame::Event(_)))
    );
}

#[tokio::test]
async fn ephemeral_queue_is_bounded_and_coalesces_same_stream() {
    let r = rig(64, 3).await;
    let a = ItemId::new();
    let b = ItemId::new();
    let mut sub = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid).with_ephemeral())
        .await
        .unwrap();
    drain(&mut sub);
    let send = |item, i| {
        r.hub
            .publish_ephemeral(EphemeralEvent::new(delta(&r.h, r.sid, item, i), i))
            .unwrap();
    };
    send(a, 1);
    send(b, 1);
    send(a, 2);
    send(a, 3); // full: drops the oldest delta of stream `a` (a#1)
    send(a, 4); // full again: drops a#2
    assert!(sub.buffered_len().1 <= 3);
    let idx: Vec<(bool, u64, bool)> = drain(&mut sub)
        .into_iter()
        .filter_map(|f| match f {
            SubscriptionFrame::Ephemeral(e) => match e.event.payload {
                EventPayload::ItemDelta(p) => Some((p.item_id == a, e.stream_seq, e.gap)),
                _ => None,
            },
            _ => None,
        })
        .collect();
    // `b` lost nothing; the first surviving update of `a` announces the hole,
    // the one after it does not repeat the announcement.
    assert_eq!(
        idx,
        vec![(false, 1, false), (true, 3, true), (true, 4, false)]
    );
    assert_eq!(r.hub.ephemeral_stats().dropped, 2);
}

#[tokio::test]
async fn telemetry_and_durable_types_cannot_be_published_ephemerally() {
    let r = rig(64, 8).await;
    let hb = heartbeat(&r.h, r.sid);
    let err = r
        .hub
        .publish_ephemeral(EphemeralEvent::new(hb.clone(), 1))
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
    let err = r
        .hub
        .publish_ephemeral(EphemeralEvent::new(turn_queued(&r.h, r.sid), 1))
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
    // Producers number updates from 1.
    let err = r
        .hub
        .publish_ephemeral(EphemeralEvent::new(delta(&r.h, r.sid, ItemId::new(), 1), 0))
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
    assert_eq!(r.hub.ephemeral_stats().published, 0);

    // Even a sequenced heartbeat (never possible from the store) is not delivered.
    let mut sub = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid).after(seq(1)))
        .await
        .unwrap();
    r.hub.publish(&[Event::from_new(hb, seq(2))]);
    assert!(drain(&mut sub).is_empty());
}

#[tokio::test]
async fn slow_consumer_gets_resync_required_and_producer_never_blocks() {
    let r = rig(4, 2).await;
    let mut sub = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid))
        .await
        .unwrap();
    assert_eq!(seqs(&drain(&mut sub)), vec![1]);
    // 10 events committed and published while the consumer reads nothing.
    for _ in 0..10 {
        let evs = append(&r.h, r.sid, 1).await;
        r.publish(&evs).await; // returns immediately every time
        assert!(sub.buffered_len().0 <= 4, "queue stays bounded");
    }
    let frames = drain(&mut sub);
    assert_eq!(
        frames,
        vec![
            SubscriptionFrame::ResyncRequired {
                from_sequence: Some(seq(1)),
                reason: ResyncReason::SlowConsumer
            },
            SubscriptionFrame::Closed {
                reason: CloseReason::Resync
            },
        ]
    );
    assert!(sub.next().await.is_none());
    drop(sub);
    assert_eq!(r.hub.subscriber_count(&r.sid), 0);

    // Resubscribing after `from_sequence` recovers everything from the store.
    let mut again = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid).after(seq(1)))
        .await
        .unwrap();
    assert_eq!(seqs(&drain(&mut again)), (2..=11).collect::<Vec<_>>());
}

#[tokio::test]
async fn slow_consumer_does_not_affect_fast_one() {
    let r = rig(4, 2).await;
    let mut slow = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid))
        .await
        .unwrap();
    let mut fast = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid))
        .await
        .unwrap();
    let mut got = seqs(&drain(&mut fast));
    for _ in 0..12 {
        let evs = append(&r.h, r.sid, 1).await;
        r.publish(&evs).await;
        got.extend(seqs(&drain(&mut fast)));
    }
    assert_eq!(got, (1..=13).collect::<Vec<_>>());
    assert!(matches!(
        drain(&mut slow).last(),
        Some(SubscriptionFrame::Closed {
            reason: CloseReason::Resync
        })
    ));
}

#[tokio::test]
async fn gap_in_the_live_stream_is_repaired_from_the_store() {
    let r = rig(64, 8).await;
    let mut sub = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid))
        .await
        .unwrap();
    drain(&mut sub);
    let evs = append(&r.h, r.sid, 4).await; // 2..=5
    // The relay "lost" 3 and 4 (e.g. restarted with stale state).
    r.publish(&[evs[0].clone(), evs[3].clone()]).await;
    assert_eq!(seqs(&drain(&mut sub)), vec![2, 3, 4, 5]);
}

#[tokio::test]
async fn gap_before_the_first_live_event_is_repaired_too() {
    let r = rig(64, 8).await;
    let mut sub = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid))
        .await
        .unwrap();
    drain(&mut sub);
    let evs = append(&r.h, r.sid, 3).await; // 2..=4
    r.publish(&evs[2..]).await; // 2 and 3 never published
    assert_eq!(seqs(&drain(&mut sub)), vec![2, 3, 4]);
}

#[tokio::test]
async fn unsubscribe_unregisters_and_limit_is_enforced() {
    let mut l = limits(64, 8);
    l.subscription.max_per_session = 2;
    let h = Harness::with_limits(l).await;
    let session = h.seed_session("limits").await;
    let hub = SubscriptionHub::new(h.ctx.clone());
    let a = hub
        .subscribe(&h.owner, SubscribeRequest::new(session.id))
        .await
        .unwrap();
    let mut b = hub
        .subscribe(&h.owner, SubscribeRequest::new(session.id))
        .await
        .unwrap();
    let err = hub
        .subscribe(&h.owner, SubscribeRequest::new(session.id))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::RateLimited);
    assert!(err.retryable());
    assert_eq!(hub.subscriber_count(&session.id), 2);
    drop(a);
    assert_eq!(hub.subscriber_count(&session.id), 1);
    b.close();
    assert_eq!(hub.subscriber_count(&session.id), 0);
    assert_eq!(
        b.next().await,
        Some(SubscriptionFrame::Closed {
            reason: CloseReason::Unsubscribed
        })
    );
    assert_eq!(b.next().await, None);
    assert_eq!(hub.total_subscribers(), 0);
    let _c = hub
        .subscribe(&h.owner, SubscribeRequest::new(session.id))
        .await
        .unwrap();
}

#[tokio::test]
async fn session_deleted_event_and_close_session_end_subscriptions() {
    let r = rig(64, 8).await;
    let mut sub = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid))
        .await
        .unwrap();
    drain(&mut sub);
    let ev =
        r.h.ctx
            .event(
                &r.h.ctx.system_command("t"),
                r.sid,
                EventPayload::SessionDeleted(SessionDeletedPayload {
                    deleted_by: r.h.owner.user_id,
                }),
            )
            .unwrap();
    let stored =
        r.h.ctx
            .ports
            .events
            .append(&r.sid, vec![ev], Default::default())
            .await
            .unwrap();
    r.publish(&stored).await;
    let frames = drain(&mut sub);
    assert_eq!(seqs(&frames), vec![2]);
    assert_eq!(
        frames.last(),
        Some(&SubscriptionFrame::Closed {
            reason: CloseReason::SessionDeleted
        })
    );

    let mut other = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid).after(seq(2)))
        .await
        .unwrap();
    r.hub.close_session(&r.sid, "maintenance");
    assert_eq!(
        drain(&mut other),
        vec![SubscriptionFrame::Closed {
            reason: CloseReason::SessionClosed("maintenance".to_owned())
        }]
    );
}

#[tokio::test]
async fn subscribe_requires_visibility_and_subscribe_right() {
    let r = rig(64, 8).await;
    let session = r.h.ctx.ports.sessions.get(&r.sid).await.unwrap().value;
    let stranger = r.h.stranger();
    let err = r
        .hub
        .subscribe(&stranger, SubscribeRequest::new(r.sid))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
    for level in AccessLevel::ALL {
        let who = r.h.member(&session, level);
        r.hub
            .subscribe(&who, SubscribeRequest::new(r.sid))
            .await
            .unwrap_or_else(|e| panic!("{level:?} may subscribe: {e}"));
    }
}

#[tokio::test]
async fn event_service_pages_history_and_reports_cursor_errors() {
    let r = rig(64, 8).await;
    append(&r.h, r.sid, 6).await; // head 7
    let es = EventService::new(r.h.ctx.clone(), r.hub.clone());
    let f = EventFilter::default();
    let p1 = es
        .read_range(&r.h.owner, &r.sid, None, 3, &f)
        .await
        .unwrap();
    assert_eq!(seqs_of(&p1.events), vec![1, 2, 3]);
    assert!(p1.has_more);
    let p2 = es
        .read_range(&r.h.owner, &r.sid, p1.next_after, 3, &f)
        .await
        .unwrap();
    assert_eq!(seqs_of(&p2.events), vec![4, 5, 6]);
    let p3 = es
        .read_range(&r.h.owner, &r.sid, p2.next_after, 3, &f)
        .await
        .unwrap();
    assert_eq!(seqs_of(&p3.events), vec![7]);
    assert!(!p3.has_more);
    assert_eq!(p3.next_after, Some(seq(7)));
    let up_to_date = es
        .read_range(&r.h.owner, &r.sid, Some(seq(7)), 3, &f)
        .await
        .unwrap();
    assert!(up_to_date.events.is_empty());
    let err = es
        .read_range(&r.h.owner, &r.sid, Some(seq(8)), 3, &f)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::CursorInvalid);
    assert_eq!(es.head(&r.h.owner, &r.sid).await.unwrap(), Some(seq(7)));
    let err = es
        .read_range(&r.h.stranger(), &r.sid, None, 3, &f)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
}

fn seqs_of(evs: &[Event]) -> Vec<u64> {
    evs.iter().map(|e| e.sequence.get()).collect()
}

#[tokio::test]
async fn snapshot_is_consistent_with_the_log_and_resumable() {
    let r = rig(64, 8).await;
    append(&r.h, r.sid, 2).await;
    let es = EventService::new(r.h.ctx.clone(), r.hub.clone());
    let view = es.snapshot(&r.h.owner, &r.sid).await.unwrap();
    view.snapshot.validate().unwrap();
    assert_eq!(view.snapshot.last_event_sequence, Some(seq(3)));
    assert_eq!(view.snapshot.session.last_event_sequence, Some(seq(3)));
    assert_eq!(view.resume_after, Some(seq(3)));
    assert_eq!(view.snapshot.session.id, r.sid);

    // Snapshot + subscribe(after) == full history, no overlap.
    let mut sub = es
        .subscribe(
            &r.h.owner,
            SubscribeRequest::new(r.sid).after(view.resume_after.unwrap()),
        )
        .await
        .unwrap();
    let evs = append(&r.h, r.sid, 1).await;
    r.publish(&evs).await;
    assert_eq!(seqs(&drain(&mut sub)), vec![4]);

    let err = es.snapshot(&r.h.stranger(), &r.sid).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
}

#[tokio::test(start_paused = true)]
async fn relay_task_feeds_subscribers_end_to_end() {
    let r = rig(64, 8).await;
    let relay = OutboxRelay::start(r.h.ctx.clone(), r.hub.clone());
    let mut sub = r
        .hub
        .subscribe(&r.h.owner, SubscribeRequest::new(r.sid))
        .await
        .unwrap();
    append(&r.h, r.sid, 3).await;
    relay.wake();
    let mut got = Vec::new();
    while got.len() < 4 {
        if let Some(SubscriptionFrame::Event(e)) = sub.next().await {
            got.push(e.sequence.get());
        }
    }
    assert_eq!(got, vec![1, 2, 3, 4]);
    assert!(
        relay
            .shutdown(std::time::Duration::from_secs(1))
            .await
            .graceful
    );
}
