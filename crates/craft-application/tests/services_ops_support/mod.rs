//! Shared helpers for the approval / orchestration / recovery / diagnostics
//! service tests.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use chrono::Duration;
use craft_application::ports::{
    ApprovalRepo, LeaseRepo, ProcessRepo, Revision, RuntimeRepo, SessionRepo, ToolExecutionRepo,
    TurnRepo, WorkerRepo,
};
use craft_application::services::testing::Harness;
use craft_application::services::{Collaborators, Ports, ServiceContext};
use craft_domain::entities::{
    ApprovalRequest, ApprovalRule, ExecutionLease, FencingToken, NewApprovalRequest,
    PermissionCategory, ProcessRecord, RiskLevel, Runtime, Session, ToolExecution, Turn, Worker,
};
use craft_domain::events::{Event, EventType};
use craft_domain::ids::{SessionId, TurnId, WorkerId};
use craft_domain::names::{AgentId, ToolId};
use craft_domain::sequence::Ordinal;
use craft_domain::state::SessionStatus;

/// Move a session through `path` (each step a legal transition) directly in
/// the store, without events.
pub async fn drive(h: &Harness, id: &SessionId, path: &[SessionStatus]) -> Session {
    let mut cur = SessionRepo::get(&h.store, id).await.unwrap();
    for to in path {
        let mut s = cur.value.clone();
        s.transition(*to, craft_domain::clock::Clock::now(h.clock.as_ref()))
            .unwrap();
        let (v, _) = SessionRepo::update(&h.store, s, cur.revision, vec![])
            .await
            .unwrap();
        cur = v;
    }
    cur.value
}

pub fn now(h: &Harness) -> chrono::DateTime<chrono::Utc> {
    craft_domain::clock::Clock::now(h.clock.as_ref())
}

/// A running runtime with a live lease of `ttl`.
pub async fn seed_runtime(
    h: &Harness,
    session: &SessionId,
    ttl: Duration,
) -> (Runtime, FencingToken) {
    let t = now(h);
    let mut rt = Runtime::new(*session, None, t);
    rt.assign_worker(WorkerId::new()).unwrap();
    rt.begin_start().unwrap();
    rt.mark_running(t).unwrap();
    RuntimeRepo::create(&h.store, rt.clone()).await.unwrap();
    let token = rt.fencing_token().unwrap();
    LeaseRepo::issue(&h.store, ExecutionLease::issue(token, t, ttl).unwrap(), t)
        .await
        .unwrap();
    // The session points at its runtime.
    let cur = SessionRepo::get(&h.store, session).await.unwrap();
    let mut s = cur.value.clone();
    s.assign_runtime(Some(rt.id), t);
    SessionRepo::update(&h.store, s, cur.revision, vec![])
        .await
        .unwrap();
    (rt, token)
}

/// An executing (running) turn of `session` on `rt`, set as current.
pub async fn seed_running_turn(h: &Harness, session: &SessionId, rt: &Runtime) -> Turn {
    let t = now(h);
    let mut turn = Turn::new(*session, Ordinal::FIRST, None, None, t);
    turn.queue(t).unwrap();
    turn.start(rt.id, t).unwrap();
    TurnRepo::create(&h.store, turn.clone()).await.unwrap();
    let cur = SessionRepo::get(&h.store, session).await.unwrap();
    let mut s = cur.value.clone();
    s.begin_turn(turn.id, t).unwrap();
    SessionRepo::update(&h.store, s, cur.revision, vec![])
        .await
        .unwrap();
    turn
}

/// A pending approval of `session`/`turn`.
pub async fn seed_approval(
    h: &Harness,
    session: &SessionId,
    turn: TurnId,
    rule: ApprovalRule,
    expires_in: Duration,
) -> ApprovalRequest {
    let t = now(h);
    let req = ApprovalRequest::new(
        NewApprovalRequest {
            session_id: *session,
            turn_id: turn,
            runtime_id: craft_domain::ids::RuntimeId::new(),
            tool_execution_id: None,
            requesting_agent: AgentId::new("coder").unwrap(),
            action_description: "run cargo test".to_owned(),
            risk_level: RiskLevel::Medium,
            requested_permissions: vec![PermissionCategory::ShellExecution],
            request_payload_summary: "cargo test".to_owned(),
            rule,
            expires_at: t + expires_in,
        },
        t,
    )
    .unwrap();
    ApprovalRepo::create(&h.store, req.clone()).await.unwrap();
    req
}

/// A running tool execution with the given side-effect class.
pub async fn seed_running_tool(
    h: &Harness,
    session: &SessionId,
    turn: TurnId,
    rt: &Runtime,
    class: craft_domain::entities::SideEffectClass,
) -> ToolExecution {
    let t = now(h);
    let mut te = ToolExecution::request(
        *session,
        turn,
        ToolId::new("shell").unwrap(),
        serde_json::json!({"cmd": "make deploy"}),
        t,
    );
    te.classify(class).unwrap();
    te.start(rt.id, t).unwrap();
    ToolExecutionRepo::create(&h.store, te.clone())
        .await
        .unwrap();
    te
}

pub async fn seed_running_process(h: &Harness, session: &SessionId, rt: &Runtime) -> ProcessRecord {
    let t = now(h);
    let mut p = ProcessRecord::new(
        rt.id,
        *session,
        "sleep",
        vec!["100".into()],
        "/work",
        None,
        t,
    )
    .unwrap();
    p.mark_running(4242, t).unwrap();
    ProcessRepo::create(&h.store, p.clone()).await.unwrap();
    p
}

pub async fn seed_worker(h: &Harness, name: &str) -> Worker {
    let t = now(h);
    let mut w = Worker::register(name, "0.1.0", 2, vec![], t).unwrap();
    w.mark_ready().unwrap();
    WorkerRepo::register(&h.store, w.clone()).await.unwrap();
    w
}

pub fn events_of(h: &Harness, session: &SessionId, t: EventType) -> Vec<Event> {
    h.store
        .all_events(session)
        .into_iter()
        .filter(|e| e.envelope.known_type() == Some(t))
        .collect()
}

/// A second service context over the same store (a "restarted daemon").
pub fn restarted_ctx(h: &Harness) -> Arc<ServiceContext> {
    let base = (*h.ctx).clone();
    Arc::new(ServiceContext {
        ports: Ports::from_backend(Arc::new(h.store.clone())),
        collab: Collaborators {
            runtime_control: base.collab.runtime_control.clone(),
            scheduler: base.collab.scheduler.clone(),
            workspace_ops: base.collab.workspace_ops.clone(),
            approval_policy: base.collab.approval_policy.clone(),
        },
        ..base
    })
}

pub fn rev(r: Revision) -> u64 {
    r.get()
}
