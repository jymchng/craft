//! ApprovalService and sweeper behaviour over the in-memory store.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod services_ops_support;

use std::sync::Arc;
use std::time::Duration as StdDuration;

use chrono::Duration;
use craft_application::ports::{ApprovalRepo, SessionRepo, TurnRepo};
use craft_application::services::approval::{ApprovalService, ApprovalSweeper};
use craft_application::services::testing::{ControlCall, Harness};
use craft_application::services::{ErrorKind, Principal};
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{ApprovalRule, DecisionKind, DecisionOutcome};
use craft_domain::events::EventType;
use craft_domain::ids::{SessionId, TurnId, UserId};
use craft_domain::state::{ApprovalStatus, SessionStatus, TurnStatus};
use services_ops_support::{drive, events_of, restarted_ctx, seed_approval};

struct Fx {
    h: Harness,
    svc: ApprovalService,
    session: SessionId,
    turn: TurnId,
}

async fn fixture() -> Fx {
    let h = Harness::new().await;
    let s = h.seed_session("approvals").await;
    drive(
        &h,
        &s.id,
        &[
            SessionStatus::Queued,
            SessionStatus::Running,
            SessionStatus::WaitingForApproval,
        ],
    )
    .await;
    // A turn waiting for approval.
    let t = services_ops_support::now(&h);
    let mut turn = craft_domain::entities::Turn::new(
        s.id,
        craft_domain::sequence::Ordinal::FIRST,
        None,
        None,
        t,
    );
    turn.queue(t).unwrap();
    turn.start(craft_domain::ids::RuntimeId::new(), t).unwrap();
    turn.transition(TurnStatus::WaitingForApproval, t).unwrap();
    TurnRepo::create(&h.store, turn.clone()).await.unwrap();
    let svc = ApprovalService::new(h.ctx.clone());
    Fx {
        h,
        svc,
        session: s.id,
        turn: turn.id,
    }
}

async fn status(fx: &Fx) -> SessionStatus {
    SessionRepo::get(&fx.h.store, &fx.session)
        .await
        .unwrap()
        .value
        .status
}

#[tokio::test]
async fn owner_approves_event_and_session_resume_in_one_step() {
    let fx = fixture().await;
    let a = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::AnyApprover,
        Duration::hours(1),
    )
    .await;
    let res = fx
        .svc
        .approve(&fx.h.owner, &fx.session, &a.id, Some("looks fine".into()))
        .await
        .unwrap();
    assert_eq!(res.outcome, DecisionOutcome::Approved);
    assert!(res.session_resumed);
    assert_eq!(status(&fx).await, SessionStatus::Running);
    assert_eq!(
        events_of(&fx.h, &fx.session, EventType::PermissionApproved).len(),
        1
    );
    assert_eq!(
        TurnRepo::get(&fx.h.store, &fx.turn)
            .await
            .unwrap()
            .value
            .status,
        TurnStatus::Running
    );
    assert!(
        fx.h.control
            .calls()
            .iter()
            .any(|c| matches!(c, ControlCall::ApprovalResolved(s, id, ApprovalStatus::Approved) if *s == fx.session && *id == a.id)),
        "runtime must be woken"
    );
    // The recorded decision is durable and attributed.
    let stored = ApprovalRepo::get(&fx.h.store, &a.id).await.unwrap();
    assert_eq!(stored.decisions.len(), 1);
    assert_eq!(stored.decisions[0].decided_by, fx.h.owner.user_id);
}

#[tokio::test]
async fn reject_emits_rejected_and_still_resumes_the_runtime() {
    let fx = fixture().await;
    let a = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::AnyApprover,
        Duration::hours(1),
    )
    .await;
    let res = fx
        .svc
        .reject(&fx.h.owner, &fx.session, &a.id, None)
        .await
        .unwrap();
    assert_eq!(res.outcome, DecisionOutcome::Rejected);
    assert_eq!(
        events_of(&fx.h, &fx.session, EventType::PermissionRejected).len(),
        1
    );
    assert!(events_of(&fx.h, &fx.session, EventType::PermissionApproved).is_empty());
    assert_eq!(status(&fx).await, SessionStatus::Running);
}

#[tokio::test]
async fn authorization_matrix() {
    let fx = fixture().await;
    let s = fx.h.store.clone();
    let _ = s;
    let a = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::AnyApprover,
        Duration::hours(1),
    )
    .await;
    let session = SessionRepo::get(&fx.h.store, &fx.session)
        .await
        .unwrap()
        .value;
    for level in [AccessLevel::Observer, AccessLevel::Editor] {
        let p = fx.h.member(&session, level);
        let e = fx
            .svc
            .approve(&p, &fx.session, &a.id, None)
            .await
            .unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Authorization, "{level:?}");
    }
    let stranger = fx.h.stranger();
    let e = fx
        .svc
        .approve(&stranger, &fx.session, &a.id, None)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
    // Nothing was decided by the refused attempts.
    assert_eq!(
        ApprovalRepo::get(&fx.h.store, &a.id).await.unwrap().status,
        ApprovalStatus::Pending
    );
    let approver = fx.h.member(&session, AccessLevel::Approver);
    fx.svc
        .approve(&approver, &fx.session, &a.id, None)
        .await
        .unwrap();
    assert_eq!(
        ApprovalRepo::get(&fx.h.store, &a.id).await.unwrap().status,
        ApprovalStatus::Approved
    );
}

#[tokio::test]
async fn read_access_lists_pending_and_gets() {
    let fx = fixture().await;
    let a = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::AnyApprover,
        Duration::hours(1),
    )
    .await;
    let session = SessionRepo::get(&fx.h.store, &fx.session)
        .await
        .unwrap()
        .value;
    let observer = fx.h.member(&session, AccessLevel::Observer);
    assert_eq!(
        fx.svc
            .list_pending(&observer, &fx.session)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(fx.svc.get(&observer, &a.id).await.unwrap().id, a.id);
    let e = fx.svc.get(&fx.h.stranger(), &a.id).await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn owner_only_and_designated_rules() {
    let fx = fixture().await;
    let session = SessionRepo::get(&fx.h.store, &fx.session)
        .await
        .unwrap()
        .value;
    let approver = fx.h.member(&session, AccessLevel::Approver);

    let owner_only = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::OwnerOnly,
        Duration::hours(1),
    )
    .await;
    let e = fx
        .svc
        .approve(&approver, &fx.session, &owner_only.id, None)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization);
    fx.svc
        .approve(&fx.h.owner, &fx.session, &owner_only.id, None)
        .await
        .unwrap();

    let designated = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::Designated {
            approvers: vec![UserId::new()],
        },
        Duration::hours(1),
    )
    .await;
    let e = fx
        .svc
        .approve(&approver, &fx.session, &designated.id, None)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization);
    assert_eq!(
        ApprovalRepo::get(&fx.h.store, &designated.id)
            .await
            .unwrap()
            .status,
        ApprovalStatus::Pending
    );
}

#[tokio::test]
async fn n_of_m_needs_distinct_approvers_and_resumes_only_at_quorum() {
    let fx = fixture().await;
    let session = SessionRepo::get(&fx.h.store, &fx.session)
        .await
        .unwrap()
        .value;
    let a = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::MultipleRequired { required: 2 },
        Duration::hours(1),
    )
    .await;
    let p1 = fx.h.member(&session, AccessLevel::Approver);
    let p2 = fx.h.member(&session, AccessLevel::Approver);
    let first = fx.svc.approve(&p1, &fx.session, &a.id, None).await.unwrap();
    assert_eq!(
        first.outcome,
        DecisionOutcome::StillPending {
            approvals: 1,
            required: 2
        }
    );
    assert!(!first.session_resumed);
    assert_eq!(status(&fx).await, SessionStatus::WaitingForApproval);
    assert!(events_of(&fx.h, &fx.session, EventType::PermissionApproved).is_empty());
    // Same user again: duplicate vote is a conflict.
    let dup = fx
        .svc
        .approve(&p1, &fx.session, &a.id, None)
        .await
        .unwrap_err();
    assert_eq!(dup.kind(), ErrorKind::SessionConflict);
    let second = fx.svc.approve(&p2, &fx.session, &a.id, None).await.unwrap();
    assert_eq!(second.outcome, DecisionOutcome::Approved);
    assert_eq!(status(&fx).await, SessionStatus::Running);
    assert_eq!(
        events_of(&fx.h, &fx.session, EventType::PermissionApproved).len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sixteen_concurrent_decisions_apply_exactly_one() {
    let fx = fixture().await;
    let session = SessionRepo::get(&fx.h.store, &fx.session)
        .await
        .unwrap()
        .value;
    let a = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::AnyApprover,
        Duration::hours(1),
    )
    .await;
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..16 {
        let p = fx.h.member(&session, AccessLevel::Approver);
        let svc = fx.svc.clone();
        let (sid, aid) = (fx.session, a.id);
        tasks.spawn(async move {
            let kind = if i % 2 == 0 {
                DecisionKind::Approve
            } else {
                DecisionKind::Reject
            };
            svc.decide(&p, &sid, &aid, kind, None).await
        });
    }
    let mut ok = 0;
    let mut conflicts = 0;
    while let Some(r) = tasks.join_next().await {
        match r.unwrap() {
            Ok(_) => ok += 1,
            Err(e) => {
                assert_eq!(e.kind(), ErrorKind::SessionConflict, "{e}");
                assert!(e.details().contains_key("existing_decision"));
                conflicts += 1;
            }
        }
    }
    assert_eq!((ok, conflicts), (1, 15));
    let stored = ApprovalRepo::get(&fx.h.store, &a.id).await.unwrap();
    assert_eq!(stored.decisions.len(), 1);
    let resolved = events_of(&fx.h, &fx.session, EventType::PermissionApproved).len()
        + events_of(&fx.h, &fx.session, EventType::PermissionRejected).len();
    assert_eq!(resolved, 1, "exactly one resolution event");
    assert_eq!(status(&fx).await, SessionStatus::Running);
}

#[tokio::test]
async fn policy_engine_can_veto() {
    let fx = fixture().await;
    let a = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::AnyApprover,
        Duration::hours(1),
    )
    .await;
    fx.h.policy.deny(fx.h.owner.user_id);
    let e = fx
        .svc
        .approve(&fx.h.owner, &fx.session, &a.id, None)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization);
    assert_eq!(
        ApprovalRepo::get(&fx.h.store, &a.id).await.unwrap().status,
        ApprovalStatus::Pending
    );
}

#[tokio::test]
async fn approval_of_another_session_is_not_found() {
    let fx = fixture().await;
    let other = fx.h.seed_session("other").await;
    let a = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::AnyApprover,
        Duration::hours(1),
    )
    .await;
    let e = fx
        .svc
        .approve(&fx.h.owner, &other.id, &a.id, None)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn late_decision_expires_and_never_approves() {
    let fx = fixture().await;
    let a = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::AnyApprover,
        Duration::minutes(5),
    )
    .await;
    fx.h.clock.advance(Duration::minutes(6));
    let e = fx
        .svc
        .approve(&fx.h.owner, &fx.session, &a.id, None)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict);
    assert_eq!(e.details()["status"], "expired");
    let stored = ApprovalRepo::get(&fx.h.store, &a.id).await.unwrap();
    assert_eq!(stored.status, ApprovalStatus::Expired);
    assert!(stored.decisions.is_empty());
    assert_eq!(
        events_of(&fx.h, &fx.session, EventType::PermissionExpired).len(),
        1
    );
    assert!(events_of(&fx.h, &fx.session, EventType::PermissionApproved).is_empty());
    // Repeating after the fact stays a conflict, still one expiry event.
    let again = fx
        .svc
        .approve(&fx.h.owner, &fx.session, &a.id, None)
        .await
        .unwrap_err();
    assert_eq!(again.kind(), ErrorKind::SessionConflict);
    assert_eq!(
        events_of(&fx.h, &fx.session, EventType::PermissionExpired).len(),
        1
    );
}

#[tokio::test]
async fn crashed_follow_up_is_completed_by_reconcile_exactly_once() {
    let fx = fixture().await;
    let a = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::AnyApprover,
        Duration::hours(1),
    )
    .await;
    // Simulate a crash right after the atomic decision: no event, no resume.
    let approver = craft_domain::entities::Approver {
        user_id: fx.h.owner.user_id,
        access_level: AccessLevel::Owner,
        client_id: None,
    };
    ApprovalRepo::decide(
        &fx.h.store,
        &a.id,
        approver,
        DecisionKind::Approve,
        None,
        services_ops_support::now(&fx.h),
    )
    .await
    .unwrap();
    assert_eq!(status(&fx).await, SessionStatus::WaitingForApproval);
    assert!(events_of(&fx.h, &fx.session, EventType::PermissionApproved).is_empty());

    let op = Principal::system();
    assert_eq!(fx.svc.reconcile(&op, &fx.session).await.unwrap(), 1);
    assert_eq!(status(&fx).await, SessionStatus::Running);
    assert_eq!(
        events_of(&fx.h, &fx.session, EventType::PermissionApproved).len(),
        1
    );
    assert_eq!(
        fx.svc.reconcile(&op, &fx.session).await.unwrap(),
        0,
        "idempotent"
    );
    let e = fx
        .svc
        .reconcile(&fx.h.owner, &fx.session)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization, "operator only");
}

#[tokio::test]
async fn pending_approvals_survive_a_restart() {
    let fx = fixture().await;
    let a = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::AnyApprover,
        Duration::hours(1),
    )
    .await;
    // New context + service over the same durable state.
    let restarted = ApprovalService::new(restarted_ctx(&fx.h));
    let pending = restarted
        .list_pending(&fx.h.owner, &fx.session)
        .await
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, a.id);
    restarted
        .approve(&fx.h.owner, &fx.session, &a.id, None)
        .await
        .unwrap();
    assert_eq!(status(&fx).await, SessionStatus::Running);
}

#[tokio::test]
async fn sweeper_run_once_expires_due_and_is_idempotent() {
    let fx = fixture().await;
    let due = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::AnyApprover,
        Duration::minutes(5),
    )
    .await;
    let later = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::AnyApprover,
        Duration::hours(2),
    )
    .await;
    let sweeper = ApprovalSweeper::new(fx.h.ctx.clone());
    assert_eq!(sweeper.run_once().await.unwrap().expired, 0);
    fx.h.clock.advance(Duration::minutes(10));
    let r = sweeper.run_once().await.unwrap();
    assert_eq!((r.expired, r.failed), (1, 0));
    assert_eq!(
        ApprovalRepo::get(&fx.h.store, &due.id)
            .await
            .unwrap()
            .status,
        ApprovalStatus::Expired
    );
    // Another approval is still pending: the session keeps waiting.
    assert_eq!(status(&fx).await, SessionStatus::WaitingForApproval);
    assert_eq!(sweeper.run_once().await.unwrap().expired, 0);
    assert_eq!(
        events_of(&fx.h, &fx.session, EventType::PermissionExpired).len(),
        1
    );
    // Expiring the last one lets the runtime proceed with a denial.
    fx.h.clock.advance(Duration::hours(3));
    assert_eq!(sweeper.run_once().await.unwrap().expired, 1);
    assert_eq!(status(&fx).await, SessionStatus::Running);
    assert_eq!(
        ApprovalRepo::get(&fx.h.store, &later.id)
            .await
            .unwrap()
            .status,
        ApprovalStatus::Expired
    );
}

#[tokio::test(start_paused = true)]
async fn sweeper_task_runs_periodically_and_shuts_down_gracefully() {
    let fx = fixture().await;
    let a = seed_approval(
        &fx.h,
        &fx.session,
        fx.turn,
        ApprovalRule::AnyApprover,
        Duration::minutes(1),
    )
    .await;
    let interval = fx.h.ctx.limits.approvals.sweep_interval;
    let handle = ApprovalSweeper::start(fx.h.ctx.clone());
    assert!(handle.is_running());
    // Let the task register its first sleep before time moves.
    tokio::task::yield_now().await;
    fx.h.clock.advance(Duration::minutes(2));
    tokio::time::advance(interval + StdDuration::from_millis(1)).await;
    for _ in 0..50 {
        if ApprovalRepo::get(&fx.h.store, &a.id).await.unwrap().status == ApprovalStatus::Expired
            && !events_of(&fx.h, &fx.session, EventType::PermissionExpired).is_empty()
        {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        events_of(&fx.h, &fx.session, EventType::PermissionExpired).len(),
        1
    );
    let graceful = handle.shutdown(StdDuration::from_secs(1)).await;
    assert!(graceful, "task must stop within the deadline");
}

#[tokio::test(start_paused = true)]
async fn dropping_the_handle_cancels_the_task() {
    let fx = fixture().await;
    let handle = ApprovalSweeper::start(Arc::clone(&fx.h.ctx));
    drop(handle);
    // Nothing left to run: advancing time must not panic or sweep.
    tokio::time::advance(StdDuration::from_secs(60)).await;
    tokio::task::yield_now().await;
}
