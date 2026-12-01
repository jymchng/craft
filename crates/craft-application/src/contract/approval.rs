//! Contract of [`ApprovalRepo`]: atomic decisions, expiry never approves,
//! double decisions conflict.

use std::future::Future;
use std::sync::Arc;

use chrono::Duration;
use craft_domain::authz::AccessLevel;
use craft_domain::clock::{Clock, ManualClock};
use craft_domain::entities::{
    ApprovalRequest, ApprovalRule, Approver, DecisionKind, DecisionOutcome, NewApprovalRequest,
    PermissionCategory, RiskLevel,
};
use craft_domain::ids::{RuntimeId, SessionId, ToolExecutionId, TurnId, UserId};
use craft_domain::names::AgentId;
use craft_domain::state::ApprovalStatus;

use super::{Fixture, new_clock};
use crate::ports::PortErrorKind;

/// Run every approval contract test on a fresh backend each.
pub async fn run<F, Fut>(factory: &F)
where
    F: Fn(Arc<ManualClock>) -> Fut,
    Fut: Future<Output = Fixture>,
{
    decide_is_atomic(factory(new_clock()).await).await;
    a_second_decision_conflicts(factory(new_clock()).await).await;
    expired_approvals_are_never_approved(factory(new_clock()).await).await;
    unauthorized_decisions_change_nothing(factory(new_clock()).await).await;
    multiple_approvers_need_distinct_votes(factory(new_clock()).await).await;
    cancel_and_listing(factory(new_clock()).await).await;
}

fn approver(level: AccessLevel) -> Approver {
    Approver {
        user_id: UserId::new(),
        access_level: level,
        client_id: None,
    }
}

async fn pending(
    fx: &Fixture,
    session: SessionId,
    rule: ApprovalRule,
    ttl: Duration,
) -> ApprovalRequest {
    let now = fx.clock.now();
    let req = ApprovalRequest::new(
        NewApprovalRequest {
            session_id: session,
            turn_id: TurnId::new(),
            runtime_id: RuntimeId::new(),
            tool_execution_id: Some(ToolExecutionId::new()),
            requesting_agent: AgentId::new("coder").expect("valid name"),
            action_description: "Run `cargo publish`".to_owned(),
            risk_level: RiskLevel::High,
            requested_permissions: vec![PermissionCategory::ShellExecution],
            request_payload_summary: "cargo publish --dry-run".to_owned(),
            rule,
            expires_at: now + ttl,
        },
        now,
    )
    .expect("valid request");
    fx.approvals
        .create(req.clone())
        .await
        .expect("create approval");
    req
}

/// Of N concurrent approvers exactly one decision is recorded.
pub async fn decide_is_atomic(fx: Fixture) {
    let session = SessionId::new();
    let req = pending(
        &fx,
        session,
        ApprovalRule::AnyApprover,
        Duration::minutes(10),
    )
    .await;
    let now = fx.clock.now();
    let mut handles = Vec::new();
    for _ in 0..16 {
        let approvals = Arc::clone(&fx.approvals);
        let id = req.id;
        handles.push(tokio::spawn(async move {
            approvals
                .decide(
                    &id,
                    approver(AccessLevel::Owner),
                    DecisionKind::Approve,
                    None,
                    now,
                )
                .await
        }));
    }
    let mut approved = 0;
    for h in handles {
        match h.await.expect("task") {
            Ok((r, outcome)) => {
                assert_eq!(outcome, DecisionOutcome::Approved);
                assert_eq!(r.status, ApprovalStatus::Approved);
                approved += 1;
            }
            Err(e) => assert_eq!(e.kind(), PortErrorKind::Conflict, "{e}"),
        }
    }
    assert_eq!(approved, 1);
    let stored = fx.approvals.get(&req.id).await.unwrap();
    assert_eq!(stored.status, ApprovalStatus::Approved);
    assert_eq!(stored.decisions.len(), 1, "exactly one vote was recorded");
}

/// Once resolved, a request cannot be decided again, in either direction.
pub async fn a_second_decision_conflicts(fx: Fixture) {
    let now = fx.clock.now();
    let s = SessionId::new();
    let a = pending(&fx, s, ApprovalRule::AnyApprover, Duration::minutes(10)).await;
    fx.approvals
        .decide(
            &a.id,
            approver(AccessLevel::Owner),
            DecisionKind::Approve,
            None,
            now,
        )
        .await
        .unwrap();
    let err = fx
        .approvals
        .decide(
            &a.id,
            approver(AccessLevel::Owner),
            DecisionKind::Reject,
            None,
            now,
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);
    assert_eq!(
        fx.approvals.get(&a.id).await.unwrap().status,
        ApprovalStatus::Approved
    );

    let b = pending(&fx, s, ApprovalRule::AnyApprover, Duration::minutes(10)).await;
    let (r, outcome) = fx
        .approvals
        .decide(
            &b.id,
            approver(AccessLevel::Approver),
            DecisionKind::Reject,
            Some("too risky".into()),
            now,
        )
        .await
        .unwrap();
    assert_eq!(outcome, DecisionOutcome::Rejected);
    assert_eq!(r.decisions[0].reason.as_deref(), Some("too risky"));
    let err = fx
        .approvals
        .decide(
            &b.id,
            approver(AccessLevel::Owner),
            DecisionKind::Approve,
            None,
            now,
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);
    assert_eq!(
        fx.approvals.get(&b.id).await.unwrap().status,
        ApprovalStatus::Rejected
    );

    assert_eq!(
        fx.approvals
            .decide(
                &craft_domain::ids::ApprovalId::new(),
                approver(AccessLevel::Owner),
                DecisionKind::Approve,
                None,
                now
            )
            .await
            .unwrap_err()
            .kind(),
        PortErrorKind::NotFound
    );
}

/// A decision at or after the deadline resolves the request to `Expired`; the
/// vote is discarded and no later call can make it `Approved`.
pub async fn expired_approvals_are_never_approved(fx: Fixture) {
    let s = SessionId::new();
    let late = pending(&fx, s, ApprovalRule::AnyApprover, Duration::minutes(10)).await;
    let swept = pending(&fx, s, ApprovalRule::AnyApprover, Duration::minutes(5)).await;
    let alive = pending(&fx, s, ApprovalRule::AnyApprover, Duration::hours(2)).await;

    // Exactly at the deadline counts as expired.
    fx.clock.advance(Duration::minutes(10));
    let now = fx.clock.now();
    let (r, outcome) = fx
        .approvals
        .decide(
            &late.id,
            approver(AccessLevel::Owner),
            DecisionKind::Approve,
            None,
            now,
        )
        .await
        .unwrap();
    assert_eq!(outcome, DecisionOutcome::Expired);
    assert_eq!(r.status, ApprovalStatus::Expired);
    assert!(r.decisions.is_empty(), "the late vote is not recorded");

    // Later attempts conflict; the state never becomes approved.
    for kind in [DecisionKind::Approve, DecisionKind::Reject] {
        let err = fx
            .approvals
            .decide(&late.id, approver(AccessLevel::Owner), kind, None, now)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), PortErrorKind::Conflict);
    }
    assert_eq!(
        fx.approvals.get(&late.id).await.unwrap().status,
        ApprovalStatus::Expired
    );

    // The sweeper expires what was never decided, once, and only what is due.
    let expired = fx.approvals.expire_due(now).await.unwrap();
    assert_eq!(
        expired.iter().map(|a| a.id).collect::<Vec<_>>(),
        vec![swept.id]
    );
    assert!(
        fx.approvals.expire_due(now).await.unwrap().is_empty(),
        "idempotent"
    );
    assert_eq!(
        fx.approvals.get(&alive.id).await.unwrap().status,
        ApprovalStatus::Pending
    );
    let err = fx
        .approvals
        .decide(
            &swept.id,
            approver(AccessLevel::Owner),
            DecisionKind::Approve,
            None,
            now,
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);
    assert_eq!(
        fx.approvals.get(&swept.id).await.unwrap().status,
        ApprovalStatus::Expired
    );
}

/// Observers cannot decide; the request stays pending and untouched.
pub async fn unauthorized_decisions_change_nothing(fx: Fixture) {
    let now = fx.clock.now();
    let a = pending(
        &fx,
        SessionId::new(),
        ApprovalRule::OwnerOnly,
        Duration::minutes(10),
    )
    .await;
    for level in [
        AccessLevel::Observer,
        AccessLevel::Editor,
        AccessLevel::Approver,
    ] {
        let err = fx
            .approvals
            .decide(&a.id, approver(level), DecisionKind::Approve, None, now)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), PortErrorKind::Constraint, "{level:?}: {err}");
    }
    let stored = fx.approvals.get(&a.id).await.unwrap();
    assert_eq!(stored.status, ApprovalStatus::Pending);
    assert!(stored.decisions.is_empty());
    fx.approvals
        .decide(
            &a.id,
            approver(AccessLevel::Owner),
            DecisionKind::Approve,
            None,
            now,
        )
        .await
        .unwrap();
}

/// `MultipleRequired` counts distinct approvers.
pub async fn multiple_approvers_need_distinct_votes(fx: Fixture) {
    let now = fx.clock.now();
    let a = pending(
        &fx,
        SessionId::new(),
        ApprovalRule::MultipleRequired { required: 2 },
        Duration::minutes(10),
    )
    .await;
    let first = approver(AccessLevel::Owner);
    let (_, o) = fx
        .approvals
        .decide(&a.id, first, DecisionKind::Approve, None, now)
        .await
        .unwrap();
    assert_eq!(
        o,
        DecisionOutcome::StillPending {
            approvals: 1,
            required: 2
        }
    );
    let err = fx
        .approvals
        .decide(&a.id, first, DecisionKind::Approve, None, now)
        .await
        .unwrap_err();
    assert_eq!(
        err.kind(),
        PortErrorKind::Conflict,
        "same user twice: {err}"
    );
    assert_eq!(
        fx.approvals.get(&a.id).await.unwrap().status,
        ApprovalStatus::Pending
    );
    let (r, o) = fx
        .approvals
        .decide(
            &a.id,
            approver(AccessLevel::Approver),
            DecisionKind::Approve,
            None,
            now,
        )
        .await
        .unwrap();
    assert_eq!(o, DecisionOutcome::Approved);
    assert_eq!(r.decisions.len(), 2);
}

/// Cancelled requests are closed; listings reflect status.
pub async fn cancel_and_listing(fx: Fixture) {
    let now = fx.clock.now();
    let s = SessionId::new();
    let a = pending(&fx, s, ApprovalRule::AnyApprover, Duration::minutes(10)).await;
    let b = pending(&fx, s, ApprovalRule::AnyApprover, Duration::minutes(10)).await;
    assert_eq!(fx.approvals.list_pending(&s).await.unwrap().len(), 2);
    let c = fx.approvals.cancel(&a.id, now).await.unwrap();
    assert_eq!(c.status, ApprovalStatus::Cancelled);
    assert_eq!(
        fx.approvals
            .decide(
                &a.id,
                approver(AccessLevel::Owner),
                DecisionKind::Approve,
                None,
                now
            )
            .await
            .unwrap_err()
            .kind(),
        PortErrorKind::Conflict
    );
    assert_eq!(
        fx.approvals.cancel(&a.id, now).await.unwrap_err().kind(),
        PortErrorKind::Conflict
    );
    let pend = fx.approvals.list_pending(&s).await.unwrap();
    assert_eq!(pend.iter().map(|x| x.id).collect::<Vec<_>>(), vec![b.id]);
    assert_eq!(fx.approvals.list_by_session(&s).await.unwrap().len(), 2);
}
