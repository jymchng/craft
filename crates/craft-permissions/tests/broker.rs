//! Broker behaviour: authorize, approval lifecycle, concurrency, expiry,
//! recovery, grants, audit.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use chrono::Duration as ChronoDuration;
use common::*;
use craft_domain::authz::AccessLevel;
use craft_domain::clock::Clock;
use craft_domain::entities::{
    ApprovalRule, DecisionKind, DecisionOutcome, PermissionCategory as Cat, PolicyEffect,
    PolicyScope, RiskLevel,
};
use craft_domain::errors::ConflictError;
use craft_domain::ids::{ApprovalId, ProjectId, SessionId};
use craft_domain::state::ApprovalStatus;
use craft_permissions::matcher::PatternKind;
use craft_permissions::{
    ApprovalSink, ApprovalVerdict, AuditKind, Authorization, BrokerConfig, DenialCause, GrantError,
    GrantLimits, GrantScope, GrantSpec, PermissionBroker, PermissionError, PermissionRequest,
    PermitError, PermitSource, RequestScope,
};
use tokio::sync::Barrier;
use tokio_util::sync::CancellationToken;

fn allow_shell(pattern: &str) -> craft_permissions::PolicyRule {
    pat_rule(
        PolicyScope::Global,
        Cat::ShellExecution,
        PolicyEffect::Allow,
        PatternKind::Command,
        pattern,
    )
}

fn deny_shell(pattern: &str) -> craft_permissions::PolicyRule {
    pat_rule(
        PolicyScope::Global,
        Cat::ShellExecution,
        PolicyEffect::Deny,
        PatternKind::Command,
        pattern,
    )
}

async fn pending(
    h: &Harness,
    req: PermissionRequest,
    ctx: &craft_permissions::AuthContext,
) -> ApprovalId {
    match h.broker.authorize(req, ctx).await.unwrap() {
        Authorization::Pending { approval_id, .. } => approval_id,
        other => panic!("expected Pending, got {other:?}"),
    }
}

fn assert_conflict(r: Result<craft_permissions::Resolution, PermissionError>) {
    assert!(
        matches!(r, Err(PermissionError::Conflict(_))),
        "expected conflict, got {r:?}"
    );
}

// ---------------------------------------------------------------- authorize

#[tokio::test]
async fn allow_yields_a_permit_bound_to_the_request() {
    let h = harness(vec![allow_shell("git status *")]);
    let s = scope();
    let req = shell(&s, "git status -s");
    let auth = h.broker.authorize(req.clone(), &ctx()).await.unwrap();
    let Authorization::Granted { evaluation, permit } = auth else {
        panic!("expected Granted");
    };
    assert_eq!(evaluation.matched_policy_ids.len(), 1);
    assert!(matches!(permit.source(), PermitSource::Policy(ids) if ids.len() == 1));
    permit.validate(&req, h.clock.now()).unwrap();

    // The permit is not a blank cheque.
    assert_eq!(
        permit.validate(&shell(&s, "git status -s; rm -rf /"), h.clock.now()),
        Err(PermitError::TargetMismatch)
    );
    assert_eq!(
        permit.validate(&shell(&scope(), "git status -s"), h.clock.now()),
        Err(PermitError::SessionMismatch)
    );
    let mut other_cat = req.clone();
    other_cat.category = Cat::NetworkAccess;
    assert_eq!(
        permit.validate(&other_cat, h.clock.now()),
        Err(PermitError::CategoryMismatch)
    );
    let mut other_tool = req.clone();
    other_tool.tool_id = None;
    assert_eq!(
        permit.validate(&other_tool, h.clock.now()),
        Err(PermitError::ToolMismatch)
    );
    let late = h.clock.now() + ChronoDuration::minutes(5);
    assert!(matches!(
        permit.validate(&req, late),
        Err(PermitError::Expired(_))
    ));
}

#[tokio::test]
async fn permit_never_outlives_the_allowing_policy() {
    let mut rule = allow_shell("make");
    rule.policy.expires_at = Some(now() + ChronoDuration::seconds(30));
    let h = harness(vec![rule]);
    let s = scope();
    let req = shell(&s, "make");
    let Authorization::Granted { permit, .. } =
        h.broker.authorize(req.clone(), &ctx()).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(permit.valid_until(), now() + ChronoDuration::seconds(30));
    assert!(
        permit
            .validate(&req, now() + ChronoDuration::seconds(29))
            .is_ok()
    );
    assert!(
        permit
            .validate(&req, now() + ChronoDuration::seconds(30))
            .is_err()
    );
}

#[tokio::test]
async fn deny_yields_no_permit_and_creates_no_approval() {
    let h = harness(vec![deny_shell("rm *"), allow_shell("*")]);
    let s = scope();
    let auth = h
        .broker
        .authorize(shell(&s, "ls; rm -rf /"), &ctx())
        .await
        .unwrap();
    match auth {
        Authorization::Denied { evaluation, cause } => {
            assert_eq!(cause, DenialCause::Policy);
            assert_eq!(evaluation.decision, craft_permissions::Decision::Deny);
        }
        other => panic!("expected Denied, got {other:?}"),
    }
    assert!(
        h.sink.snapshot().is_empty(),
        "a denial must not ask a human"
    );
}

#[tokio::test]
async fn ask_creates_a_complete_pending_approval() {
    let h = harness(vec![]);
    let s = scope();
    let mut c = ctx_with_execution();
    c.approval_rule = ApprovalRule::OwnerOnly;
    let req = shell(&s, "cargo publish\nrm -rf /").with_description("Publish\tthe crate\u{7}");
    let Authorization::Pending {
        approval_id,
        request,
    } = h.broker.authorize(req, &c).await.unwrap()
    else {
        panic!("expected Pending")
    };
    assert_eq!(request.id, approval_id);
    assert_eq!(request.status, ApprovalStatus::Pending);
    assert_eq!(request.session_id, s.session_id);
    assert_eq!(request.turn_id, c.turn_id);
    assert_eq!(request.runtime_id, c.runtime_id);
    assert_eq!(request.tool_execution_id, c.tool_execution_id);
    assert_eq!(request.requesting_agent, c.requesting_agent);
    assert_eq!(request.requested_permissions, vec![Cat::ShellExecution]);
    assert_eq!(request.rule, ApprovalRule::OwnerOnly);
    assert!(request.risk_level >= RiskLevel::High);
    assert_eq!(request.expires_at, h.clock.now() + c.approval_ttl);
    assert!(!request.action_description.chars().any(char::is_control));
    assert!(!request.request_payload_summary.is_empty());
    let stored = h.sink.get(approval_id).await.unwrap().unwrap();
    assert_eq!(stored.request, request);
    assert_eq!(stored.subject.category, Cat::ShellExecution);
}

#[tokio::test]
async fn store_failure_fails_closed() {
    let h = harness(vec![allow_shell("*")]);
    h.policies.set_failing(true);
    let r = h.broker.authorize(shell(&scope(), "ls"), &ctx()).await;
    assert!(matches!(r, Err(PermissionError::Policy(_))), "{r:?}");
}

#[tokio::test]
async fn an_allow_that_cannot_be_audited_is_not_granted() {
    let h = harness(vec![allow_shell("ls")]);
    h.audit.set_failing(true);
    let r = h.broker.authorize(shell(&scope(), "ls"), &ctx()).await;
    assert!(matches!(r, Err(PermissionError::Audit(_))), "{r:?}");
    // Denials do not depend on the audit trail being writable.
    let h = harness(vec![deny_shell("ls")]);
    h.audit.set_failing(true);
    let r = h
        .broker
        .authorize(shell(&scope(), "ls"), &ctx())
        .await
        .unwrap();
    assert!(matches!(r, Authorization::Denied { .. }));
}

// ------------------------------------------------------ approval resolution

#[tokio::test]
async fn approve_then_wait_resumes_with_a_permit() {
    let h = harness(vec![]);
    let s = scope();
    let req = shell(&s, "cargo publish");
    let id = pending(&h, req.clone(), &ctx()).await;

    let res = h
        .broker
        .resolve(
            id,
            approver(AccessLevel::Owner),
            ApprovalVerdict::approve(),
            h.clock.now(),
        )
        .await
        .unwrap();
    assert_eq!(res.outcome, DecisionOutcome::Approved);
    assert!(!res.replayed);

    let resolved = h
        .broker
        .wait_for_resolution(id, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(resolved.status, ApprovalStatus::Approved);
    let Authorization::Granted { permit, evaluation } = resolved.into_authorization() else {
        panic!("approved must be granted")
    };
    assert!(matches!(permit.source(), PermitSource::Approval(a) if *a == id));
    assert_eq!(
        evaluation.reason_kind,
        craft_permissions::ReasonKind::ApprovalGranted
    );
    permit.validate(&req, h.clock.now()).unwrap();
    assert!(
        permit
            .validate(&shell(&s, "cargo publish --allow-dirty"), h.clock.now())
            .is_err()
    );
}

#[tokio::test]
async fn reject_never_yields_a_permit() {
    let h = harness(vec![]);
    let id = pending(&h, shell(&scope(), "rm -rf target"), &ctx()).await;
    let res = h
        .broker
        .resolve(
            id,
            approver(AccessLevel::Approver),
            ApprovalVerdict::reject("no"),
            h.clock.now(),
        )
        .await
        .unwrap();
    assert_eq!(res.outcome, DecisionOutcome::Rejected);
    let resolved = h
        .broker
        .wait_for_resolution(id, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(resolved.status, ApprovalStatus::Rejected);
    assert!(matches!(
        resolved.authorization(),
        Authorization::Denied { cause: DenialCause::ApprovalRejected(a), .. } if *a == id
    ));
    // A late approval cannot flip a rejection.
    assert_conflict(
        h.broker
            .resolve(
                id,
                approver(AccessLevel::Owner),
                ApprovalVerdict::approve(),
                h.clock.now(),
            )
            .await,
    );
}

#[tokio::test]
async fn remote_approval_resumes_a_waiting_runtime_without_polling() {
    // Poll interval of a minute: the waiter can only finish promptly through
    // the in-process notification.
    let h = harness_with(
        vec![],
        BrokerConfig {
            poll_interval: Duration::from_secs(60),
            ..BrokerConfig::default()
        },
    );
    let s = scope();
    let req = shell(&s, "make deploy");
    let id = pending(&h, req.clone(), &ctx()).await;
    let cancel = CancellationToken::new();
    let waiter = {
        let broker = h.broker.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move { broker.wait_for_resolution(id, &cancel).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!waiter.is_finished());
    // A different client, with no connection to the runtime, approves.
    h.broker
        .resolve(
            id,
            approver(AccessLevel::Approver),
            ApprovalVerdict::approve(),
            h.clock.now(),
        )
        .await
        .unwrap();
    let resolved = tokio::time::timeout(Duration::from_secs(5), waiter)
        .await
        .expect("waiter must wake")
        .unwrap()
        .unwrap();
    assert!(matches!(
        resolved.authorization(),
        Authorization::Granted { .. }
    ));
}

#[tokio::test]
async fn wait_notices_decisions_made_behind_the_brokers_back() {
    // Decision applied directly on the sink (another process): polling picks it up.
    let h = harness(vec![]);
    let id = pending(&h, shell(&scope(), "make"), &ctx()).await;
    let cancel = CancellationToken::new();
    let waiter = {
        let broker = h.broker.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move { broker.wait_for_resolution(id, &cancel).await })
    };
    tokio::time::sleep(Duration::from_millis(30)).await;
    let a = approver(AccessLevel::Owner);
    h.sink
        .decide_atomic(
            id,
            craft_permissions::DecisionRequest {
                approver: a,
                kind: DecisionKind::Approve,
                reason: None,
                now: h.clock.now(),
            },
            ApprovalStatus::Pending,
        )
        .await
        .unwrap();
    let resolved = tokio::time::timeout(Duration::from_secs(5), waiter)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(resolved.status, ApprovalStatus::Approved);
}

#[tokio::test]
async fn cancelling_a_waiter_leaves_the_approval_pending() {
    let h = harness(vec![]);
    let id = pending(&h, shell(&scope(), "make"), &ctx()).await;
    let cancel = CancellationToken::new();
    let waiter = {
        let broker = h.broker.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move { broker.wait_for_resolution(id, &cancel).await })
    };
    tokio::time::sleep(Duration::from_millis(30)).await;
    cancel.cancel();
    let r = tokio::time::timeout(Duration::from_secs(5), waiter)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(r, Err(PermissionError::WaitCancelled)));
    let rec = h.sink.get(id).await.unwrap().unwrap();
    assert_eq!(rec.request.status, ApprovalStatus::Pending);
    // Already-cancelled token returns promptly, too.
    let r = h.broker.wait_for_resolution(id, &cancel).await;
    assert!(matches!(r, Err(PermissionError::WaitCancelled)));
}

#[tokio::test]
async fn wait_on_unknown_approval_is_not_found() {
    let h = harness(vec![]);
    let r = h
        .broker
        .wait_for_resolution(ApprovalId::new(), &CancellationToken::new())
        .await;
    assert!(matches!(r, Err(PermissionError::NotFound(_))));
}

#[tokio::test]
async fn cancelling_an_approval_denies_waiters() {
    let h = harness(vec![]);
    let id = pending(&h, shell(&scope(), "make"), &ctx()).await;
    let cancelled = h.broker.cancel(id, h.clock.now()).await.unwrap().unwrap();
    assert_eq!(cancelled.request.status, ApprovalStatus::Cancelled);
    assert!(h.broker.cancel(id, h.clock.now()).await.unwrap().is_none());
    let resolved = h
        .broker
        .wait_for_resolution(id, &CancellationToken::new())
        .await
        .unwrap();
    assert!(matches!(
        resolved.authorization(),
        Authorization::Denied {
            cause: DenialCause::ApprovalCancelled(_),
            ..
        }
    ));
    assert_conflict(
        h.broker
            .resolve(
                id,
                approver(AccessLevel::Owner),
                ApprovalVerdict::approve(),
                h.clock.now(),
            )
            .await,
    );
}

// ---------------------------------------------------------- authorization

#[tokio::test]
async fn observers_and_editors_cannot_approve() {
    let h = harness(vec![]);
    let id = pending(&h, shell(&scope(), "make"), &ctx()).await;
    for level in [AccessLevel::Observer, AccessLevel::Editor] {
        let r = h
            .broker
            .resolve(
                id,
                approver(level),
                ApprovalVerdict::approve(),
                h.clock.now(),
            )
            .await;
        assert!(
            matches!(r, Err(PermissionError::Unauthorized(_))),
            "{level:?}: {r:?}"
        );
    }
    let rec = h.sink.get(id).await.unwrap().unwrap();
    assert_eq!(rec.request.status, ApprovalStatus::Pending);
    assert!(rec.request.decisions.is_empty());
    // Refusals are audited.
    let refused = h
        .audit
        .records()
        .into_iter()
        .filter(|r| r.kind == AuditKind::ApprovalDecisionRefused)
        .count();
    assert_eq!(refused, 2);
}

#[tokio::test]
async fn owner_only_rule() {
    let h = harness(vec![]);
    let id = pending(
        &h,
        shell(&scope(), "make"),
        &ctx_with_rule(ApprovalRule::OwnerOnly),
    )
    .await;
    let r = h
        .broker
        .resolve(
            id,
            approver(AccessLevel::Approver),
            ApprovalVerdict::approve(),
            h.clock.now(),
        )
        .await;
    assert!(matches!(r, Err(PermissionError::Unauthorized(_))), "{r:?}");
    let ok = h
        .broker
        .resolve(
            id,
            approver(AccessLevel::Owner),
            ApprovalVerdict::approve(),
            h.clock.now(),
        )
        .await
        .unwrap();
    assert_eq!(ok.outcome, DecisionOutcome::Approved);
}

#[tokio::test]
async fn designated_approver_rule() {
    let h = harness(vec![]);
    let chosen = approver(AccessLevel::Approver);
    let rule = ApprovalRule::Designated {
        approvers: vec![chosen.user_id],
    };
    let id = pending(&h, shell(&scope(), "make"), &ctx_with_rule(rule)).await;
    for level in [AccessLevel::Owner, AccessLevel::Approver] {
        let r = h
            .broker
            .resolve(
                id,
                approver(level),
                ApprovalVerdict::approve(),
                h.clock.now(),
            )
            .await;
        assert!(
            matches!(r, Err(PermissionError::Unauthorized(_))),
            "{level:?}"
        );
    }
    let ok = h
        .broker
        .resolve(id, chosen, ApprovalVerdict::approve(), h.clock.now())
        .await
        .unwrap();
    assert_eq!(ok.outcome, DecisionOutcome::Approved);
}

#[tokio::test]
async fn n_of_m_requires_distinct_approvers() {
    let h = harness(vec![]);
    let id = pending(
        &h,
        shell(&scope(), "make"),
        &ctx_with_rule(ApprovalRule::MultipleRequired { required: 3 }),
    )
    .await;
    let (a, b, c) = (
        approver(AccessLevel::Approver),
        approver(AccessLevel::Owner),
        approver(AccessLevel::Approver),
    );
    let r1 = h
        .broker
        .resolve(id, a, ApprovalVerdict::approve(), h.clock.now())
        .await
        .unwrap();
    assert_eq!(
        r1.outcome,
        DecisionOutcome::StillPending {
            approvals: 1,
            required: 3
        }
    );
    // The same approver again is idempotent and does not count twice.
    let again = h
        .broker
        .resolve(id, a, ApprovalVerdict::approve(), h.clock.now())
        .await
        .unwrap();
    assert!(again.replayed);
    assert_eq!(
        again.outcome,
        DecisionOutcome::StillPending {
            approvals: 1,
            required: 3
        }
    );
    // ... but cannot change their mind.
    assert_conflict(
        h.broker
            .resolve(id, a, ApprovalVerdict::reject("x"), h.clock.now())
            .await,
    );
    let r2 = h
        .broker
        .resolve(id, b, ApprovalVerdict::approve(), h.clock.now())
        .await
        .unwrap();
    assert_eq!(
        r2.outcome,
        DecisionOutcome::StillPending {
            approvals: 2,
            required: 3
        }
    );
    let r3 = h
        .broker
        .resolve(id, c, ApprovalVerdict::approve(), h.clock.now())
        .await
        .unwrap();
    assert_eq!(r3.outcome, DecisionOutcome::Approved);
}

#[tokio::test]
async fn n_of_m_single_reject_is_a_veto() {
    let h = harness(vec![]);
    let id = pending(
        &h,
        shell(&scope(), "make"),
        &ctx_with_rule(ApprovalRule::MultipleRequired { required: 3 }),
    )
    .await;
    for _ in 0..2 {
        h.broker
            .resolve(
                id,
                approver(AccessLevel::Approver),
                ApprovalVerdict::approve(),
                h.clock.now(),
            )
            .await
            .unwrap();
    }
    let veto = h
        .broker
        .resolve(
            id,
            approver(AccessLevel::Approver),
            ApprovalVerdict::reject("unsafe"),
            h.clock.now(),
        )
        .await
        .unwrap();
    assert_eq!(veto.outcome, DecisionOutcome::Rejected);
    // The third approval can no longer be applied.
    assert_conflict(
        h.broker
            .resolve(
                id,
                approver(AccessLevel::Approver),
                ApprovalVerdict::approve(),
                h.clock.now(),
            )
            .await,
    );
    let resolved = h
        .broker
        .wait_for_resolution(id, &CancellationToken::new())
        .await
        .unwrap();
    assert!(matches!(
        resolved.authorization(),
        Authorization::Denied { .. }
    ));
}

// ----------------------------------------------------------- concurrency

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn thirty_two_concurrent_conflicting_resolvers_exactly_one_wins() {
    for round in 0..20 {
        let h = harness(vec![]);
        let id = pending(&h, shell(&scope(), "make"), &ctx()).await;
        let barrier = Arc::new(Barrier::new(32));
        let now = h.clock.now();
        let mut tasks = Vec::new();
        for i in 0..32 {
            let broker = h.broker.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                let verdict = if i % 2 == 0 {
                    ApprovalVerdict::approve()
                } else {
                    ApprovalVerdict::reject("no")
                };
                barrier.wait().await;
                broker
                    .resolve(id, approver(AccessLevel::Approver), verdict, now)
                    .await
            }));
        }
        let mut winners = 0;
        let mut conflicts = 0;
        for t in tasks {
            match t.await.unwrap() {
                Ok(r) => {
                    assert!(!r.replayed, "distinct approvers never replay");
                    winners += 1;
                }
                Err(PermissionError::Conflict(ConflictError::AlreadyInState { .. })) => {
                    conflicts += 1
                }
                Err(other) => panic!("round {round}: unexpected {other:?}"),
            }
        }
        assert_eq!(winners, 1, "round {round}");
        assert_eq!(conflicts, 31, "round {round}");
        let rec = h.sink.get(id).await.unwrap().unwrap();
        assert_eq!(
            rec.request.decisions.len(),
            1,
            "exactly one decision persisted"
        );
        assert!(rec.request.status.is_resolved());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn thirty_two_concurrent_duplicates_from_one_approver_apply_once() {
    let h = harness(vec![]);
    let id = pending(&h, shell(&scope(), "make"), &ctx()).await;
    let a = approver(AccessLevel::Owner);
    let barrier = Arc::new(Barrier::new(32));
    let now = h.clock.now();
    let mut tasks = Vec::new();
    for _ in 0..32 {
        let broker = h.broker.clone();
        let barrier = barrier.clone();
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            broker.resolve(id, a, ApprovalVerdict::approve(), now).await
        }));
    }
    let mut applied = 0;
    for t in tasks {
        let r = t.await.unwrap().unwrap();
        assert_eq!(r.outcome, DecisionOutcome::Approved);
        if !r.replayed {
            applied += 1;
        }
    }
    assert_eq!(applied, 1);
    assert_eq!(
        h.sink
            .get(id)
            .await
            .unwrap()
            .unwrap()
            .request
            .decisions
            .len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_n_of_m_resolution_reaches_exactly_the_threshold() {
    let h = harness(vec![]);
    let id = pending(
        &h,
        shell(&scope(), "make"),
        &ctx_with_rule(ApprovalRule::MultipleRequired { required: 5 }),
    )
    .await;
    let barrier = Arc::new(Barrier::new(16));
    let now = h.clock.now();
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let broker = h.broker.clone();
        let barrier = barrier.clone();
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            broker
                .resolve(
                    id,
                    approver(AccessLevel::Approver),
                    ApprovalVerdict::approve(),
                    now,
                )
                .await
        }));
    }
    let mut approved = 0;
    let mut pending_n = 0;
    let mut conflicts = 0;
    for t in tasks {
        match t.await.unwrap() {
            Ok(r) if r.outcome == DecisionOutcome::Approved => approved += 1,
            Ok(_) => pending_n += 1,
            Err(PermissionError::Conflict(_)) => conflicts += 1,
            Err(e) => panic!("{e:?}"),
        }
    }
    assert_eq!(approved, 1, "the fifth approval resolves exactly once");
    assert_eq!(pending_n, 4);
    assert_eq!(conflicts, 11);
    assert_eq!(
        h.sink
            .get(id)
            .await
            .unwrap()
            .unwrap()
            .request
            .approval_count(),
        5
    );
}

// ------------------------------------------------------------------- expiry

#[tokio::test]
async fn decision_at_exact_expiry_is_expired_never_approved() {
    let h = harness(vec![]);
    let c = ctx();
    let id = pending(&h, shell(&scope(), "make"), &c).await;
    let expires = h.sink.get(id).await.unwrap().unwrap().request.expires_at;
    assert_eq!(expires, now() + c.approval_ttl);

    // One nanosecond before the deadline the approval still works for others.
    let just_before = expires - ChronoDuration::nanoseconds(1);
    let id2 = pending(&h, shell(&scope(), "make2"), &c).await;
    let ok = h
        .broker
        .resolve(
            id2,
            approver(AccessLevel::Owner),
            ApprovalVerdict::approve(),
            just_before,
        )
        .await
        .unwrap();
    assert_eq!(ok.outcome, DecisionOutcome::Approved);

    // At the deadline: Expired.
    let res = h
        .broker
        .resolve(
            id,
            approver(AccessLevel::Owner),
            ApprovalVerdict::approve(),
            expires,
        )
        .await
        .unwrap();
    assert_eq!(res.outcome, DecisionOutcome::Expired);
    assert_eq!(res.record.request.status, ApprovalStatus::Expired);
    // Later attempts also see Expired, and nothing is ever approved.
    let late = h
        .broker
        .resolve(
            id,
            approver(AccessLevel::Owner),
            ApprovalVerdict::approve(),
            expires + ChronoDuration::hours(1),
        )
        .await
        .unwrap();
    assert_eq!(late.outcome, DecisionOutcome::Expired);
    let rec = h.sink.get(id).await.unwrap().unwrap();
    assert_eq!(rec.request.status, ApprovalStatus::Expired);
    assert_eq!(rec.request.approval_count(), 0);
    let resolved = h
        .broker
        .wait_for_resolution(id, &CancellationToken::new())
        .await
        .unwrap();
    assert!(matches!(
        resolved.authorization(),
        Authorization::Denied {
            cause: DenialCause::ApprovalExpired(_),
            ..
        }
    ));
}

#[tokio::test]
async fn expire_due_sweeps_only_due_approvals_and_is_idempotent() {
    let h = harness(vec![]);
    let mut short = ctx();
    short.approval_ttl = ChronoDuration::minutes(1);
    let mut long = ctx();
    long.approval_ttl = ChronoDuration::minutes(30);
    let a = pending(&h, shell(&scope(), "a"), &short).await;
    let b = pending(&h, shell(&scope(), "b"), &long).await;
    h.clock.advance(ChronoDuration::minutes(1));
    let expired = h.broker.expire_due(h.clock.now()).await.unwrap();
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].request.id, a);
    assert!(h.broker.expire_due(h.clock.now()).await.unwrap().is_empty());
    assert_eq!(
        h.sink.get(b).await.unwrap().unwrap().request.status,
        ApprovalStatus::Pending
    );
    assert!(
        h.audit
            .records()
            .iter()
            .any(|r| r.kind == AuditKind::ApprovalExpired)
    );
}

#[tokio::test]
async fn a_waiter_expires_an_abandoned_approval_itself() {
    let h = harness(vec![]);
    let mut c = ctx();
    c.approval_ttl = ChronoDuration::seconds(30);
    let id = pending(&h, shell(&scope(), "make"), &c).await;
    let waiter = {
        let broker = h.broker.clone();
        tokio::spawn(async move {
            broker
                .wait_for_resolution(id, &CancellationToken::new())
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!waiter.is_finished());
    h.clock.advance(ChronoDuration::seconds(30));
    let resolved = tokio::time::timeout(Duration::from_secs(5), waiter)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(resolved.status, ApprovalStatus::Expired);
    assert!(matches!(
        resolved.authorization(),
        Authorization::Denied {
            cause: DenialCause::ApprovalExpired(_),
            ..
        }
    ));
}

// ---------------------------------------------------------------- recovery

#[tokio::test]
async fn pending_and_approved_approvals_survive_a_restart() {
    // "Restart": a second broker over the same durable sink and policy store.
    let h = harness(vec![]);
    let s = scope();
    let req = shell(&s, "make deploy");
    let c = ctx_with_execution();
    let id = pending(&h, req.clone(), &c).await;

    let restarted = Arc::new(PermissionBroker::new(
        h.sink.clone(),
        h.policies.clone(),
        h.audit.clone(),
        h.clock.clone(),
        redactor(),
        BrokerConfig::default(),
    ));
    // AC-009: still pending, and re-asking re-uses it instead of duplicating.
    match restarted.authorize(req.clone(), &c).await.unwrap() {
        Authorization::Pending { approval_id, .. } => assert_eq!(approval_id, id),
        other => panic!("{other:?}"),
    }
    assert_eq!(h.sink.snapshot().len(), 1);

    // AC-010: approval arrives; the (restarted) runtime resumes from it.
    restarted
        .resolve(
            id,
            approver(AccessLevel::Approver),
            ApprovalVerdict::approve(),
            h.clock.now(),
        )
        .await
        .unwrap();
    match restarted.authorize(req.clone(), &c).await.unwrap() {
        Authorization::Granted { permit, .. } => {
            assert!(matches!(permit.source(), PermitSource::Approval(a) if *a == id));
            permit.validate(&req, h.clock.now()).unwrap();
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(h.sink.snapshot().len(), 1, "no second approval");
}

#[tokio::test]
async fn an_approval_does_not_carry_over_to_a_different_request() {
    let h = harness(vec![]);
    let s = scope();
    let c = ctx_with_execution();
    let id = pending(&h, shell(&s, "ls"), &c).await;
    h.broker
        .resolve(
            id,
            approver(AccessLevel::Owner),
            ApprovalVerdict::approve(),
            h.clock.now(),
        )
        .await
        .unwrap();
    // Same tool execution id, different command: must ask again.
    let r = h.broker.authorize(shell(&s, "rm -rf /"), &c).await.unwrap();
    match r {
        Authorization::Pending { approval_id, .. } => assert_ne!(approval_id, id),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn rejected_stays_rejected_expired_and_cancelled_ask_again() {
    let h = harness(vec![]);
    let s = scope();
    let req = shell(&s, "make");
    // Rejected: the retry is denied without asking again.
    let c = ctx_with_execution();
    let id = pending(&h, req.clone(), &c).await;
    h.broker
        .resolve(
            id,
            approver(AccessLevel::Owner),
            ApprovalVerdict::reject("no"),
            h.clock.now(),
        )
        .await
        .unwrap();
    assert!(matches!(
        h.broker.authorize(req.clone(), &c).await.unwrap(),
        Authorization::Denied {
            cause: DenialCause::ApprovalRejected(_),
            ..
        }
    ));
    // Expired: a new approval is created.
    let c2 = ctx_with_execution();
    let first = pending(&h, req.clone(), &c2).await;
    h.clock.advance(c2.approval_ttl);
    match h.broker.authorize(req.clone(), &c2).await.unwrap() {
        Authorization::Pending {
            approval_id,
            request,
        } => {
            assert_ne!(approval_id, first);
            assert_eq!(request.status, ApprovalStatus::Pending);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        h.sink.get(first).await.unwrap().unwrap().request.status,
        ApprovalStatus::Expired
    );
    // Cancelled: a new approval is created.
    let c3 = ctx_with_execution();
    let third = pending(&h, req.clone(), &c3).await;
    h.broker.cancel(third, h.clock.now()).await.unwrap();
    match h.broker.authorize(req, &c3).await.unwrap() {
        Authorization::Pending { approval_id, .. } => assert_ne!(approval_id, third),
        other => panic!("{other:?}"),
    }
}

// ------------------------------------------------------------------- grants

async fn approve_with(
    h: &Harness,
    req: PermissionRequest,
    c: &craft_permissions::AuthContext,
    grant: GrantSpec,
) -> craft_permissions::Resolution {
    let id = pending(h, req, c).await;
    h.broker
        .resolve(
            id,
            approver(AccessLevel::Owner),
            ApprovalVerdict::approve().with_grant(grant),
            h.clock.now(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn allow_for_session_grants_exactly_that_command_in_that_session() {
    let h = harness(vec![]);
    let s = scope();
    let res = approve_with(
        &h,
        shell(&s, "cargo test"),
        &ctx(),
        GrantSpec::exact(GrantScope::Session),
    )
    .await;
    assert!(res.grant_error.is_none(), "{:?}", res.grant_error);
    assert_eq!(res.granted_policy_ids.len(), 1);

    let again = h
        .broker
        .authorize(shell(&s, "cargo   test"), &ctx())
        .await
        .unwrap();
    assert!(matches!(again, Authorization::Granted { .. }));
    for other in [
        "cargo test --release",
        "cargo test; rm -rf /",
        "cargo build",
    ] {
        let r = h.broker.authorize(shell(&s, other), &ctx()).await.unwrap();
        assert!(matches!(r, Authorization::Pending { .. }), "{other}");
    }
    // Another session of the same project does not inherit a session grant.
    let sibling = RequestScope {
        session_id: SessionId::new(),
        ..s.clone()
    };
    let r = h
        .broker
        .authorize(shell(&sibling, "cargo test"), &ctx())
        .await
        .unwrap();
    assert!(matches!(r, Authorization::Pending { .. }));
    // Audit has the grant.
    assert!(
        h.audit
            .records()
            .iter()
            .any(|r| r.kind == AuditKind::GrantCreated)
    );
}

#[tokio::test]
async fn project_and_workspace_grants_reach_sibling_sessions() {
    let h = harness(vec![]);
    let s = scope();
    approve_with(
        &h,
        shell(&s, "make lint"),
        &ctx(),
        GrantSpec::exact(GrantScope::Project),
    )
    .await;
    let sibling = RequestScope {
        session_id: SessionId::new(),
        ..s.clone()
    };
    assert!(matches!(
        h.broker
            .authorize(shell(&sibling, "make lint"), &ctx())
            .await
            .unwrap(),
        Authorization::Granted { .. }
    ));
    let other_project = RequestScope {
        project_id: ProjectId::new(),
        ..sibling.clone()
    };
    assert!(matches!(
        h.broker
            .authorize(shell(&other_project, "make lint"), &ctx())
            .await
            .unwrap(),
        Authorization::Pending { .. }
    ));

    approve_with(
        &h,
        shell(&s, "make fmt"),
        &ctx(),
        GrantSpec::exact(GrantScope::Workspace),
    )
    .await;
    assert!(matches!(
        h.broker
            .authorize(shell(&sibling, "make fmt"), &ctx())
            .await
            .unwrap(),
        Authorization::Granted { .. }
    ));
}

#[tokio::test]
async fn time_limited_grants_expire() {
    let h = harness(vec![]);
    let s = scope();
    let spec = GrantSpec::exact(GrantScope::Session).with_ttl(ChronoDuration::minutes(5));
    approve_with(&h, shell(&s, "cargo test"), &ctx(), spec).await;
    assert!(matches!(
        h.broker
            .authorize(shell(&s, "cargo test"), &ctx())
            .await
            .unwrap(),
        Authorization::Granted { .. }
    ));
    h.clock.advance(ChronoDuration::minutes(5));
    assert!(matches!(
        h.broker
            .authorize(shell(&s, "cargo test"), &ctx())
            .await
            .unwrap(),
        Authorization::Pending { .. }
    ));
}

#[tokio::test]
async fn pattern_grants_must_cover_the_approved_command_and_be_anchored() {
    let h = harness(vec![]);
    let s = scope();
    let ok = approve_with(
        &h,
        shell(&s, "git status -s"),
        &ctx(),
        GrantSpec::pattern(GrantScope::Session, "git status *"),
    )
    .await;
    assert!(ok.grant_error.is_none());
    assert!(matches!(
        h.broker
            .authorize(shell(&s, "git status --short"), &ctx())
            .await
            .unwrap(),
        Authorization::Granted { .. }
    ));
    assert!(matches!(
        h.broker
            .authorize(shell(&s, "git push"), &ctx())
            .await
            .unwrap(),
        Authorization::Pending { .. }
    ));

    let doesnt_cover = approve_with(
        &h,
        shell(&s, "npm test"),
        &ctx(),
        GrantSpec::pattern(GrantScope::Session, "git *"),
    )
    .await;
    assert_eq!(
        doesnt_cover.grant_error,
        Some(GrantError::PatternDoesNotCover)
    );
    let too_broad = approve_with(
        &h,
        shell(&s, "npm test"),
        &ctx(),
        GrantSpec::pattern(GrantScope::Session, "*"),
    )
    .await;
    assert!(matches!(
        too_broad.grant_error,
        Some(GrantError::PatternTooBroad(_))
    ));
    let invalid = approve_with(
        &h,
        shell(&s, "npm test"),
        &ctx(),
        GrantSpec::pattern(GrantScope::Session, "npm test; rm -rf /"),
    )
    .await;
    assert!(matches!(
        invalid.grant_error,
        Some(GrantError::InvalidPattern(_))
    ));
    // The approval itself stands in every refused-grant case, and nothing was added.
    assert_eq!(too_broad.outcome, DecisionOutcome::Approved);
    assert!(matches!(
        h.broker
            .authorize(shell(&s, "npm test"), &ctx())
            .await
            .unwrap(),
        Authorization::Pending { .. }
    ));
}

#[tokio::test]
async fn hazardous_critical_secret_and_multi_approver_requests_cannot_be_granted() {
    let h = harness(vec![]);
    let s = scope();
    // Hazardous command line: could never be auto-allowed.
    let r = approve_with(
        &h,
        shell(&s, "make > log"),
        &ctx(),
        GrantSpec::exact(GrantScope::Session),
    )
    .await;
    assert!(matches!(r.grant_error, Some(GrantError::NotGrantable(_))));
    // Critical risk.
    let cred = PermissionRequest::new(s.clone(), Cat::CredentialAccess)
        .with_tool(craft_domain::names::ToolId::new("secrets.get").unwrap());
    let r = approve_with(&h, cred, &ctx(), GrantSpec::exact(GrantScope::Session)).await;
    assert_eq!(
        r.grant_error,
        Some(GrantError::RiskTooHigh(RiskLevel::Critical))
    );
    // Secret in the command: the raw target is never recorded, so no grant.
    let secret_redactor = fresh_redactor();
    assert!(secret_redactor.register_secret("fake-token-0123456789"));
    let sink = Arc::new(craft_permissions::InMemoryApprovalSink::new());
    let policies = Arc::new(craft_permissions::InMemoryPolicyStore::new());
    let audit = Arc::new(craft_permissions::InMemoryAuditSink::new());
    let broker = PermissionBroker::new(
        sink.clone(),
        policies.clone(),
        audit.clone(),
        h.clock.clone(),
        secret_redactor,
        BrokerConfig::default(),
    );
    let req = shell(&s, "deploy --token fake-token-0123456789");
    let Authorization::Pending { approval_id, .. } = broker.authorize(req, &ctx()).await.unwrap()
    else {
        panic!()
    };
    let stored = serde_json::to_string(&sink.get(approval_id).await.unwrap().unwrap()).unwrap();
    assert!(
        !stored.contains("fake-token-0123456789"),
        "approval record leaked a secret"
    );
    let res = broker
        .resolve(
            approval_id,
            approver(AccessLevel::Owner),
            ApprovalVerdict::approve().with_grant(GrantSpec::exact(GrantScope::Session)),
            h.clock.now(),
        )
        .await
        .unwrap();
    assert!(matches!(res.grant_error, Some(GrantError::NotGrantable(_))));
    assert!(policies.all().is_empty());
    let audit_json = serde_json::to_string(&audit.records()).unwrap();
    assert!(
        !audit_json.contains("fake-token-0123456789"),
        "audit leaked a secret"
    );
    // Multi-approver rules do not mint grants.
    let id = pending(
        &h,
        shell(&s, "make x"),
        &ctx_with_rule(ApprovalRule::MultipleRequired { required: 2 }),
    )
    .await;
    h.broker
        .resolve(
            id,
            approver(AccessLevel::Owner),
            ApprovalVerdict::approve(),
            h.clock.now(),
        )
        .await
        .unwrap();
    let last = h
        .broker
        .resolve(
            id,
            approver(AccessLevel::Owner),
            ApprovalVerdict::approve().with_grant(GrantSpec::exact(GrantScope::Session)),
            h.clock.now(),
        )
        .await
        .unwrap();
    assert!(matches!(
        last.grant_error,
        Some(GrantError::NotGrantable(_))
    ));
}

#[tokio::test]
async fn compound_command_grants_one_exact_rule_per_subcommand() {
    let h = harness(vec![]);
    let s = scope();
    let res = approve_with(
        &h,
        shell(&s, "cd sub && cargo test"),
        &ctx(),
        GrantSpec::exact(GrantScope::Session),
    )
    .await;
    assert_eq!(res.granted_policy_ids.len(), 2);
    assert!(matches!(
        h.broker
            .authorize(shell(&s, "cd sub && cargo test"), &ctx())
            .await
            .unwrap(),
        Authorization::Granted { .. }
    ));
    // The pieces cannot be recombined with something else.
    assert!(matches!(
        h.broker
            .authorize(shell(&s, "cd sub && rm -rf /"), &ctx())
            .await
            .unwrap(),
        Authorization::Pending { .. }
    ));
}

#[tokio::test]
async fn path_and_network_grants() {
    let h = harness(vec![]);
    let s = scope();
    let w = path_req(&s, Cat::FilesystemWrite, "src/lib.rs");
    approve_with(&h, w.clone(), &ctx(), GrantSpec::exact(GrantScope::Session)).await;
    assert!(matches!(
        h.broker.authorize(w, &ctx()).await.unwrap(),
        Authorization::Granted { .. }
    ));
    let sneaky = path_req(&s, Cat::FilesystemWrite, "src/../../etc/passwd");
    assert!(matches!(
        h.broker.authorize(sneaky, &ctx()).await.unwrap(),
        Authorization::Pending { .. }
    ));
    let root = approve_with(
        &h,
        path_req(&s, Cat::FilesystemWrite, "src/main.rs"),
        &ctx(),
        GrantSpec::pattern(GrantScope::Session, "**"),
    )
    .await;
    assert!(matches!(
        root.grant_error,
        Some(GrantError::PatternTooBroad(_))
    ));

    let n = net(&s, "https://api.example.com/v1/items");
    approve_with(
        &h,
        n.clone(),
        &ctx(),
        GrantSpec::pattern(GrantScope::Session, "*.example.com"),
    )
    .await;
    assert!(matches!(
        h.broker.authorize(n, &ctx()).await.unwrap(),
        Authorization::Granted { .. }
    ));
    assert!(matches!(
        h.broker
            .authorize(net(&s, "https://evil.test/"), &ctx())
            .await
            .unwrap(),
        Authorization::Pending { .. }
    ));
    let any_host = approve_with(
        &h,
        net(&s, "https://x.test/"),
        &ctx(),
        GrantSpec::pattern(GrantScope::Session, "*"),
    )
    .await;
    assert!(matches!(
        any_host.grant_error,
        Some(GrantError::PatternTooBroad(_))
    ));
}

#[tokio::test]
async fn grant_limits_cap_lifetime() {
    let h = harness_with(
        vec![],
        BrokerConfig {
            grant_limits: GrantLimits {
                max_risk: RiskLevel::High,
                max_ttl: Some(ChronoDuration::minutes(10)),
                ..GrantLimits::default()
            },
            ..BrokerConfig::default()
        },
    );
    let s = scope();
    // No ttl in the spec: the cap applies.
    approve_with(
        &h,
        shell(&s, "make"),
        &ctx(),
        GrantSpec::exact(GrantScope::Session),
    )
    .await;
    assert!(matches!(
        h.broker.authorize(shell(&s, "make"), &ctx()).await.unwrap(),
        Authorization::Granted { .. }
    ));
    h.clock.advance(ChronoDuration::minutes(10));
    assert!(matches!(
        h.broker.authorize(shell(&s, "make"), &ctx()).await.unwrap(),
        Authorization::Pending { .. }
    ));
    // Longer than the cap is refused.
    let r = approve_with(
        &h,
        shell(&s, "make2"),
        &ctx(),
        GrantSpec::exact(GrantScope::Session).with_ttl(ChronoDuration::hours(1)),
    )
    .await;
    assert_eq!(r.grant_error, Some(GrantError::InvalidTtl));
}

#[tokio::test]
async fn rejection_never_creates_a_grant() {
    let h = harness(vec![]);
    let s = scope();
    let id = pending(&h, shell(&s, "make"), &ctx()).await;
    let res = h
        .broker
        .resolve(
            id,
            approver(AccessLevel::Owner),
            ApprovalVerdict::reject("no").with_grant(GrantSpec::exact(GrantScope::Session)),
            h.clock.now(),
        )
        .await
        .unwrap();
    assert!(res.granted_policy_ids.is_empty());
    assert!(res.grant_error.is_none());
    assert!(h.policies.all().is_empty());
}

// -------------------------------------------------------------------- audit

#[tokio::test]
async fn audit_covers_every_evaluation_and_decision() {
    let h = harness(vec![allow_shell("ls"), deny_shell("rm *")]);
    let s = scope();
    let _ = h.broker.authorize(shell(&s, "ls"), &ctx()).await.unwrap();
    let _ = h.broker.authorize(shell(&s, "rm x"), &ctx()).await.unwrap();
    let id = pending(&h, shell(&s, "make"), &ctx()).await;
    let owner = approver(AccessLevel::Owner);
    h.broker
        .resolve(id, owner, ApprovalVerdict::approve(), h.clock.now())
        .await
        .unwrap();
    let _ = h
        .broker
        .resolve(
            id,
            approver(AccessLevel::Observer),
            ApprovalVerdict::approve(),
            h.clock.now(),
        )
        .await;

    let records = h.audit.records();
    let kinds: Vec<_> = records.iter().map(|r| r.kind).collect();
    assert_eq!(
        kinds,
        vec![
            AuditKind::Evaluation,        // ls -> allow
            AuditKind::Evaluation,        // rm -> deny
            AuditKind::ApprovalRequested, // make -> ask
            AuditKind::ApprovalDecided,
            AuditKind::ApprovalDecisionRefused,
        ]
    );
    let allow = &records[0];
    assert_eq!(allow.decision, Some(craft_permissions::Decision::Allow));
    assert_eq!(allow.matched_policy_ids.len(), 1);
    assert_eq!(allow.session_id, s.session_id);
    assert_eq!(allow.target, "ls");
    assert!(!allow.explanation.is_empty());
    let deny = &records[1];
    assert_eq!(deny.decision, Some(craft_permissions::Decision::Deny));
    let decided = &records[3];
    assert_eq!(decided.approver, Some(owner.user_id));
    assert_eq!(decided.approval_id, Some(id));
    assert_eq!(decided.approval_status, Some(ApprovalStatus::Approved));
    let refused = &records[4];
    assert!(refused.approver.is_some());
    assert_eq!(refused.approval_status, Some(ApprovalStatus::Approved));
    // Records round-trip as JSON.
    let json = serde_json::to_string(&records).unwrap();
    let back: Vec<craft_permissions::AuditRecord> = serde_json::from_str(&json).unwrap();
    assert_eq!(back, records);
}

#[tokio::test]
async fn audit_never_contains_the_secret() {
    let r = fresh_redactor();
    assert!(r.register_secret("fake-token-0123456789"));
    let sink = Arc::new(craft_permissions::InMemoryApprovalSink::new());
    let audit = Arc::new(craft_permissions::InMemoryAuditSink::new());
    let policies = Arc::new(craft_permissions::InMemoryPolicyStore::with_rules(vec![
        allow_shell("curl *"),
    ]));
    let clock = Arc::new(craft_domain::clock::ManualClock::at_epoch());
    let broker = PermissionBroker::new(
        sink.clone(),
        policies,
        audit.clone(),
        clock.clone(),
        r,
        BrokerConfig::default(),
    );
    let s = scope();
    let _ = broker
        .authorize(
            shell(&s, "curl -H 'X: fake-token-0123456789' https://e.test"),
            &ctx(),
        )
        .await
        .unwrap();
    let _ = broker
        .authorize(
            shell(&s, "wget fake-token-0123456789").with_description("fetch fake-token-0123456789"),
            &ctx(),
        )
        .await
        .unwrap();
    let id = sink.snapshot()[0].request.id;
    let reason = ApprovalVerdict::reject("because fake-token-0123456789 leaked");
    broker
        .resolve(id, approver(AccessLevel::Owner), reason, clock.now())
        .await
        .unwrap();
    let everything = format!(
        "{}{}",
        serde_json::to_string(&audit.records()).unwrap(),
        serde_json::to_string(&sink.snapshot()).unwrap()
    );
    assert!(
        !everything.contains("fake-token-0123456789"),
        "{everything}"
    );
    assert!(everything.contains("[REDACTED]"));
}
