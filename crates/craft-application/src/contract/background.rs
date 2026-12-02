//! Contract suite of [`BackgroundStore`].
//!
//! ```ignore
//! craft_application::contract::background::run(|| async {
//!     Arc::new(MyStore::new()) as Arc<dyn BackgroundStore>
//! })
//! .await;
//! ```
//!
//! The factory must return a fresh, empty store each call.

use std::future::Future;
use std::sync::Arc;

use chrono::{Duration, TimeZone, Utc};
use craft_domain::ids::{ProcessId, SessionId, ToolExecutionId, TurnId};

use crate::ports::{
    BackgroundNotice, BackgroundStore, BackgroundTask, BackgroundTaskKind, BackgroundTaskStatus,
    NoticeKind, NoticeState, PortError,
};

fn at(secs: i64) -> chrono::DateTime<Utc> {
    Utc.timestamp_opt(1_700_000_000 + secs, 0).unwrap()
}

/// A running shell task of `session`.
#[must_use]
pub fn task(session: SessionId) -> BackgroundTask {
    BackgroundTask {
        process_id: ProcessId::new(),
        session_id: session,
        kind: BackgroundTaskKind::Shell,
        description: "build".to_owned(),
        command: "make".to_owned(),
        tool_execution_id: Some(ToolExecutionId::new()),
        promoted: false,
        status: BackgroundTaskStatus::Running,
        exit_code: None,
        wake: true,
        timeout_ms: None,
        deadline_at: None,
        filter: None,
        events_delivered: 0,
        created_at: at(0),
        ended_at: None,
        end_message: None,
    }
}

/// Run every test of the suite.
pub async fn run<F, Fut>(make: F)
where
    F: Fn() -> Fut,
    Fut: Future<Output = Arc<dyn BackgroundStore>>,
{
    tasks_round_trip_and_compare_and_set(make().await).await;
    terminal_tasks_are_frozen(make().await).await;
    settling_is_atomic_and_idempotent(make().await).await;
    running_counts_and_listing(make().await).await;
    notices_are_idempotent_and_ordered(make().await).await;
    claim_deliver_and_drop(make().await).await;
    rate_counters(make().await).await;
}

async fn tasks_round_trip_and_compare_and_set(store: Arc<dyn BackgroundStore>) {
    let s = SessionId::new();
    let mut t = task(s);
    t.kind = BackgroundTaskKind::Monitor;
    t.timeout_ms = Some(20_000);
    t.deadline_at = Some(at(20));
    t.filter = Some("tick".to_owned());
    store.create_task(t.clone()).await.unwrap();
    assert!(matches!(
        store.create_task(t.clone()).await,
        Err(PortError::AlreadyExists { .. })
    ));
    assert_eq!(store.get_task(&t.process_id).await.unwrap(), t);
    let by_call = store
        .find_by_tool_execution(&t.tool_execution_id.unwrap())
        .await
        .unwrap();
    assert_eq!(by_call.as_ref(), Some(&t));
    assert!(
        store
            .find_by_tool_execution(&ToolExecutionId::new())
            .await
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        store.get_task(&ProcessId::new()).await,
        Err(PortError::NotFound { .. })
    ));
    // One task per tool call.
    let mut same_call = task(s);
    same_call.tool_execution_id = t.tool_execution_id;
    assert!(matches!(
        store.create_task(same_call).await,
        Err(PortError::AlreadyExists { .. })
    ));

    // Progress while running.
    let mut next = t.clone();
    next.events_delivered = 3;
    store
        .update_task(next.clone(), BackgroundTaskStatus::Running)
        .await
        .unwrap();
    // A stale expectation loses.
    let mut stale = next.clone();
    stale.status = BackgroundTaskStatus::Exited;
    assert!(matches!(
        store
            .update_task(stale.clone(), BackgroundTaskStatus::Expired)
            .await,
        Err(PortError::Conflict { .. })
    ));
    stale.exit_code = Some(0);
    stale.ended_at = Some(at(5));
    stale.end_message = Some("done".to_owned());
    store
        .update_task(stale.clone(), BackgroundTaskStatus::Running)
        .await
        .unwrap();
    assert_eq!(store.get_task(&t.process_id).await.unwrap(), stale);
}

async fn terminal_tasks_are_frozen(store: Arc<dyn BackgroundStore>) {
    let s = SessionId::new();
    let t = task(s);
    store.create_task(t.clone()).await.unwrap();
    let mut lost = t.clone();
    lost.status = BackgroundTaskStatus::Lost;
    lost.ended_at = Some(at(1));
    store
        .update_task(lost.clone(), BackgroundTaskStatus::Running)
        .await
        .unwrap();
    // Identical rewrite converges.
    store
        .update_task(lost.clone(), BackgroundTaskStatus::Lost)
        .await
        .unwrap();
    // Any other change of a terminal record is refused.
    let mut done = lost.clone();
    done.status = BackgroundTaskStatus::Exited;
    assert!(matches!(
        store.update_task(done, BackgroundTaskStatus::Lost).await,
        Err(PortError::Conflict { .. })
    ));
    assert_eq!(store.get_task(&t.process_id).await.unwrap(), lost);
}

async fn settling_is_atomic_and_idempotent(store: Arc<dyn BackgroundStore>) {
    let s = SessionId::new();
    let t = task(s);
    store.create_task(t.clone()).await.unwrap();
    let mut done = t.clone();
    done.status = BackgroundTaskStatus::Exited;
    done.exit_code = Some(0);
    done.ended_at = Some(at(3));
    let exit = BackgroundNotice::pending(
        format!("exit:{}", t.process_id),
        s,
        t.process_id,
        NoticeKind::Exit,
        "done",
        at(3),
    );

    // A lost compare-and-set records neither the task change nor the notice.
    assert!(matches!(
        store
            .settle_task(
                done.clone(),
                BackgroundTaskStatus::Stopped,
                Some(exit.clone())
            )
            .await,
        Err(PortError::Conflict { .. })
    ));
    assert!(store.pending_notices(&s).await.unwrap().is_empty());
    assert_eq!(store.get_task(&t.process_id).await.unwrap(), t);
    // An invalid notice refuses the whole settlement.
    let mut empty = exit.clone();
    empty.id = String::new();
    assert!(matches!(
        store
            .settle_task(done.clone(), BackgroundTaskStatus::Running, Some(empty))
            .await,
        Err(PortError::Constraint(_))
    ));
    assert_eq!(store.get_task(&t.process_id).await.unwrap(), t);

    // Both, together.
    assert!(
        store
            .settle_task(
                done.clone(),
                BackgroundTaskStatus::Running,
                Some(exit.clone())
            )
            .await
            .unwrap()
    );
    assert_eq!(store.get_task(&t.process_id).await.unwrap(), done);
    assert_eq!(store.pending_notices(&s).await.unwrap(), vec![exit.clone()]);
    // A retry converges: same task, the notice is not duplicated.
    assert!(
        !store
            .settle_task(done.clone(), BackgroundTaskStatus::Exited, Some(exit))
            .await
            .unwrap()
    );
    assert_eq!(store.pending_notices(&s).await.unwrap().len(), 1);
    // Without a notice it is `update_task`.
    let other = task(s);
    store.create_task(other.clone()).await.unwrap();
    let mut stopped = other.clone();
    stopped.status = BackgroundTaskStatus::Stopped;
    assert!(
        !store
            .settle_task(stopped.clone(), BackgroundTaskStatus::Running, None)
            .await
            .unwrap()
    );
    assert_eq!(store.get_task(&other.process_id).await.unwrap(), stopped);
}

async fn running_counts_and_listing(store: Arc<dyn BackgroundStore>) {
    let a = SessionId::new();
    let b = SessionId::new();
    let mut t1 = task(a);
    t1.created_at = at(1);
    let mut t2 = task(a);
    t2.created_at = at(2);
    let mut t3 = task(b);
    t3.created_at = at(3);
    for t in [&t1, &t2, &t3] {
        store.create_task(t.clone()).await.unwrap();
    }
    let mut ended = t2.clone();
    ended.status = BackgroundTaskStatus::Stopped;
    store
        .update_task(ended, BackgroundTaskStatus::Running)
        .await
        .unwrap();
    assert_eq!(store.count_running(Some(&a)).await.unwrap(), 1);
    assert_eq!(store.count_running(Some(&b)).await.unwrap(), 1);
    assert_eq!(store.count_running(None).await.unwrap(), 2);
    let listed: Vec<ProcessId> = store
        .list_tasks(&a)
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.process_id)
        .collect();
    assert_eq!(listed, vec![t1.process_id, t2.process_id]);
    let running: Vec<ProcessId> = store
        .list_running()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.process_id)
        .collect();
    assert_eq!(running, vec![t1.process_id, t3.process_id]);
}

fn notice(id: &str, s: SessionId, secs: i64) -> BackgroundNotice {
    BackgroundNotice::pending(
        id,
        s,
        ProcessId::new(),
        NoticeKind::Exit,
        format!("notice {id}"),
        at(secs),
    )
}

async fn notices_are_idempotent_and_ordered(store: Arc<dyn BackgroundStore>) {
    let a = SessionId::new();
    let b = SessionId::new();
    assert!(store.add_notice(notice("n2", a, 2)).await.unwrap());
    assert!(store.add_notice(notice("n1", a, 1)).await.unwrap());
    assert!(store.add_notice(notice("m1", b, 0)).await.unwrap());
    // Same id again: ignored, original kept.
    let mut dup = notice("n1", a, 9);
    dup.text = "changed".to_owned();
    assert!(!store.add_notice(dup).await.unwrap());
    let pending = store.pending_notices(&a).await.unwrap();
    let ids: Vec<&str> = pending.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, ["n1", "n2"]);
    assert_eq!(pending[0].text, "notice n1");
    assert_eq!(pending[0].state, NoticeState::Pending);
    assert_eq!(
        store.sessions_with_pending_notices(10).await.unwrap(),
        vec![b, a]
    );
    assert_eq!(
        store.sessions_with_pending_notices(1).await.unwrap(),
        vec![b]
    );
    assert!(
        store
            .sessions_with_pending_notices(0)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        store.add_notice(notice("", a, 3)).await,
        Err(PortError::Constraint(_))
    ));
}

async fn claim_deliver_and_drop(store: Arc<dyn BackgroundStore>) {
    let a = SessionId::new();
    for (id, secs) in [("x1", 1), ("x2", 2), ("x3", 3)] {
        store.add_notice(notice(id, a, secs)).await.unwrap();
    }
    let claimed = store
        .claim_notices(&a, &["x1".to_owned(), "x2".to_owned()], "batch-1")
        .await
        .unwrap();
    assert_eq!(claimed, 2);
    // Claiming again (or from another session) changes nothing.
    assert_eq!(
        store
            .claim_notices(&a, &["x1".to_owned()], "batch-2")
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        store
            .claim_notices(&SessionId::new(), &["x3".to_owned()], "batch-3")
            .await
            .unwrap(),
        0
    );
    let open = store.pending_notices(&a).await.unwrap();
    assert_eq!(open.len(), 3);
    assert_eq!(open[0].state, NoticeState::Claimed);
    assert_eq!(open[0].batch_id.as_deref(), Some("batch-1"));
    assert_eq!(open[2].state, NoticeState::Pending);

    let turn = TurnId::new();
    assert_eq!(
        store
            .mark_delivered("batch-1", &turn, at(10))
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        store
            .mark_delivered("batch-1", &turn, at(11))
            .await
            .unwrap(),
        0,
        "delivery is idempotent"
    );
    let open = store.pending_notices(&a).await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, "x3");

    assert_eq!(store.drop_notices(&a, at(12)).await.unwrap(), 1);
    assert!(store.pending_notices(&a).await.unwrap().is_empty());
    assert!(
        store
            .sessions_with_pending_notices(10)
            .await
            .unwrap()
            .is_empty()
    );
}

async fn rate_counters(store: Arc<dyn BackgroundStore>) {
    let a = SessionId::new();
    for (id, secs) in [("r1", 0), ("r2", 30), ("r3", 61)] {
        store.add_notice(notice(id, a, secs)).await.unwrap();
    }
    store
        .add_notice(notice("other", SessionId::new(), 61))
        .await
        .unwrap();

    store
        .claim_notices(&a, &["r1".to_owned()], "w1")
        .await
        .unwrap();
    store
        .mark_delivered("w1", &TurnId::new(), at(5))
        .await
        .unwrap();
    store
        .claim_notices(&a, &["r2".to_owned(), "r3".to_owned()], "w2")
        .await
        .unwrap();
    store
        .mark_delivered("w2", &TurnId::new(), at(70))
        .await
        .unwrap();
    assert_eq!(store.count_wakes_since(&a, at(0)).await.unwrap(), 2);
    assert_eq!(
        store
            .count_wakes_since(&a, at(70) - Duration::seconds(60))
            .await
            .unwrap(),
        1
    );
}
