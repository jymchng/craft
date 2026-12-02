//! Contract of [`HubStateStore`]: feed ordering, bounds and retention, the
//! idempotent projection, monotonic seen markers and preference
//! compare-and-set.

use std::future::Future;
use std::sync::Arc;

use craft_domain::clock::{Clock, ManualClock, test_epoch};
use craft_domain::ids::{ProjectId, SessionId, UserId};
use craft_domain::sequence::Sequence;
use craft_domain::state::SessionStatus;

use crate::ports::{
    ActivityKind, FeedData, FeedKind, FeedScope, HubStateStore, NewFeedEntry, PortErrorKind,
    SessionActivity, SessionHubState, SessionUsage,
};

fn seq(n: u64) -> Sequence {
    Sequence::new(n).unwrap()
}

fn entry(
    session: SessionId,
    event: Option<u64>,
    kind: FeedKind,
    clock: &ManualClock,
) -> NewFeedEntry {
    NewFeedEntry {
        session_id: Some(session),
        event_sequence: event.map(seq),
        kind,
        scope: FeedScope {
            owner_id: Some(UserId::new()),
            project_id: Some(ProjectId::new()),
            workspace_path: Some("/work/repo".to_owned()),
            principal_id: None,
        },
        data: FeedData {
            status: Some(SessionStatus::Running),
            ..FeedData::default()
        },
        occurred_at: clock.now(),
    }
}

/// Run the suite; `factory` builds an empty store using `clock`.
pub async fn run<F, Fut>(factory: &F)
where
    F: Fn(Arc<ManualClock>) -> Fut,
    Fut: Future<Output = Arc<dyn HubStateStore>>,
{
    feed_order_bounds_and_retention(factory).await;
    projection_is_idempotent(factory).await;
    seen_markers_are_monotonic(factory).await;
    preferences_compare_and_set(factory).await;
}

async fn feed_order_bounds_and_retention<F, Fut>(factory: &F)
where
    F: Fn(Arc<ManualClock>) -> Fut,
    Fut: Future<Output = Arc<dyn HubStateStore>>,
{
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let store = factory(clock.clone()).await;
    let b = store.feed_bounds().await.unwrap();
    assert_eq!((b.earliest, b.head), (None, None));
    let s = SessionId::new();
    let a = store
        .append_feed(vec![
            entry(s, None, FeedKind::Attention, &clock),
            entry(s, None, FeedKind::Attention, &clock),
        ])
        .await
        .unwrap();
    let c = store
        .append_feed(vec![entry(s, None, FeedKind::Preferences, &clock)])
        .await
        .unwrap();
    let seqs: Vec<u64> = a.iter().chain(&c).map(|e| e.feed_sequence).collect();
    assert!(
        seqs.windows(2).all(|w| w[0] < w[1]),
        "strictly increasing: {seqs:?}"
    );
    let all = store.read_feed(None, None, 100).await.unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].entry, a[0].entry);
    assert_eq!(all[2].entry.kind, FeedKind::Preferences);
    assert_eq!(
        all[0].entry.scope.workspace_path.as_deref(),
        Some("/work/repo")
    );
    // Ranges are (after, through].
    let mid = store
        .read_feed(Some(seqs[0]), Some(seqs[1]), 100)
        .await
        .unwrap();
    assert_eq!(mid.len(), 1);
    assert_eq!(mid[0].feed_sequence, seqs[1]);
    assert_eq!(store.read_feed(None, None, 2).await.unwrap().len(), 2);
    // Retention keeps the head.
    assert_eq!(store.prune_feed(seqs[2]).await.unwrap(), 3);
    let b = store.feed_bounds().await.unwrap();
    assert_eq!(b.earliest, None);
    assert_eq!(b.head, Some(seqs[2]));
    let next = store
        .append_feed(vec![entry(s, None, FeedKind::Attention, &clock)])
        .await
        .unwrap();
    assert!(
        next[0].feed_sequence > seqs[2],
        "never reused after pruning"
    );
    let b = store.feed_bounds().await.unwrap();
    assert_eq!(b.earliest, Some(next[0].feed_sequence));
}

async fn projection_is_idempotent<F, Fut>(factory: &F)
where
    F: Fn(Arc<ManualClock>) -> Fut,
    Fut: Future<Output = Arc<dyn HubStateStore>>,
{
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let store = factory(clock.clone()).await;
    let s = SessionId::new();
    assert_eq!(store.session_state(&s).await.unwrap(), None);
    let state = SessionHubState {
        projected_sequence: Some(seq(3)),
        status_sequence: Some(seq(2)),
        activity: Some(SessionActivity {
            kind: ActivityKind::Tool,
            text: "running fs.read: src/lib.rs".to_owned(),
            at: clock.now(),
        }),
        usage: SessionUsage {
            input_tokens: 10,
            output_tokens: 5,
            cached_input_tokens: 1,
            reasoning_tokens: 2,
            cost_micros: 300,
            turns: 1,
        },
    };
    let committed = store
        .project(
            &s,
            seq(3),
            state.clone(),
            vec![
                entry(s, Some(2), FeedKind::SessionStatus, &clock),
                entry(s, Some(3), FeedKind::Activity, &clock),
            ],
        )
        .await
        .unwrap();
    assert_eq!(committed.len(), 2);
    assert_eq!(store.session_state(&s).await.unwrap(), Some(state.clone()));
    // Redelivery of the same range: nothing changes.
    let again = store
        .project(
            &s,
            seq(3),
            SessionHubState {
                usage: SessionUsage {
                    turns: 99,
                    ..SessionUsage::default()
                },
                ..state.clone()
            },
            vec![entry(s, Some(3), FeedKind::Activity, &clock)],
        )
        .await
        .unwrap();
    assert!(again.is_empty());
    assert_eq!(store.session_state(&s).await.unwrap(), Some(state.clone()));
    assert_eq!(store.read_feed(None, None, 10).await.unwrap().len(), 2);
    // A mismatched guard is refused.
    let err = store
        .project(&s, seq(5), state.clone(), Vec::new())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Constraint);
    // Batch lookup.
    let other = SessionId::new();
    let states = store.session_states(&[s, other]).await.unwrap();
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].0, s);
}

async fn seen_markers_are_monotonic<F, Fut>(factory: &F)
where
    F: Fn(Arc<ManualClock>) -> Fut,
    Fut: Future<Output = Arc<dyn HubStateStore>>,
{
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let store = factory(clock.clone()).await;
    let (u, v, s) = (UserId::new(), UserId::new(), SessionId::new());
    let m = store.mark_seen(&u, &s, seq(5), clock.now()).await.unwrap();
    assert_eq!(m.sequence, seq(5));
    let m = store.mark_seen(&u, &s, seq(3), clock.now()).await.unwrap();
    assert_eq!(m.sequence, seq(5), "never moves back");
    let m = store.mark_seen(&u, &s, seq(8), clock.now()).await.unwrap();
    assert_eq!(m.sequence, seq(8));
    let markers = store
        .seen_markers(&u, &[s, SessionId::new()])
        .await
        .unwrap();
    assert_eq!(markers.len(), 1);
    assert_eq!(markers[0].sequence, seq(8));
    assert!(store.seen_markers(&v, &[s]).await.unwrap().is_empty());
}

async fn preferences_compare_and_set<F, Fut>(factory: &F)
where
    F: Fn(Arc<ManualClock>) -> Fut,
    Fut: Future<Output = Arc<dyn HubStateStore>>,
{
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let store = factory(clock.clone()).await;
    let u = UserId::new();
    assert_eq!(store.preferences(&u).await.unwrap(), None);
    let p = store
        .put_preferences(&u, "{}".to_owned(), Some(0), clock.now())
        .await
        .unwrap();
    assert_eq!(p.revision, 1);
    let err = store
        .put_preferences(&u, "{\"a\":1}".to_owned(), Some(0), clock.now())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);
    let p = store
        .put_preferences(&u, "{\"a\":1}".to_owned(), None, clock.now())
        .await
        .unwrap();
    assert_eq!(p.revision, 2);
    let got = store.preferences(&u).await.unwrap().unwrap();
    assert_eq!(got.doc, "{\"a\":1}");
    assert_eq!(got.revision, 2);
}
