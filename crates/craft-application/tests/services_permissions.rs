//! PermissionService (permission modes, policy listing) and approvals that
//! carry a grant, over the in-memory store.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod services_ops_support;

use chrono::Duration;
use craft_application::ports::{ApprovalRepo, SessionRepo, TurnRepo};
use craft_application::services::approval::ApprovalService;
use craft_application::services::testing::Harness;
use craft_application::services::{ErrorKind, GrantRequest, PermissionService};
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{
    ApprovalRule, DecisionKind, DecisionOutcome, GrantScope, PermissionMode,
};
use craft_domain::events::{EventPayload, EventType};
use craft_domain::state::{ApprovalStatus, SessionStatus, TurnStatus};
use services_ops_support::{drive, events_of, seed_approval};

// ---------------------------------------------------------------- modes

#[tokio::test]
async fn owner_sets_a_mode_durably_with_one_event() {
    let h = Harness::new().await;
    let s = h.seed_session("modes").await;
    let svc = PermissionService::new(h.ctx.clone());
    let out = svc
        .set_permission_mode(&h.owner, &s.id, PermissionMode::Plan, Some("review".into()))
        .await
        .unwrap();
    assert_eq!(out.value.permission_mode, PermissionMode::Plan);
    let stored = SessionRepo::get(&h.store, &s.id).await.unwrap();
    assert_eq!(stored.value.permission_mode, PermissionMode::Plan);
    let evs = events_of(&h, &s.id, EventType::SessionPermissionModeChanged);
    assert_eq!(evs.len(), 1);
    match evs[0].payload() {
        EventPayload::SessionPermissionModeChanged(p) => {
            assert_eq!(p.from, PermissionMode::Default);
            assert_eq!(p.to, PermissionMode::Plan);
            assert_eq!(p.changed_by, Some(h.owner.user_id));
            assert_eq!(p.reason.as_deref(), Some("review"));
        }
        other => panic!("unexpected payload {other:?}"),
    }
    // Idempotent: same mode, no new event, no revision bump.
    let again = svc
        .set_permission_mode(&h.owner, &s.id, PermissionMode::Plan, None)
        .await
        .unwrap();
    assert_eq!(again.revision, stored.revision);
    assert_eq!(
        events_of(&h, &s.id, EventType::SessionPermissionModeChanged).len(),
        1
    );
    // The listing reports the mode.
    let listing = svc.list_policies(&h.owner, &s.id).await.unwrap();
    assert_eq!(listing.permission_mode, PermissionMode::Plan);
    assert!(!listing.bypass_mode_enabled);
}

#[tokio::test]
async fn editors_may_narrow_but_not_pre_approve() {
    let h = Harness::new().await;
    let s = h.seed_session("modes").await;
    let svc = PermissionService::new(h.ctx.clone());
    let editor = h.member(&s, AccessLevel::Editor);
    svc.set_permission_mode(&editor, &s.id, PermissionMode::Plan, None)
        .await
        .unwrap();
    svc.set_permission_mode(&editor, &s.id, PermissionMode::Default, None)
        .await
        .unwrap();
    let err = svc
        .set_permission_mode(&editor, &s.id, PermissionMode::AcceptEdits, None)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Authorization);
    for level in [AccessLevel::Observer, AccessLevel::Approver] {
        let p = h.member(&s, level);
        let err = svc
            .set_permission_mode(&p, &s.id, PermissionMode::Plan, None)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Authorization, "{level:?}");
        // ... but they can look.
        svc.list_policies(&p, &s.id).await.unwrap();
    }
    let err = svc
        .set_permission_mode(&h.stranger(), &s.id, PermissionMode::Plan, None)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
    svc.set_permission_mode(&h.owner, &s.id, PermissionMode::AcceptEdits, None)
        .await
        .unwrap();
}

#[tokio::test]
async fn bypass_needs_the_operator_switch() {
    let h = Harness::new().await;
    let s = h.seed_session("modes").await;
    let svc = PermissionService::new(h.ctx.clone());
    let err = svc
        .set_permission_mode(&h.owner, &s.id, PermissionMode::Bypass, None)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unsupported);
    assert_eq!(
        SessionRepo::get(&h.store, &s.id)
            .await
            .unwrap()
            .value
            .permission_mode,
        PermissionMode::Default
    );
    h.policy.set_bypass(true);
    svc.set_permission_mode(&h.owner, &s.id, PermissionMode::Bypass, None)
        .await
        .unwrap();
    assert!(
        svc.list_policies(&h.owner, &s.id)
            .await
            .unwrap()
            .bypass_mode_enabled
    );
}

#[tokio::test]
async fn over_long_reasons_are_refused() {
    let h = Harness::new().await;
    let s = h.seed_session("modes").await;
    let svc = PermissionService::new(h.ctx.clone());
    let err = svc
        .set_permission_mode(&h.owner, &s.id, PermissionMode::Plan, Some("x".repeat(600)))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
}

// ---------------------------------------------------------------- grants

async fn waiting_fixture(h: &Harness) -> (craft_domain::ids::SessionId, craft_domain::ids::TurnId) {
    let s = h.seed_session("approvals").await;
    drive(
        h,
        &s.id,
        &[
            SessionStatus::Queued,
            SessionStatus::Running,
            SessionStatus::WaitingForApproval,
        ],
    )
    .await;
    let t = services_ops_support::now(h);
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
    (s.id, turn.id)
}

#[tokio::test]
async fn approve_with_an_offered_scope_creates_the_grant_before_waking_the_runtime() {
    let h = Harness::new().await;
    let (session, turn) = waiting_fixture(&h).await;
    // An approval that offers no grant scope (one-time only).
    let a = seed_approval(
        &h,
        &session,
        turn,
        ApprovalRule::AnyApprover,
        Duration::hours(1),
    )
    .await;
    assert!(a.offered_scopes.is_empty());
    let svc = ApprovalService::new(h.ctx.clone());

    // A scope that was not offered is refused before anything is decided.
    let err = svc
        .decide_with_grant(
            &h.owner,
            &session,
            &a.id,
            DecisionKind::Approve,
            None,
            Some(GrantRequest {
                scope: GrantScope::Session,
                expires_at: None,
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
    assert_eq!(
        ApprovalRepo::get(&h.store, &a.id).await.unwrap().status,
        ApprovalStatus::Pending
    );
    assert!(h.policy.grants().is_empty());

    // A second approval created with offered scopes.
    let b = seed_offering(&h, &session, turn).await;
    let res = svc
        .decide_with_grant(
            &h.owner,
            &session,
            &b.id,
            DecisionKind::Approve,
            None,
            Some(GrantRequest {
                scope: GrantScope::Session,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(res.outcome, DecisionOutcome::Approved);
    let grant = res.grant.expect("grant outcome");
    assert!(grant.created);
    assert_eq!(grant.scope, GrantScope::Session);
    assert_eq!(h.policy.grants().len(), 1);
    assert_eq!(h.policy.grants()[0].0, b.id);

    // The resolution event carries a snapshot of the approval.
    let evs = events_of(&h, &session, EventType::PermissionApproved);
    let EventPayload::PermissionApproved(p) = evs.last().unwrap().payload() else {
        panic!("not an approval event")
    };
    let snap = p.approval.as_deref().expect("snapshot");
    assert_eq!(snap.id, b.id);
    assert_eq!(snap.status, ApprovalStatus::Approved);
    assert_eq!(snap.offered_scopes, vec![GrantScope::Session]);
}

#[tokio::test]
async fn grants_never_accompany_rejections_or_past_expiries() {
    let h = Harness::new().await;
    let (session, turn) = waiting_fixture(&h).await;
    let a = seed_offering(&h, &session, turn).await;
    let svc = ApprovalService::new(h.ctx.clone());
    let grant = |expires_at| {
        Some(GrantRequest {
            scope: GrantScope::Session,
            expires_at,
        })
    };
    let err = svc
        .decide_with_grant(
            &h.owner,
            &session,
            &a.id,
            DecisionKind::Reject,
            None,
            grant(None),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
    let past = services_ops_support::now(&h) - Duration::minutes(1);
    let err = svc
        .decide_with_grant(
            &h.owner,
            &session,
            &a.id,
            DecisionKind::Approve,
            None,
            grant(Some(past)),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
    assert!(h.policy.grants().is_empty());
    // A plain approval reports no grant.
    let res = svc.approve(&h.owner, &session, &a.id, None).await.unwrap();
    assert!(res.grant.is_none());
}

/// A pending approval offering the `session` scope.
async fn seed_offering(
    h: &Harness,
    session: &craft_domain::ids::SessionId,
    turn: craft_domain::ids::TurnId,
) -> craft_domain::entities::ApprovalRequest {
    let t = services_ops_support::now(h);
    let mut req = craft_domain::entities::ApprovalRequest::new(
        craft_domain::entities::NewApprovalRequest {
            session_id: *session,
            turn_id: turn,
            runtime_id: craft_domain::ids::RuntimeId::new(),
            tool_execution_id: None,
            requesting_agent: craft_domain::names::AgentId::new("coder").unwrap(),
            action_description: "run cargo test".to_owned(),
            risk_level: craft_domain::entities::RiskLevel::Medium,
            requested_permissions: vec![craft_domain::entities::PermissionCategory::ShellExecution],
            request_payload_summary: "cargo test".to_owned(),
            rule: ApprovalRule::AnyApprover,
            expires_at: t + Duration::hours(1),
        },
        t,
    )
    .unwrap();
    req.offered_scopes = vec![GrantScope::Session];
    ApprovalRepo::create(&h.store, req.clone()).await.unwrap();
    req
}
