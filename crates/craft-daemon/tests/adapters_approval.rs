//! `DurableApprovalSink` and `StoredPolicyStore` against the application
//! ports (in-memory backend): the paths the end-to-end tests do not reach
//! because decisions there go through the protocol (ADR 0014).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use chrono::Duration;
use craft_application::ports::{ApprovalRepo, ConfigStore, EventFilter, EventStore, SessionRepo};
use craft_application::services::testing::{ControlCall, Harness};
use craft_application::services::{
    ApprovalPolicyEngine, ApprovalSweeper, GrantRequest, PermissionService, PolicySource, Services,
    StartTurn,
};
use craft_daemon::adapters::{DurableApprovalSink, PolicyAdmin, StoredPolicyStore};
use craft_domain::authz::AccessLevel;
use craft_domain::clock::Clock;
use craft_domain::entities::{
    ApprovalRequest, ApprovalRule, Approver, CategoryFilter, DecisionKind, DecisionOutcome,
    GrantScope, NewApprovalRequest, PermissionCategory, PermissionMode, PermissionPolicy,
    PolicyEffect, PolicyScope, RiskLevel, TargetFilter,
};
use craft_domain::events::EventPayload;
use craft_domain::ids::{PolicyId, ProjectId, RuntimeId, SessionId, TurnId, UserId, WorkspaceId};
use craft_domain::names::AgentId;
use craft_domain::state::{ApprovalStatus, SessionStatus};
use craft_permissions::{
    ApprovalRecord, ApprovalSink, ApprovalSubject, DecisionRequest, GrantLimits, PolicyRule,
    PolicyStore, RequestScope, SinkError,
};

struct World {
    h: Harness,
    sink: DurableApprovalSink,
    session: SessionId,
    turn: TurnId,
}

async fn world() -> World {
    let h = Harness::new().await;
    let services = Services::new(Arc::clone(&h.ctx));
    let session = h.seed_session("approvals").await;
    let started = services
        .turns
        .start(
            &h.owner,
            StartTurn {
                session_id: session.id,
                text: "do something".into(),
                idempotency_key: None,
                queue_if_busy: false,
                skills: Vec::new(),
                file_references: Vec::new(),
            },
        )
        .await
        .unwrap();
    let documents: Arc<dyn ConfigStore> = Arc::new(h.store.clone());
    World {
        sink: DurableApprovalSink::new(Arc::clone(&h.ctx), documents),
        session: session.id,
        turn: started.turn.value.id,
        h,
    }
}

impl World {
    fn record(&self, ttl: Duration) -> ApprovalRecord {
        let now = self.h.clock.now();
        let request = ApprovalRequest::new(
            NewApprovalRequest {
                session_id: self.session,
                turn_id: self.turn,
                runtime_id: RuntimeId::new(),
                tool_execution_id: None,
                requesting_agent: AgentId::new("default").unwrap(),
                action_description: "run a command".into(),
                risk_level: RiskLevel::Medium,
                requested_permissions: vec![PermissionCategory::ShellExecution],
                request_payload_summary: "sh mark.sh".into(),
                rule: ApprovalRule::AnyApprover,
                expires_at: now + ttl,
            },
            now,
        )
        .unwrap();
        ApprovalRecord {
            subject: ApprovalSubject {
                scope: RequestScope {
                    session_id: self.session,
                    project_id: self.h.project.id,
                    workspace_id: self.h.workspace.id,
                    agent: None,
                },
                category: PermissionCategory::ShellExecution,
                tool_id: None,
                target_kind: None,
                target_summary: "sh mark.sh".into(),
                fingerprint: "fingerprint-1".into(),
                risk_level: RiskLevel::Medium,
                workspace_root: None,
                grantable_target: None,
            },
            request,
            fencing: None,
        }
    }

    fn decision(&self, kind: DecisionKind) -> DecisionRequest {
        DecisionRequest {
            approver: Approver {
                user_id: self.h.owner.user_id,
                access_level: AccessLevel::Owner,
                client_id: None,
            },
            kind,
            reason: None,
            now: self.h.clock.now(),
        }
    }

    async fn event_types(&self) -> Vec<String> {
        EventStore::read_range(
            &self.h.store,
            &self.session,
            None,
            None,
            500,
            &EventFilter::default(),
        )
        .await
        .unwrap()
        .iter()
        .map(|e| e.event_type().to_string())
        .collect()
    }
}

#[tokio::test]
async fn create_is_durable_idempotent_and_keeps_the_subject() {
    let w = world().await;
    let record = w.record(Duration::minutes(10));
    let id = record.request.id;
    w.sink.create(record.clone()).await.unwrap();
    // A retried create after a lost reply changes nothing.
    w.sink.create(record.clone()).await.unwrap();

    // The row is the one the application services read.
    let stored = ApprovalRepo::get(&w.h.store, &id).await.unwrap();
    assert_eq!(stored.status, ApprovalStatus::Pending);
    assert_eq!(
        ApprovalRepo::list_pending(&w.h.store, &w.session)
            .await
            .unwrap()
            .len(),
        1
    );
    // The broker gets its subject back (fingerprint and scope).
    let read = w.sink.get(id).await.unwrap().expect("record");
    assert_eq!(read.subject, record.subject);
    assert_eq!(read.request.id, id);
    let requested = w
        .event_types()
        .await
        .iter()
        .filter(|t| *t == "permission.requested")
        .count();
    assert_eq!(requested, 1, "exactly one permission.requested event");
    assert!(
        w.sink
            .get(craft_domain::ids::ApprovalId::new())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_decision_through_the_sink_is_the_same_record_and_gets_its_event() {
    let w = world().await;
    let record = w.record(Duration::minutes(10));
    let id = record.request.id;
    w.sink.create(record).await.unwrap();

    let applied = w
        .sink
        .decide_atomic(
            id,
            w.decision(DecisionKind::Approve),
            ApprovalStatus::Pending,
        )
        .await
        .unwrap();
    assert_eq!(applied.outcome, DecisionOutcome::Approved);
    assert!(!applied.replayed);
    assert_eq!(applied.record.request.status, ApprovalStatus::Approved);
    // The repository row (what `permission.get` returns) agrees.
    assert_eq!(
        ApprovalRepo::get(&w.h.store, &id).await.unwrap().status,
        ApprovalStatus::Approved
    );
    // The follow-up ran: the event exists and the runtime was woken.
    assert!(
        w.event_types()
            .await
            .iter()
            .any(|t| t == "permission.approved")
    );
    assert!(
        !w.h.control.calls().is_empty(),
        "the runtime must be notified"
    );

    // The same decision again is an idempotent replay; the opposite one is refused.
    let again = w
        .sink
        .decide_atomic(
            id,
            w.decision(DecisionKind::Approve),
            ApprovalStatus::Pending,
        )
        .await
        .unwrap();
    assert!(again.replayed);
    assert_eq!(again.outcome, DecisionOutcome::Approved);
    let opposite = w
        .sink
        .decide_atomic(
            id,
            w.decision(DecisionKind::Reject),
            ApprovalStatus::Pending,
        )
        .await;
    assert!(
        matches!(opposite, Err(SinkError::Domain(_))),
        "{opposite:?}"
    );
    assert_eq!(
        w.event_types()
            .await
            .iter()
            .filter(|t| *t == "permission.approved")
            .count(),
        1
    );
}

#[tokio::test]
async fn expiry_is_a_denial_and_cancel_only_touches_pending_approvals() {
    let w = world().await;
    let short = w.record(Duration::seconds(30));
    let short_id = short.request.id;
    let long = w.record(Duration::minutes(30));
    let long_id = long.request.id;
    w.sink.create(short).await.unwrap();
    w.sink.create(long).await.unwrap();

    w.h.clock.advance(Duration::seconds(31));
    let expired = w.sink.expire_due(w.h.clock.now()).await.unwrap();
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].request.id, short_id);
    assert_eq!(expired[0].request.status, ApprovalStatus::Expired);
    assert!(
        w.event_types()
            .await
            .iter()
            .any(|t| t == "permission.expired")
    );
    // An expired approval can never be approved.
    let late = w
        .sink
        .decide_atomic(
            short_id,
            w.decision(DecisionKind::Approve),
            ApprovalStatus::Pending,
        )
        .await
        .unwrap();
    assert_eq!(late.outcome, DecisionOutcome::Expired);
    assert_eq!(
        ApprovalRepo::get(&w.h.store, &short_id)
            .await
            .unwrap()
            .status,
        ApprovalStatus::Expired
    );

    let cancelled = w.sink.cancel(long_id, w.h.clock.now()).await.unwrap();
    assert_eq!(
        cancelled.map(|r| r.request.status),
        Some(ApprovalStatus::Cancelled)
    );
    // Already resolved: nothing to cancel.
    assert!(
        w.sink
            .cancel(long_id, w.h.clock.now())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        w.sink
            .cancel(short_id, w.h.clock.now())
            .await
            .unwrap()
            .is_none()
    );
}

fn rule(scope: PolicyScope, effect: PolicyEffect) -> PolicyRule {
    PolicyRule {
        policy: PermissionPolicy {
            id: PolicyId::new(),
            scope,
            category: CategoryFilter::Only(PermissionCategory::ShellExecution),
            target: TargetFilter::Any,
            effect,
            expires_at: None,
            reason: None,
            created_by: UserId::new(),
            created_at: chrono::Utc::now(),
        },
        pattern: None,
    }
}

#[tokio::test]
async fn grants_are_persisted_and_scoped() {
    let h = Harness::new().await;
    let documents: Arc<dyn ConfigStore> = Arc::new(h.store.clone());
    let configured = rule(PolicyScope::Global, PolicyEffect::Ask);
    let store = StoredPolicyStore::new(vec![configured.clone()], Arc::clone(&documents));

    let here = RequestScope {
        session_id: SessionId::new(),
        project_id: ProjectId::new(),
        workspace_id: WorkspaceId::new(),
        agent: None,
    };
    let elsewhere = RequestScope {
        session_id: SessionId::new(),
        project_id: ProjectId::new(),
        workspace_id: WorkspaceId::new(),
        agent: None,
    };
    let session_grant = rule(PolicyScope::Session(here.session_id), PolicyEffect::Allow);
    let project_grant = rule(PolicyScope::Project(here.project_id), PolicyEffect::Allow);
    let workspace_grant = rule(
        PolicyScope::Workspace(here.workspace_id),
        PolicyEffect::Allow,
    );
    store
        .add_rules(vec![
            session_grant.clone(),
            project_grant.clone(),
            workspace_grant.clone(),
        ])
        .await
        .unwrap();
    // Adding the same grant twice is harmless.
    store.add_rules(vec![session_grant.clone()]).await.unwrap();

    let ids = |rules: Vec<PolicyRule>| {
        let mut ids: Vec<PolicyId> = rules.into_iter().map(|r| r.policy.id).collect();
        ids.sort();
        ids
    };
    let mut expected = vec![
        configured.policy.id,
        session_grant.policy.id,
        project_grant.policy.id,
        workspace_grant.policy.id,
    ];
    expected.sort();
    assert_eq!(ids(store.rules_for(&here).await.unwrap()), expected);
    // Another session, project and workspace only see the configured rule.
    assert_eq!(
        ids(store.rules_for(&elsewhere).await.unwrap()),
        vec![configured.policy.id]
    );

    // A new store over the same documents (a restarted daemon) sees the grants.
    let restarted = StoredPolicyStore::new(vec![], documents);
    let mut grants = vec![
        session_grant.policy.id,
        project_grant.policy.id,
        workspace_grant.policy.id,
    ];
    grants.sort();
    assert_eq!(ids(restarted.rules_for(&here).await.unwrap()), grants);
}

// ---- PolicyAdmin and permission modes ----------------------------------------

/// A record whose subject can be granted (a clean command with a tool).
fn grantable(w: &World, rule: ApprovalRule) -> ApprovalRecord {
    let mut r = w.record(Duration::minutes(10));
    r.request.rule = rule;
    r.subject.tool_id = Some(craft_domain::names::ToolId::new("shell_run").unwrap());
    r.subject.target_kind = Some(craft_permissions::matcher::PatternKind::Command);
    r.subject.grantable_target = Some(craft_permissions::Target::Command("sh mark.sh".into()));
    r
}

fn admin(w: &World) -> (PolicyAdmin, StoredPolicyStore) {
    let documents: Arc<dyn ConfigStore> = Arc::new(w.h.store.clone());
    let configured = rule(PolicyScope::Global, PolicyEffect::Deny);
    let store = StoredPolicyStore::new(vec![configured], Arc::clone(&documents))
        .with_sessions(Arc::clone(&w.h.ctx.ports.sessions));
    (
        PolicyAdmin::new(store.clone(), documents, GrantLimits::default(), false),
        store,
    )
}

#[tokio::test]
async fn policy_admin_creates_grants_from_the_stored_subject_and_lists_them() {
    let w = world().await;
    let (admin, store) = admin(&w);
    let record = grantable(&w, ApprovalRule::AnyApprover);
    let id = record.request.id;
    w.sink.create(record).await.unwrap();
    let grant = GrantRequest {
        scope: GrantScope::Session,
        expires_at: None,
    };
    // Not approved yet: refused, nothing stored.
    let pending = ApprovalRepo::get(&w.h.store, &id).await.unwrap();
    let out = admin
        .create_grant(&pending, &grant, w.h.owner.user_id, w.h.clock.now())
        .await
        .unwrap();
    assert!(!out.created);
    assert_eq!(out.refused_code.as_deref(), Some("grant.not_approved"));

    w.sink
        .decide_atomic(
            id,
            w.decision(DecisionKind::Approve),
            ApprovalStatus::Pending,
        )
        .await
        .unwrap();
    let approved = ApprovalRepo::get(&w.h.store, &id).await.unwrap();
    let out = admin
        .create_grant(&approved, &grant, w.h.owner.user_id, w.h.clock.now())
        .await
        .unwrap();
    assert!(out.created, "{out:?}");
    assert_eq!(out.policy_ids.len(), 1);
    let scope = RequestScope {
        session_id: w.session,
        project_id: w.h.project.id,
        workspace_id: w.h.workspace.id,
        agent: None,
    };
    let rules = store.rules_for(&scope).await.unwrap();
    let granted = rules
        .iter()
        .find(|r| r.policy.id == out.policy_ids[0])
        .expect("grant persisted");
    assert_eq!(granted.policy.scope, PolicyScope::Session(w.session));
    assert_eq!(
        granted.policy.target,
        TargetFilter::Command("sh mark.sh".into())
    );

    // The listing tells configured rules from session grants.
    let session = SessionRepo::get(&w.h.store, &w.session)
        .await
        .unwrap()
        .value;
    let listed = admin.list_policies(&session).await.unwrap();
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().any(|p| p.source == PolicySource::Config));
    assert!(
        listed
            .iter()
            .any(|p| p.source == PolicySource::Session && p.id == out.policy_ids[0])
    );
    assert!(!admin.bypass_mode_enabled());

    // A grant that would already have expired is refused.
    let out = admin
        .create_grant(
            &approved,
            &GrantRequest {
                scope: GrantScope::Project,
                expires_at: Some(w.h.clock.now()),
            },
            w.h.owner.user_id,
            w.h.clock.now(),
        )
        .await
        .unwrap();
    assert_eq!(out.refused_code.as_deref(), Some("grant.invalid_ttl"));
}

#[tokio::test]
async fn policy_admin_refuses_multi_approver_and_unrecorded_subjects() {
    let w = world().await;
    let (admin, _) = admin(&w);
    let record = grantable(&w, ApprovalRule::MultipleRequired { required: 2 });
    let mut approved = record.request.clone();
    w.sink.create(record).await.unwrap();
    approved.status = ApprovalStatus::Approved;
    let grant = GrantRequest {
        scope: GrantScope::Session,
        expires_at: None,
    };
    let out = admin
        .create_grant(&approved, &grant, w.h.owner.user_id, w.h.clock.now())
        .await
        .unwrap();
    assert_eq!(out.refused_code.as_deref(), Some("grant.not_grantable"));
    // An approval the broker never recorded (no subject).
    let mut orphan = w.record(Duration::minutes(1)).request;
    orphan.status = ApprovalStatus::Approved;
    let out = admin
        .create_grant(&orphan, &grant, w.h.owner.user_id, w.h.clock.now())
        .await
        .unwrap();
    assert!(!out.created);
    assert_eq!(out.refused_code.as_deref(), Some("grant.not_grantable"));
}

#[tokio::test]
async fn the_policy_store_reads_the_durable_permission_mode() {
    let w = world().await;
    let (_, store) = admin(&w);
    let scope = RequestScope {
        session_id: w.session,
        project_id: w.h.project.id,
        workspace_id: w.h.workspace.id,
        agent: None,
    };
    assert_eq!(
        store.permission_mode(&scope).await.unwrap(),
        PermissionMode::Default
    );
    PermissionService::new(Arc::clone(&w.h.ctx))
        .set_permission_mode(&w.h.owner, &w.session, PermissionMode::Plan, None)
        .await
        .unwrap();
    assert_eq!(
        store.permission_mode(&scope).await.unwrap(),
        PermissionMode::Plan
    );
    // An unknown session fails closed.
    let unknown = RequestScope {
        session_id: SessionId::new(),
        ..scope
    };
    assert!(store.permission_mode(&unknown).await.is_err());
    // Without a session repository every session is `default`.
    let plain = StoredPolicyStore::new(vec![], Arc::new(w.h.store.clone()));
    assert_eq!(
        plain.permission_mode(&unknown).await.unwrap(),
        PermissionMode::Default
    );
}

#[tokio::test]
async fn an_expired_approval_is_reported_and_resumes_the_turn_with_a_denial() {
    let w = world().await;
    // The turn runs (as when the worker picked it up) and then parks.
    let now = w.h.clock.now();
    let turn = craft_application::ports::TurnRepo::get(&w.h.store, &w.turn)
        .await
        .unwrap();
    let mut t = turn.value.clone();
    t.start(RuntimeId::new(), now).unwrap();
    craft_application::ports::TurnRepo::update(&w.h.store, t, turn.revision)
        .await
        .unwrap();
    let session = SessionRepo::get(&w.h.store, &w.session).await.unwrap();
    let mut s = session.value.clone();
    s.transition(SessionStatus::Running, now).unwrap();
    SessionRepo::update(&w.h.store, s, session.revision, vec![])
        .await
        .unwrap();
    let record = w.record(Duration::seconds(30));
    let id = record.request.id;
    w.sink.create(record).await.unwrap();
    assert_eq!(
        SessionRepo::get(&w.h.store, &w.session)
            .await
            .unwrap()
            .value
            .status,
        SessionStatus::WaitingForApproval
    );
    w.h.clock.advance(Duration::seconds(31));
    let report = ApprovalSweeper::new(Arc::clone(&w.h.ctx))
        .run_once()
        .await
        .unwrap();
    assert_eq!(report.expired, 1);
    // A durable event (session history, delivered to every subscriber) that
    // carries the approval snapshot.
    let expired: Vec<_> = EventStore::read_range(
        &w.h.store,
        &w.session,
        None,
        None,
        500,
        &EventFilter::default(),
    )
    .await
    .unwrap()
    .into_iter()
    .filter(|e| e.event_type().to_string() == "permission.expired")
    .collect();
    assert_eq!(expired.len(), 1);
    let EventPayload::PermissionExpired(p) = expired[0].payload() else {
        panic!("not an expiry payload");
    };
    assert_eq!(p.approval_id, id);
    assert_eq!(
        p.approval.as_deref().map(|a| a.status),
        Some(ApprovalStatus::Expired)
    );
    // The session runs again and the runtime was woken with the expiry. The
    // broker turns that status into `DenialCause::ApprovalExpired`, which the
    // tool runtime reports to the model as `permission.expired` (see
    // craft-tools' `expired_approval_is_not_executed`).
    assert_eq!(
        SessionRepo::get(&w.h.store, &w.session)
            .await
            .unwrap()
            .value
            .status,
        SessionStatus::Running
    );
    assert!(w.h.control.calls().iter().any(|c| matches!(
        c,
        ControlCall::ApprovalResolved(s, a, ApprovalStatus::Expired) if *s == w.session && *a == id
    )));
    // The broker reads the same row.
    let broker_view = w.sink.get(id).await.unwrap().unwrap();
    assert_eq!(broker_view.request.status, ApprovalStatus::Expired);
}
