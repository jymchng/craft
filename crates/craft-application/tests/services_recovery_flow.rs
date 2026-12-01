//! RecoveryService: the startup pass never re-runs work and is idempotent.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod services_ops_support;

use chrono::Duration;
use craft_application::ports::{
    ApprovalRepo, ExecutionRepo, ProcessRepo, RuntimeRepo, SessionRepo, ToolExecutionRepo, TurnRepo,
};
use craft_application::services::approval::ApprovalService;
use craft_application::services::recovery::{REQUIRES_INTERVENTION_CODE, RecoveryService};
use craft_application::services::testing::Harness;
use craft_application::services::{ErrorKind, Principal};
use craft_domain::entities::{
    ApprovalRule, Execution, OperationKind, RecoveryClass, SideEffectClass,
};
use craft_domain::events::EventType;
use craft_domain::ids::SessionId;
use craft_domain::state::{
    ApprovalStatus, ExecutionStatus, ProcessStatus, RuntimeStatus, SessionStatus,
    ToolExecutionStatus, TurnStatus,
};
use services_ops_support::{
    drive, events_of, seed_approval, seed_running_process, seed_running_tool, seed_running_turn,
    seed_runtime,
};

struct Fx {
    h: Harness,
    svc: RecoveryService,
    session: SessionId,
}

async fn running_fixture() -> Fx {
    let h = Harness::new().await;
    let s = h.seed_session("recover me").await;
    drive(&h, &s.id, &[SessionStatus::Queued, SessionStatus::Running]).await;
    Fx {
        svc: RecoveryService::new(h.ctx.clone()),
        session: s.id,
        h,
    }
}

fn op() -> Principal {
    Principal::system()
}

async fn status(fx: &Fx) -> SessionStatus {
    SessionRepo::get(&fx.h.store, &fx.session)
        .await
        .unwrap()
        .value
        .status
}

fn total_events(fx: &Fx) -> usize {
    fx.h.store.all_events(&fx.session).len()
}

#[tokio::test]
async fn expired_lease_marks_runtime_and_session_recovering_once() {
    let fx = running_fixture().await;
    let (rt, _) = seed_runtime(&fx.h, &fx.session, Duration::minutes(5)).await;
    seed_running_turn(&fx.h, &fx.session, &rt).await;
    fx.h.clock.advance(Duration::minutes(10));

    let report = fx.svc.recover(&op()).await.unwrap();
    assert_eq!(report.sessions_examined, 1);
    assert_eq!(report.sessions_recovering, vec![fx.session]);
    assert_eq!(report.runtimes_recovering, vec![rt.id]);
    assert!(report.failures.is_empty());
    let stored = RuntimeRepo::get(&fx.h.store, &rt.id).await.unwrap();
    assert_eq!(stored.status, RuntimeStatus::Recovering);
    assert_eq!(
        stored.generation, rt.generation,
        "generation is bumped by the supervisor restart"
    );
    assert_eq!(status(&fx).await, SessionStatus::Recovering);
    assert_eq!(
        events_of(&fx.h, &fx.session, EventType::RuntimeRecovering).len(),
        1
    );
    assert_eq!(
        events_of(&fx.h, &fx.session, EventType::SessionStatusChanged).len(),
        1
    );

    // Idempotent: a second pass changes nothing and writes nothing.
    let before = total_events(&fx);
    let again = fx.svc.recover(&op()).await.unwrap();
    assert!(again.is_noop(), "{again:?}");
    assert_eq!(total_events(&fx), before);
}

#[tokio::test]
async fn live_lease_means_healthy() {
    let fx = running_fixture().await;
    let (rt, _) = seed_runtime(&fx.h, &fx.session, Duration::minutes(5)).await;
    seed_running_turn(&fx.h, &fx.session, &rt).await;
    let before = total_events(&fx);
    let report = fx.svc.recover(&op()).await.unwrap();
    assert!(report.is_noop());
    assert_eq!(status(&fx).await, SessionStatus::Running);
    assert_eq!(total_events(&fx), before);
}

#[tokio::test]
async fn only_operators_may_recover() {
    let fx = running_fixture().await;
    let e = fx.svc.recover(&fx.h.owner).await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization);
}

#[tokio::test]
async fn running_session_without_runtime_becomes_recovering() {
    let fx = running_fixture().await;
    let report = fx.svc.recover(&op()).await.unwrap();
    assert_eq!(report.sessions_recovering, vec![fx.session]);
    assert!(report.runtimes_recovering.is_empty());
    assert_eq!(status(&fx).await, SessionStatus::Recovering);
    assert!(fx.svc.recover(&op()).await.unwrap().is_noop());
}

#[tokio::test]
async fn queued_sessions_are_left_for_the_scheduler() {
    let h = Harness::new().await;
    let s = h.seed_session("q").await;
    drive(&h, &s.id, &[SessionStatus::Queued]).await;
    let report = RecoveryService::new(h.ctx.clone())
        .recover(&op())
        .await
        .unwrap();
    assert_eq!(report.sessions_examined, 1);
    assert!(report.is_noop());
    assert_eq!(
        SessionRepo::get(&h.store, &s.id)
            .await
            .unwrap()
            .value
            .status,
        SessionStatus::Queued
    );
}

#[tokio::test]
async fn side_effecting_work_is_never_rerun_and_needs_intervention() {
    let fx = running_fixture().await;
    let (rt, _) = seed_runtime(&fx.h, &fx.session, Duration::minutes(5)).await;
    let turn = seed_running_turn(&fx.h, &fx.session, &rt).await;
    let tool = seed_running_tool(
        &fx.h,
        &fx.session,
        turn.id,
        &rt,
        SideEffectClass::SideEffecting,
    )
    .await;
    let proc = seed_running_process(&fx.h, &fx.session, &rt).await;
    fx.h.clock.advance(Duration::minutes(10));

    let report = fx.svc.recover(&op()).await.unwrap();
    assert_eq!(report.sessions_interrupted, vec![fx.session]);
    assert!(report.sessions_recovering.is_empty());
    let needs = report.requiring_intervention();
    assert_eq!(needs.len(), 2);
    assert!(needs.iter().any(|o| o.kind == OperationKind::ToolExecution
        && o.recovery_class == RecoveryClass::RequiresIntervention));
    assert!(
        needs
            .iter()
            .any(|o| o.kind == OperationKind::ProcessExecution
                && o.recovery_class == RecoveryClass::CannotResume)
    );

    let t = ToolExecutionRepo::get(&fx.h.store, &tool.id).await.unwrap();
    assert_eq!(t.status, ToolExecutionStatus::Failed);
    assert_eq!(t.error.unwrap().code, REQUIRES_INTERVENTION_CODE);
    assert_eq!(
        ProcessRepo::get(&fx.h.store, &proc.id)
            .await
            .unwrap()
            .status,
        ProcessStatus::Lost
    );
    assert_eq!(
        TurnRepo::get(&fx.h.store, &turn.id)
            .await
            .unwrap()
            .value
            .status,
        TurnStatus::Interrupted
    );
    let s = SessionRepo::get(&fx.h.store, &fx.session)
        .await
        .unwrap()
        .value;
    assert_eq!(s.status, SessionStatus::Interrupted);
    assert_eq!(s.current_turn_id, None);
    // Nothing was executed or commanded: no runtime commands, nothing scheduled.
    assert!(fx.h.control.calls().is_empty());
    assert!(fx.h.scheduler.enqueued().is_empty());
    // The status event says why.
    assert!(
        events_of(&fx.h, &fx.session, EventType::SessionStatusChanged)
            .iter()
            .any(|e| matches!(e.payload(), craft_domain::events::EventPayload::SessionStatusChanged(p)
                if p.to == SessionStatus::Interrupted && p.reason.as_deref().is_some_and(|r| r.contains("intervention"))))
    );
    // Idempotent.
    let before = total_events(&fx);
    assert!(fx.svc.recover(&op()).await.unwrap().is_noop());
    assert_eq!(total_events(&fx), before);
}

#[tokio::test]
async fn read_only_work_is_recorded_not_rerun() {
    let fx = running_fixture().await;
    let (rt, _) = seed_runtime(&fx.h, &fx.session, Duration::minutes(5)).await;
    let turn = seed_running_turn(&fx.h, &fx.session, &rt).await;
    let tool = seed_running_tool(
        &fx.h,
        &fx.session,
        turn.id,
        &rt,
        SideEffectClass::PureReadOnly,
    )
    .await;
    fx.h.clock.advance(Duration::minutes(10));
    let report = fx.svc.recover(&op()).await.unwrap();
    assert_eq!(report.sessions_recovering, vec![fx.session]);
    assert!(report.requiring_intervention().is_empty());
    assert!(
        report
            .incomplete_operations
            .iter()
            .any(|o| o.recovery_class == RecoveryClass::SafelyRetryable)
    );
    // Not touched, not retried: the supervisor decides after restarting.
    assert_eq!(
        ToolExecutionRepo::get(&fx.h.store, &tool.id)
            .await
            .unwrap()
            .status,
        ToolExecutionStatus::Running
    );
    assert!(fx.h.control.calls().is_empty());
    assert!(fx.h.scheduler.enqueued().is_empty());
}

#[tokio::test]
async fn pending_approvals_stay_pending_and_can_still_be_decided() {
    let fx = running_fixture().await;
    let (rt, _) = seed_runtime(&fx.h, &fx.session, Duration::minutes(5)).await;
    let turn = seed_running_turn(&fx.h, &fx.session, &rt).await;
    drive(&fx.h, &fx.session, &[SessionStatus::WaitingForApproval]).await;
    let a = seed_approval(
        &fx.h,
        &fx.session,
        turn.id,
        ApprovalRule::AnyApprover,
        Duration::hours(2),
    )
    .await;
    fx.h.clock.advance(Duration::minutes(10));

    let report = fx.svc.recover(&op()).await.unwrap();
    assert_eq!(report.approvals_kept_pending, 1);
    assert_eq!(report.runtimes_recovering, vec![rt.id]);
    assert_eq!(
        status(&fx).await,
        SessionStatus::WaitingForApproval,
        "stays waiting"
    );
    assert_eq!(
        ApprovalRepo::get(&fx.h.store, &a.id).await.unwrap().status,
        ApprovalStatus::Pending
    );
    assert!(fx.svc.recover(&op()).await.unwrap().is_noop());
    // The human can still decide after recovery.
    let svc = ApprovalService::new(fx.h.ctx.clone());
    svc.approve(&fx.h.owner, &fx.session, &a.id, None)
        .await
        .unwrap();
    assert_eq!(status(&fx).await, SessionStatus::Running);
}

#[tokio::test]
async fn resolved_approval_missing_its_event_is_completed() {
    let fx = running_fixture().await;
    let (rt, _) = seed_runtime(&fx.h, &fx.session, Duration::minutes(5)).await;
    let turn = seed_running_turn(&fx.h, &fx.session, &rt).await;
    drive(&fx.h, &fx.session, &[SessionStatus::WaitingForApproval]).await;
    let a = seed_approval(
        &fx.h,
        &fx.session,
        turn.id,
        ApprovalRule::AnyApprover,
        Duration::hours(2),
    )
    .await;
    ApprovalRepo::decide(
        &fx.h.store,
        &a.id,
        craft_domain::entities::Approver {
            user_id: fx.h.owner.user_id,
            access_level: craft_domain::authz::AccessLevel::Owner,
            client_id: None,
        },
        craft_domain::entities::DecisionKind::Reject,
        None,
        services_ops_support::now(&fx.h),
    )
    .await
    .unwrap();
    let report = fx.svc.recover(&op()).await.unwrap();
    assert_eq!(report.approvals_reconciled, 1);
    assert_eq!(
        events_of(&fx.h, &fx.session, EventType::PermissionRejected).len(),
        1
    );
    assert_eq!(fx.svc.recover(&op()).await.unwrap().approvals_reconciled, 0);
}

#[tokio::test]
async fn executions_are_recorded_as_recovered() {
    let fx = running_fixture().await;
    let (rt, _) = seed_runtime(&fx.h, &fx.session, Duration::minutes(5)).await;
    seed_running_turn(&fx.h, &fx.session, &rt).await;
    let ex = Execution::initial(fx.session, "0.1.0", services_ops_support::now(&fx.h)).unwrap();
    let created = ExecutionRepo::create(&fx.h.store, ex).await.unwrap();
    let mut running = created.value.clone();
    running.start(services_ops_support::now(&fx.h)).unwrap();
    ExecutionRepo::update(&fx.h.store, running.clone(), created.revision)
        .await
        .unwrap();
    fx.h.clock.advance(Duration::minutes(10));

    fx.svc.recover(&op()).await.unwrap();
    let stored = ExecutionRepo::get(&fx.h.store, &running.id)
        .await
        .unwrap()
        .value;
    assert_eq!(stored.status, ExecutionStatus::Running);
    assert_eq!(stored.recovery_count, 1);
    assert_eq!(
        events_of(&fx.h, &fx.session, EventType::ExecutionRecovered).len(),
        1
    );
    fx.svc.recover(&op()).await.unwrap();
    assert_eq!(
        events_of(&fx.h, &fx.session, EventType::ExecutionRecovered).len(),
        1
    );
}
