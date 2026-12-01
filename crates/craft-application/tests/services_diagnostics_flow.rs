//! DiagnosticsService: one test per finding kind, plus inspection.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod services_ops_support;

use chrono::Duration;
use craft_application::ports::{
    AppendOptions, DelegationRepo, EventStore, RuntimeRepo, SessionRepo, TurnRepo,
};
use craft_application::services::diagnostics::{
    DiagnosticsService, Finding, InspectOptions, Severity,
};
use craft_application::services::testing::Harness;
use craft_application::services::{ErrorKind, Grant, Principal, ServiceLimits};
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{
    AgentDelegation, DelegationContext, NewSession, OutputContract, Session, SideEffectClass, Turn,
};
use craft_domain::hierarchy::DelegationLimits;
use craft_domain::ids::{SessionId, TurnId};
use craft_domain::names::AgentId;
use craft_domain::sequence::Ordinal;
use craft_domain::state::{DelegationStatus, SessionStatus};
use services_ops_support::{
    drive, seed_running_process, seed_running_tool, seed_running_turn, seed_runtime, seed_worker,
};

fn op() -> Principal {
    Principal::system()
}

fn codes(f: &[Finding]) -> Vec<&'static str> {
    f.iter().map(|f| f.code).collect()
}

fn has(f: &[Finding], code: &str) -> bool {
    f.iter().any(|x| x.code == code)
}

async fn running(h: &Harness) -> SessionId {
    let s = h.seed_session("diag").await;
    drive(h, &s.id, &[SessionStatus::Queued, SessionStatus::Running]).await;
    s.id
}

#[tokio::test]
async fn healthy_system_has_no_findings_and_check_needs_operator() {
    let h = Harness::new().await;
    let s = running(&h).await;
    let (rt, _) = seed_runtime(&h, &s, Duration::minutes(5)).await;
    seed_running_turn(&h, &s, &rt).await;
    let svc = DiagnosticsService::new(h.ctx.clone());
    assert_eq!(svc.check(&op()).await.unwrap(), vec![]);
    let e = svc.check(&h.owner).await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization);
}

#[tokio::test]
async fn stale_worker() {
    let h = Harness::new().await;
    seed_worker(&h, "w1").await;
    let svc = DiagnosticsService::new(h.ctx.clone());
    assert!(svc.check(&op()).await.unwrap().is_empty());
    h.clock.advance(Duration::minutes(10));
    let f = svc.check(&op()).await.unwrap();
    assert_eq!(codes(&f), vec!["stale_worker"]);
    assert_eq!(f[0].severity, Severity::Warning);
    assert!(!f[0].suggested_action.is_empty());
}

#[tokio::test]
async fn missing_runtime_and_running_without_turn() {
    let h = Harness::new().await;
    let s = running(&h).await;
    let f = DiagnosticsService::new(h.ctx.clone())
        .check(&op())
        .await
        .unwrap();
    assert!(has(&f, "missing_runtime"));
    assert!(has(&f, "session_running_without_turn"));
    assert!(f.iter().all(|x| x.severity == Severity::Error));
    assert!(
        f.iter()
            .any(|x| x.subject == craft_application::services::diagnostics::Subject::Session(s))
    );
}

#[tokio::test]
async fn expired_lease_and_stalled_heartbeat() {
    let h = Harness::new().await;
    let s = running(&h).await;
    let (rt, _) = seed_runtime(&h, &s, Duration::minutes(30)).await;
    seed_running_turn(&h, &s, &rt).await;
    let svc = DiagnosticsService::new(h.ctx.clone());
    // Heartbeat silent for > timeout (60s) but lease still live.
    h.clock.advance(Duration::minutes(5));
    let f = svc.check(&op()).await.unwrap();
    assert_eq!(codes(&f), vec!["runtime_stalled"]);
    // Lease now expired as well.
    h.clock.advance(Duration::minutes(30));
    let f = svc.check(&op()).await.unwrap();
    assert!(has(&f, "expired_lease"));
    assert_eq!(f[0].severity, Severity::Error, "most severe first");
}

#[tokio::test]
async fn dangling_current_turn() {
    let h = Harness::new().await;
    let s = h.seed_session("dangling").await;
    let cur = SessionRepo::get(&h.store, &s.id).await.unwrap();
    let mut x = cur.value.clone();
    x.begin_turn(TurnId::new(), services_ops_support::now(&h))
        .unwrap();
    SessionRepo::update(&h.store, x, cur.revision, vec![])
        .await
        .unwrap();
    let f = DiagnosticsService::new(h.ctx.clone())
        .check(&op())
        .await
        .unwrap();
    assert_eq!(codes(&f), vec!["dangling_current_turn"]);
}

#[tokio::test]
async fn queued_turn_not_picked_up() {
    let h = Harness::new().await;
    let s = h.seed_session("queued").await;
    drive(&h, &s.id, &[SessionStatus::Queued]).await;
    let t = services_ops_support::now(&h);
    let mut turn = Turn::new(s.id, Ordinal::FIRST, None, None, t);
    turn.queue(t).unwrap();
    TurnRepo::create(&h.store, turn).await.unwrap();
    let svc = DiagnosticsService::new(h.ctx.clone());
    assert!(
        svc.check(&op()).await.unwrap().is_empty(),
        "fresh queue is fine"
    );
    h.clock.advance(Duration::minutes(5));
    let f = svc.check(&op()).await.unwrap();
    assert_eq!(codes(&f), vec!["queued_turn_not_picked_up"]);
}

#[tokio::test]
async fn outbox_backlog() {
    let limits = ServiceLimits {
        diagnostics: craft_application::services::DiagnosticsConfig {
            outbox_backlog_warn: 2,
            ..Default::default()
        },
        ..ServiceLimits::default()
    };
    let h = Harness::with_limits(limits).await;
    let s = h.seed_session("outbox").await; // 1 undelivered row
    let svc = DiagnosticsService::new(h.ctx.clone());
    assert!(svc.check(&op()).await.unwrap().is_empty());
    let cmd = h.ctx.system_command("test");
    let evs: Vec<_> = (0..3)
        .map(|_| {
            h.ctx
                .event(
                    &cmd,
                    s.id,
                    craft_domain::events::EventPayload::TurnQueued(Default::default()),
                )
                .unwrap()
        })
        .collect();
    EventStore::append(&h.store, &s.id, evs, AppendOptions::default())
        .await
        .unwrap();
    let f = svc.check(&op()).await.unwrap();
    assert_eq!(codes(&f), vec!["outbox_backlog"]);
    assert_eq!(f[0].severity, Severity::Warning);
}

#[tokio::test]
async fn orphaned_child_and_delegation_findings() {
    let h = Harness::new().await;
    let parent = h.seed_session("parent").await;
    // Child without delegation: an interrupted spawn.
    let child = Session::new_child(
        &parent,
        parent.workspace_id,
        NewSession::default(),
        &[],
        0,
        &DelegationLimits::default(),
        services_ops_support::now(&h),
    )
    .unwrap();
    SessionRepo::create(&h.store, child.clone(), vec![])
        .await
        .unwrap();
    let svc = DiagnosticsService::new(h.ctx.clone());
    let f = svc.check(&op()).await.unwrap();
    assert_eq!(codes(&f), vec!["child_without_delegation"]);

    // Delegation whose child session does not exist.
    let ghost = AgentDelegation::new(
        parent.id,
        SessionId::new(),
        AgentId::new("a").unwrap(),
        "ghost",
        DelegationContext::default(),
        OutputContract::default(),
        services_ops_support::now(&h),
    )
    .unwrap();
    DelegationRepo::create(&h.store, ghost).await.unwrap();
    // Active delegation whose child already failed.
    let mut stale = AgentDelegation::new(
        parent.id,
        child.id,
        AgentId::new("a").unwrap(),
        "stale",
        DelegationContext::default(),
        OutputContract::default(),
        services_ops_support::now(&h),
    )
    .unwrap();
    stale
        .transition(DelegationStatus::Running, services_ops_support::now(&h))
        .unwrap();
    DelegationRepo::create(&h.store, stale).await.unwrap();
    drive(
        &h,
        &child.id,
        &[SessionStatus::Queued, SessionStatus::Failed],
    )
    .await;
    let f = svc.check(&op()).await.unwrap();
    assert!(has(&f, "delegation_without_child"));
    assert!(has(&f, "delegation_stale"));
    assert!(
        !has(&f, "child_without_delegation"),
        "the child now has a delegation"
    );
}

#[tokio::test]
async fn orphaned_process() {
    let h = Harness::new().await;
    let s = running(&h).await;
    let (rt, _) = seed_runtime(&h, &s, Duration::minutes(30)).await;
    seed_running_turn(&h, &s, &rt).await;
    seed_running_process(&h, &s, &rt).await;
    let svc = DiagnosticsService::new(h.ctx.clone());
    assert!(svc.check(&op()).await.unwrap().is_empty());
    // The runtime terminates while the process record is still live.
    let mut dead = RuntimeRepo::get(&h.store, &rt.id).await.unwrap();
    dead.begin_termination().unwrap();
    dead.mark_terminated(services_ops_support::now(&h)).unwrap();
    RuntimeRepo::update(&h.store, dead, rt.generation)
        .await
        .unwrap();
    let f = svc.check(&op()).await.unwrap();
    assert!(has(&f, "orphaned_process"), "{:?}", codes(&f));
}

#[tokio::test]
async fn inspect_works_without_any_attachment_and_checks_access() {
    let h = Harness::new().await;
    let s = running(&h).await;
    let (rt, _) = seed_runtime(&h, &s, Duration::minutes(30)).await;
    let turn = seed_running_turn(&h, &s, &rt).await;
    let svc = DiagnosticsService::new(h.ctx.clone());
    let ins = svc
        .inspect_session(&h.owner, &s, InspectOptions::default())
        .await
        .unwrap();
    assert_eq!(ins.session.value.status, SessionStatus::Running);
    assert_eq!(ins.active_turn.as_ref().map(|t| t.id), Some(turn.id));
    assert_eq!(ins.runtime.as_ref().map(|r| r.id), Some(rt.id));
    assert!(ins.lease.is_some() && !ins.lease_expired);
    assert_eq!(ins.attached_clients, 0, "no attachment is needed");
    assert!(ins.pending_approvals.is_empty() && ins.children.is_empty());
    assert!(!ins.recent_events.is_empty());
    assert_eq!(ins.last_sequence, h.store.head(&s));
    assert!(ins.raw_tool_inputs.is_none());

    let session = SessionRepo::get(&h.store, &s).await.unwrap().value;
    let observer = h.member(&session, AccessLevel::Observer);
    svc.inspect_session(&observer, &s, InspectOptions::default())
        .await
        .unwrap();
    let e = svc
        .inspect_session(&h.stranger(), &s, InspectOptions::default())
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn inspect_limits_recent_events_to_the_configured_tail() {
    let limits = ServiceLimits {
        diagnostics: craft_application::services::DiagnosticsConfig {
            recent_events: 2,
            ..Default::default()
        },
        ..ServiceLimits::default()
    };
    let h = Harness::with_limits(limits).await;
    let s = h.seed_session("tail").await;
    let cmd = h.ctx.system_command("test");
    let evs: Vec<_> = (0..5)
        .map(|_| {
            h.ctx
                .event(
                    &cmd,
                    s.id,
                    craft_domain::events::EventPayload::TurnQueued(Default::default()),
                )
                .unwrap()
        })
        .collect();
    EventStore::append(&h.store, &s.id, evs, AppendOptions::default())
        .await
        .unwrap();
    let ins = DiagnosticsService::new(h.ctx.clone())
        .inspect_session(&h.owner, &s.id, InspectOptions::default())
        .await
        .unwrap();
    let seqs: Vec<u64> = ins.recent_events.iter().map(|e| e.sequence.get()).collect();
    assert_eq!(seqs, vec![5, 6]);
}

#[tokio::test]
async fn raw_payloads_need_the_separate_grant() {
    let h = Harness::new().await;
    let s = running(&h).await;
    let (rt, _) = seed_runtime(&h, &s, Duration::minutes(30)).await;
    let turn = seed_running_turn(&h, &s, &rt).await;
    seed_running_tool(&h, &s, turn.id, &rt, SideEffectClass::SideEffecting).await;
    let svc = DiagnosticsService::new(h.ctx.clone());
    // Owning the session is not enough.
    let e = svc
        .inspect_session(&h.owner, &s, InspectOptions { include_raw: true })
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization);
    // The grant alone is not enough either: session access is still needed.
    let only_grant = h.stranger().with_grant(Grant::RawPayloadRead);
    let e = svc
        .inspect_session(&only_grant, &s, InspectOptions { include_raw: true })
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
    let both = h.owner.clone().with_grant(Grant::RawPayloadRead);
    let ins = svc
        .inspect_session(&both, &s, InspectOptions { include_raw: true })
        .await
        .unwrap();
    let raw = ins.raw_tool_inputs.unwrap();
    assert_eq!(raw.len(), 1);
    assert_eq!(raw[0].1["cmd"], "make deploy");
}
