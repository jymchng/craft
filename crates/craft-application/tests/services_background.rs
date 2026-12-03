//! NoticeDispatcher: background notices become exactly one wake-up turn per
//! batch, also across crashes between claim, turn creation and delivery.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_application::memory::MemoryBackgroundStore;
use craft_application::ports::{
    BackgroundNotice, BackgroundStore, BackgroundTask, BackgroundTaskStatus, ItemRepo, NoticeKind,
    NoticeState, PageRequest, PortError, PortResult, TurnRepo,
};
use craft_application::services::testing::Harness;
use craft_application::services::{
    BACKGROUND_NOTICES_OPEN, DispatchOutcome, NoticeConfig, NoticeDispatcher, StartTurn,
    TurnService,
};
use craft_domain::entities::ItemPayload;
use craft_domain::ids::{ProcessId, SessionId, ToolExecutionId, TurnId};
use craft_domain::state::TurnStatus;

/// A store whose `mark_delivered` fails `fail` times (a crash between turn
/// creation and delivery).
#[derive(Debug)]
struct Flaky {
    inner: MemoryBackgroundStore,
    fail: AtomicU32,
}

#[async_trait]
impl BackgroundStore for Flaky {
    async fn create_task(&self, t: BackgroundTask) -> PortResult<()> {
        self.inner.create_task(t).await
    }
    async fn get_task(&self, p: &ProcessId) -> PortResult<BackgroundTask> {
        self.inner.get_task(p).await
    }
    async fn find_by_tool_execution(
        &self,
        t: &ToolExecutionId,
    ) -> PortResult<Option<BackgroundTask>> {
        self.inner.find_by_tool_execution(t).await
    }
    async fn update_task(&self, t: BackgroundTask, e: BackgroundTaskStatus) -> PortResult<()> {
        self.inner.update_task(t, e).await
    }
    async fn settle_task(
        &self,
        t: BackgroundTask,
        e: BackgroundTaskStatus,
        n: Option<BackgroundNotice>,
    ) -> PortResult<bool> {
        self.inner.settle_task(t, e, n).await
    }
    async fn list_tasks(&self, s: &SessionId) -> PortResult<Vec<BackgroundTask>> {
        self.inner.list_tasks(s).await
    }
    async fn list_running(&self) -> PortResult<Vec<BackgroundTask>> {
        self.inner.list_running().await
    }
    async fn count_running(&self, s: Option<&SessionId>) -> PortResult<u64> {
        self.inner.count_running(s).await
    }
    async fn add_notice(&self, n: BackgroundNotice) -> PortResult<bool> {
        self.inner.add_notice(n).await
    }
    async fn sessions_with_pending_notices(&self, l: u32) -> PortResult<Vec<SessionId>> {
        self.inner.sessions_with_pending_notices(l).await
    }
    async fn pending_notices(&self, s: &SessionId) -> PortResult<Vec<BackgroundNotice>> {
        self.inner.pending_notices(s).await
    }
    async fn claim_notices(&self, s: &SessionId, ids: &[String], b: &str) -> PortResult<u64> {
        self.inner.claim_notices(s, ids, b).await
    }
    async fn mark_delivered(&self, b: &str, t: &TurnId, at: DateTime<Utc>) -> PortResult<u64> {
        if self
            .fail
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(PortError::Unavailable("simulated crash".to_owned()));
        }
        self.inner.mark_delivered(b, t, at).await
    }
    async fn drop_notices(&self, s: &SessionId, at: DateTime<Utc>) -> PortResult<u64> {
        self.inner.drop_notices(s, at).await
    }
    async fn count_wakes_since(&self, s: &SessionId, since: DateTime<Utc>) -> PortResult<u64> {
        self.inner.count_wakes_since(s, since).await
    }
}

fn notice(h: &Harness, id: &str, session: SessionId, text: &str) -> BackgroundNotice {
    BackgroundNotice::pending(
        id,
        session,
        ProcessId::new(),
        NoticeKind::Exit,
        text,
        h.ctx.now(),
    )
}

async fn turns(h: &Harness, session: &SessionId) -> Vec<craft_domain::entities::Turn> {
    TurnRepo::list_by_session(&h.store, session, &PageRequest::first(100))
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|t| t.value)
        .collect()
}

async fn input_text(h: &Harness, turn: &craft_domain::entities::Turn) -> String {
    let item = ItemRepo::get(&h.store, &turn.input_item_id.unwrap())
        .await
        .unwrap();
    match item.value.payload {
        ItemPayload::UserMessage(m) => m.text,
        other => panic!("unexpected input {other:?}"),
    }
}

#[tokio::test]
async fn pending_notices_wake_an_idle_session_once() {
    let h = Harness::new().await;
    let s = h.seed_session("bg").await;
    let store = Arc::new(MemoryBackgroundStore::new());
    let d = NoticeDispatcher::new(h.ctx.clone(), store.clone(), NoticeConfig::default());
    assert_eq!(d.dispatch(&s.id).await.unwrap(), DispatchOutcome::Nothing);

    store
        .add_notice(notice(
            &h,
            "exit:a",
            s.id,
            "Background command \"a\" completed (exit code 0).",
        ))
        .await
        .unwrap();
    store
        .add_notice(notice(
            &h,
            "exit:b",
            s.id,
            "Background command \"b\" completed (exit code 1).",
        ))
        .await
        .unwrap();
    let DispatchOutcome::Woke {
        turn_id,
        notices,
        created,
    } = d.dispatch(&s.id).await.unwrap()
    else {
        panic!("expected a wake turn");
    };
    assert!(created);
    assert_eq!(notices, 2);
    let all = turns(&h, &s.id).await;
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].id, turn_id);
    assert_eq!(all[0].status, TurnStatus::Queued);
    let text = input_text(&h, &all[0]).await;
    assert!(text.starts_with(BACKGROUND_NOTICES_OPEN), "{text}");
    assert!(text.find("\"a\"").unwrap() < text.find("\"b\"").unwrap());
    assert_eq!(h.scheduler.enqueued(), vec![(s.id, turn_id)]);

    // Nothing left: replaying the dispatch writes nothing.
    assert_eq!(d.dispatch(&s.id).await.unwrap(), DispatchOutcome::Nothing);
    assert_eq!(turns(&h, &s.id).await.len(), 1);
    assert!(store.pending_notices(&s.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_busy_session_waits_and_gets_one_turn_for_everything_that_arrived() {
    let h = Harness::new().await;
    let s = h.seed_session("bg").await;
    let store = Arc::new(MemoryBackgroundStore::new());
    let d = NoticeDispatcher::new(h.ctx.clone(), store.clone(), NoticeConfig::default());
    // A user turn is queued: the session is busy.
    let user = TurnService::new(h.ctx.clone())
        .start(
            &h.owner,
            StartTurn {
                session_id: s.id,
                text: "hi".to_owned(),
                idempotency_key: None,
                queue_if_busy: false,
                skills: Vec::new(),
                file_references: Vec::new(),
            },
        )
        .await
        .unwrap();
    for i in 0..3 {
        store
            .add_notice(notice(
                &h,
                &format!("mon:p:{i}"),
                s.id,
                &format!("tick {i}"),
            ))
            .await
            .unwrap();
    }
    assert_eq!(d.dispatch(&s.id).await.unwrap(), DispatchOutcome::Busy);
    // The user turn ends.
    let mut t = TurnRepo::get(&h.store, &user.turn.value.id).await.unwrap();
    t.value.status = TurnStatus::Completed;
    TurnRepo::update(&h.store, t.value, t.revision)
        .await
        .unwrap();
    let outcome = d.dispatch(&s.id).await.unwrap();
    let DispatchOutcome::Woke { notices, .. } = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(notices, 3, "the three ticks share one wake turn");
    assert_eq!(turns(&h, &s.id).await.len(), 2);
}

#[tokio::test]
async fn a_crash_after_claiming_or_after_creating_the_turn_never_duplicates_it() {
    let h = Harness::new().await;
    let s = h.seed_session("bg").await;
    let store = Arc::new(Flaky {
        inner: MemoryBackgroundStore::new(),
        fail: AtomicU32::new(1),
    });
    let d = NoticeDispatcher::new(h.ctx.clone(), store.clone(), NoticeConfig::default());
    store
        .add_notice(notice(&h, "exit:x", s.id, "done x"))
        .await
        .unwrap();
    // Crash between turn creation and delivery.
    assert!(d.dispatch(&s.id).await.is_err());
    let open = store.pending_notices(&s.id).await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].state, NoticeState::Claimed);
    assert_eq!(turns(&h, &s.id).await.len(), 1, "the turn was committed");
    // A notice arriving meanwhile is not folded into the claimed batch.
    store
        .add_notice(notice(&h, "exit:y", s.id, "done y"))
        .await
        .unwrap();
    // Replay (restart): the claimed batch finds its turn; no duplicate.
    let DispatchOutcome::Woke {
        created, notices, ..
    } = d.dispatch(&s.id).await.unwrap()
    else {
        panic!("expected the claimed batch to be delivered");
    };
    assert!(!created, "the existing turn is reused");
    assert_eq!(notices, 1);
    let all = turns(&h, &s.id).await;
    assert_eq!(all.len(), 1);
    assert!(input_text(&h, &all[0]).await.contains("done x"));
    // `exit:y` waits for the session to be idle again.
    assert_eq!(d.dispatch(&s.id).await.unwrap(), DispatchOutcome::Busy);
    assert_eq!(store.pending_notices(&s.id).await.unwrap().len(), 1);
    // Handed to the scheduler (again after the failure; the scheduler
    // ignores duplicates of a queued turn), and only ever that one turn.
    let enqueued = h.scheduler.enqueued();
    assert!(!enqueued.is_empty(), "the wake turn was scheduled");
    assert!(
        enqueued.iter().all(|(_, t)| *t == all[0].id),
        "{enqueued:?}"
    );
}

#[tokio::test]
async fn wake_rate_and_cancelled_sessions() {
    let h = Harness::new().await;
    let s = h.seed_session("bg").await;
    let store = Arc::new(MemoryBackgroundStore::new());
    let d = NoticeDispatcher::new(
        h.ctx.clone(),
        store.clone(),
        NoticeConfig {
            max_wakes_per_minute: 1,
            ..NoticeConfig::default()
        },
    );
    store
        .add_notice(notice(&h, "n1", s.id, "one"))
        .await
        .unwrap();
    let DispatchOutcome::Woke { turn_id, .. } = d.dispatch(&s.id).await.unwrap() else {
        panic!("first wake");
    };
    // Finish that turn so the session is idle again.
    let mut t = TurnRepo::get(&h.store, &turn_id).await.unwrap();
    t.value.status = TurnStatus::Completed;
    TurnRepo::update(&h.store, t.value, t.revision)
        .await
        .unwrap();
    store
        .add_notice(notice(&h, "n2", s.id, "two"))
        .await
        .unwrap();
    assert_eq!(
        d.dispatch(&s.id).await.unwrap(),
        DispatchOutcome::RateLimited
    );
    h.clock.advance(chrono::Duration::seconds(61));
    assert!(matches!(
        d.dispatch(&s.id).await.unwrap(),
        DispatchOutcome::Woke { .. }
    ));

    // A cancelled session drops what is pending.
    let other = h.seed_session("gone").await;
    store
        .add_notice(notice(&h, "n3", other.id, "three"))
        .await
        .unwrap();
    craft_application::services::SessionService::new(h.ctx.clone())
        .cancel(&h.owner, &other.id, None)
        .await
        .unwrap();
    assert_eq!(
        d.dispatch(&other.id).await.unwrap(),
        DispatchOutcome::Dropped(1)
    );
    assert!(turns(&h, &other.id).await.is_empty());
}
