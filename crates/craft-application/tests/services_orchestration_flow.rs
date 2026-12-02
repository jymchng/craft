//! OrchestrationService: parent/child sessions, limits, isolation, results.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod services_ops_support;

use craft_application::ports::{DelegationRepo, SessionRepo, TurnRepo};
use craft_application::services::orchestration::{
    ChildStop, CollectedResult, OrchestrationService, SpawnChild,
};
use craft_application::services::testing::{ControlCall, Harness};
use craft_application::services::{ControlAck, ErrorKind, ServiceLimits};
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{
    Budgets, ErrorInfo, OutputContract, Session, SessionConfig, ToolPermissions,
};
use craft_domain::events::{EventPayload, EventType};
use craft_domain::hierarchy::DelegationLimits;
use craft_domain::names::{AgentId, ToolId};
use craft_domain::state::{DelegationStatus, SessionStatus, TurnStatus};
use services_ops_support::{drive, events_of, seed_running_turn, seed_runtime};

fn agent() -> AgentId {
    AgentId::new("reviewer").unwrap()
}

async fn parent_running(h: &Harness) -> Session {
    let p = h.seed_session("parent").await;
    drive(h, &p.id, &[SessionStatus::Queued, SessionStatus::Running]).await
}

#[tokio::test]
async fn spawn_creates_a_genuine_durable_child() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let view = svc
        .spawn_child(
            &h.owner,
            &parent.id,
            SpawnChild::new(agent(), "review the diff"),
        )
        .await
        .unwrap();
    let child = &view.child.value;
    assert_eq!(child.parent_session_id, Some(parent.id));
    assert_eq!(
        child.owner_id, parent.owner_id,
        "child owner is the parent owner"
    );
    assert_eq!(child.depth.get(), 1);
    assert_eq!(child.status, SessionStatus::Created);
    assert_eq!(child.config.agent_profile, Some(agent()));
    assert_eq!(view.delegation.status, DelegationStatus::Pending);
    // Durable: readable through the repos and listed.
    assert!(SessionRepo::get(&h.store, &child.id).await.is_ok());
    assert_eq!(
        svc.list_children(&h.owner, &parent.id).await.unwrap().len(),
        1
    );
    // Events: child created, parent delegated.
    assert_eq!(events_of(&h, &child.id, EventType::SessionCreated).len(), 1);
    let delegated = events_of(&h, &parent.id, EventType::AgentDelegated);
    assert_eq!(delegated.len(), 1);
    assert!(matches!(
        delegated[0].payload(),
        EventPayload::AgentDelegated(p) if p.child_session_id == child.id && p.delegation_id == view.delegation.id
    ));
    // The parent itself keeps running.
    let p = SessionRepo::get(&h.store, &parent.id).await.unwrap().value;
    assert_eq!(p.status, SessionStatus::Running);
}

#[tokio::test]
async fn start_input_queues_the_first_turn_and_hands_off_to_the_scheduler() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let mut req = SpawnChild::new(agent(), "do it");
    req.start_turn_input = Some("please review".into());
    let view = svc.spawn_child(&h.owner, &parent.id, req).await.unwrap();
    assert_eq!(view.delegation.status, DelegationStatus::Running);
    assert_eq!(view.child.value.status, SessionStatus::Queued);
    let child = view.child.value.id;
    let enq = h.scheduler.enqueued();
    assert_eq!(enq.len(), 1);
    assert_eq!(enq[0].0, child);
    for t in [
        EventType::TurnCreated,
        EventType::ItemCreated,
        EventType::TurnQueued,
    ] {
        assert_eq!(events_of(&h, &child, t).len(), 1, "{t}");
    }
    // Idempotent: starting a running delegation does nothing more.
    svc.start_delegation(&h.owner, &parent.id, &view.delegation.id, None)
        .await
        .unwrap();
    assert_eq!(h.scheduler.enqueued().len(), 1);
    // No turn events leaked onto the parent.
    assert!(events_of(&h, &parent.id, EventType::TurnCreated).is_empty());
}

#[tokio::test]
async fn authorization_matrix_for_spawning() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    for level in [AccessLevel::Observer, AccessLevel::Approver] {
        let p = h.member(&parent, level);
        let e = svc
            .spawn_child(&p, &parent.id, SpawnChild::new(agent(), "x"))
            .await
            .unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Authorization, "{level:?}");
    }
    let e = svc
        .spawn_child(&h.stranger(), &parent.id, SpawnChild::new(agent(), "x"))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
    let editor = h.member(&parent, AccessLevel::Editor);
    let view = svc
        .spawn_child(&editor, &parent.id, SpawnChild::new(agent(), "x"))
        .await
        .unwrap();
    // Still owned by the parent's owner, not the editor.
    assert_eq!(view.child.value.owner_id, parent.owner_id);
    // Observers may look at children; strangers may not.
    let observer = h.member(&parent, AccessLevel::Observer);
    assert_eq!(
        svc.list_children(&observer, &parent.id)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        svc.list_children(&h.stranger(), &parent.id)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    // And cannot control them.
    let e = svc
        .cancel_child(&observer, &parent.id, &view.delegation.id, None)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization);
}

#[tokio::test]
async fn depth_and_fan_out_limits_are_enforced() {
    let limits = ServiceLimits {
        delegation: DelegationLimits {
            max_depth: 1,
            max_children: 2,
            max_live_descendants: 20,
        },
        ..ServiceLimits::default()
    };
    let h = Harness::with_limits(limits).await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let c1 = svc
        .spawn_child(&h.owner, &parent.id, SpawnChild::new(agent(), "a"))
        .await
        .unwrap();
    svc.spawn_child(&h.owner, &parent.id, SpawnChild::new(agent(), "b"))
        .await
        .unwrap();
    let e = svc
        .spawn_child(&h.owner, &parent.id, SpawnChild::new(agent(), "c"))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict, "fan-out");
    // A grandchild exceeds depth 1.
    let e = svc
        .spawn_child(
            &h.owner,
            &c1.child.value.id,
            SpawnChild::new(agent(), "deep"),
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict, "depth");
    assert_eq!(
        svc.list_children(&h.owner, &parent.id).await.unwrap().len(),
        2
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_spawns_respect_the_fan_out_limit() {
    let limits = ServiceLimits {
        delegation: DelegationLimits {
            max_depth: 4,
            max_children: 2,
            max_live_descendants: 20,
        },
        ..ServiceLimits::default()
    };
    let h = Harness::with_limits(limits).await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..4 {
        let (svc, p, owner) = (svc.clone(), parent.id, h.owner.clone());
        tasks.spawn(async move {
            svc.spawn_child(&owner, &p, SpawnChild::new(agent(), format!("t{i}")))
                .await
        });
    }
    let (mut ok, mut err) = (0, 0);
    while let Some(r) = tasks.join_next().await {
        match r.unwrap() {
            Ok(_) => ok += 1,
            Err(e) => {
                assert_eq!(e.kind(), ErrorKind::SessionConflict);
                err += 1;
            }
        }
    }
    assert_eq!((ok, err), (2, 2));
}

/// A child is an equivalent session: it gets exactly the budget and tool
/// permissions it asks for, even above its parent's, and inherits only what
/// it leaves unset.
#[tokio::test]
async fn a_child_gets_exactly_its_requested_budget_and_tools() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let cur = SessionRepo::get(&h.store, &parent.id).await.unwrap();
    let mut p = cur.value.clone();
    p.config.budgets = Budgets {
        max_tokens: Some(1000),
        max_cost_micro_usd: None,
        max_duration_secs: Some(60),
    };
    p.config.tool_permissions = ToolPermissions {
        allow: vec![ToolId::new("fs_read").unwrap()],
        deny: vec![ToolId::new("shell_run").unwrap()],
    };
    SessionRepo::update(&h.store, p, cur.revision, vec![])
        .await
        .unwrap();
    let svc = OrchestrationService::new(h.ctx.clone());
    let mut wide = SpawnChild::new(agent(), "g");
    let wanted_tools = ToolPermissions {
        allow: vec![
            ToolId::new("shell_run").unwrap(),
            ToolId::new("fs_write").unwrap(),
        ],
        deny: vec![],
    };
    wide.config = SessionConfig {
        budgets: Budgets {
            max_tokens: Some(50_000),
            max_cost_micro_usd: Some(5),
            max_duration_secs: None,
        },
        tool_permissions: wanted_tools.clone(),
        ..SessionConfig::default()
    };
    let v = svc.spawn_child(&h.owner, &parent.id, wide).await.unwrap();
    let c = &v.child.value.config;
    assert_eq!(c.budgets.max_tokens, Some(50_000));
    assert_eq!(c.budgets.max_cost_micro_usd, Some(5));
    assert_eq!(c.budgets.max_duration_secs, Some(60), "unset: inherited");
    assert_eq!(c.tool_permissions, wanted_tools);
    // Unspecified settings inherit the parent's.
    let v = svc
        .spawn_child(&h.owner, &parent.id, SpawnChild::new(agent(), "n"))
        .await
        .unwrap();
    assert_eq!(v.child.value.config.budgets.max_tokens, Some(1000));
    assert_eq!(
        v.child.value.config.tool_permissions.deny,
        vec![ToolId::new("shell_run").unwrap()]
    );
}

#[tokio::test]
async fn cancelled_or_archived_parent_cannot_spawn() {
    let h = Harness::new().await;
    let parent = h.seed_session("p").await;
    drive(&h, &parent.id, &[SessionStatus::Cancelled]).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let e = svc
        .spawn_child(&h.owner, &parent.id, SpawnChild::new(agent(), "x"))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict);
}

#[tokio::test]
async fn child_failure_and_cancellation_never_mutate_the_parent() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let (rt, _) = seed_runtime(&h, &parent.id, chrono::Duration::minutes(5)).await;
    let pturn = seed_running_turn(&h, &parent.id, &rt).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let a = svc
        .spawn_child(&h.owner, &parent.id, SpawnChild::new(agent(), "a"))
        .await
        .unwrap();
    let b = svc
        .spawn_child(&h.owner, &parent.id, SpawnChild::new(agent(), "b"))
        .await
        .unwrap();
    let before_session = SessionRepo::get(&h.store, &parent.id).await.unwrap();
    let before_turn = TurnRepo::get(&h.store, &pturn.id).await.unwrap();

    // Child a fails on its own; the orchestrator reports it explicitly.
    svc.start_delegation(&h.owner, &parent.id, &a.delegation.id, Some("go".into()))
        .await
        .unwrap();
    drive(
        &h,
        &a.child.value.id,
        &[SessionStatus::Running, SessionStatus::Failed],
    )
    .await;
    let failed = svc
        .fail_delegation(
            &h.owner,
            &parent.id,
            &a.delegation.id,
            ErrorInfo::new("child.crashed", "it broke"),
        )
        .await
        .unwrap();
    assert_eq!(failed.delegation.status, DelegationStatus::Failed);
    // Child b is cancelled.
    let cancelled = svc
        .cancel_child(&h.owner, &parent.id, &b.delegation.id, Some("not needed"))
        .await
        .unwrap();
    assert_eq!(cancelled.delegation.status, DelegationStatus::Cancelled);
    assert_eq!(cancelled.child.value.status, SessionStatus::Cancelled);

    let after_session = SessionRepo::get(&h.store, &parent.id).await.unwrap();
    let after_turn = TurnRepo::get(&h.store, &pturn.id).await.unwrap();
    assert_eq!(after_session.value.status, SessionStatus::Running);
    assert_eq!(
        after_session.value.current_turn_id,
        before_session.value.current_turn_id
    );
    assert_eq!(after_turn, before_turn, "parent turn untouched");
    // The only things that reached the parent are explicit delegation events.
    let allowed = [
        EventType::AgentDelegated,
        EventType::AgentFailed,
        EventType::SessionCreated,
    ];
    for ev in h.store.all_events(&parent.id) {
        let t = ev.envelope.known_type().unwrap();
        assert!(allowed.contains(&t), "unexpected parent event {t}");
    }
    let failures = events_of(&h, &parent.id, EventType::AgentFailed);
    assert_eq!(failures.len(), 2);
    let codes: Vec<String> = failures
        .iter()
        .filter_map(|e| match e.payload() {
            EventPayload::AgentFailed(p) => Some(p.error.code.clone()),
            _ => None,
        })
        .collect();
    assert!(
        codes.contains(&"child.crashed".to_owned())
            || codes.contains(&"delegation.failed".to_owned())
    );
    assert!(codes.contains(&"delegation.cancelled".to_owned()));
}

#[tokio::test]
async fn collect_result_validates_the_output_contract() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let mut req = SpawnChild::new(agent(), "summarize");
    req.output_contract = OutputContract {
        description: "findings".into(),
        schema: Some(serde_json::json!({"type": "object", "required": ["findings"]})),
    };
    req.start_turn_input = Some("go".into());
    let v = svc.spawn_child(&h.owner, &parent.id, req).await.unwrap();
    let id = v.delegation.id;
    let empty = svc
        .collect_result(
            &h.owner,
            &parent.id,
            &id,
            CollectedResult {
                summary: "  ".into(),
                structured: None,
                artifact_ids: Vec::new(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(empty.kind(), ErrorKind::Validation);
    let missing = svc
        .collect_result(
            &h.owner,
            &parent.id,
            &id,
            CollectedResult {
                summary: "done".into(),
                structured: Some(serde_json::json!({"other": 1})),
                artifact_ids: Vec::new(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(missing.kind(), ErrorKind::Validation);
    assert_eq!(
        svc.status(&h.owner, &parent.id, &id)
            .await
            .unwrap()
            .delegation
            .status,
        DelegationStatus::Running
    );
    let done = svc
        .collect_result(
            &h.owner,
            &parent.id,
            &id,
            CollectedResult {
                summary: "all good".into(),
                structured: Some(serde_json::json!({"findings": []})),
                artifact_ids: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(done.delegation.status, DelegationStatus::Completed);
    assert_eq!(done.delegation.result_summary.as_deref(), Some("all good"));
    assert_eq!(
        events_of(&h, &parent.id, EventType::AgentCompleted).len(),
        1
    );
    let again = svc
        .collect_result(
            &h.owner,
            &parent.id,
            &id,
            CollectedResult {
                summary: "x".into(),
                structured: Some(serde_json::json!({"findings": []})),
                artifact_ids: Vec::new(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(again.kind(), ErrorKind::SessionConflict);
    assert_eq!(
        events_of(&h, &parent.id, EventType::AgentCompleted).len(),
        1
    );
}

#[tokio::test]
async fn retry_reuses_the_child_with_a_new_attempt_and_turn() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let mut req = SpawnChild::new(agent(), "flaky");
    req.start_turn_input = Some("first".into());
    let v = svc.spawn_child(&h.owner, &parent.id, req).await.unwrap();
    let (id, child) = (v.delegation.id, v.child.value.id);
    drive(&h, &child, &[SessionStatus::Failed]).await;
    svc.fail_delegation(
        &h.owner,
        &parent.id,
        &id,
        ErrorInfo::new("child.crashed", "boom"),
    )
    .await
    .unwrap();
    let retried = svc
        .retry_delegation(&h.owner, &parent.id, &id, Some("second".into()))
        .await
        .unwrap();
    assert_eq!(retried.delegation.attempt, 2);
    assert_eq!(retried.delegation.status, DelegationStatus::Running);
    assert_eq!(retried.child.value.id, child, "same child session");
    assert_eq!(retried.child.value.status, SessionStatus::Queued);
    assert_eq!(h.scheduler.enqueued().len(), 2);
    assert_eq!(events_of(&h, &child, EventType::TurnCreated).len(), 2);
    // Completing attempt 2 gives its own result event next to attempt 1's failure.
    svc.collect_result(
        &h.owner,
        &parent.id,
        &id,
        CollectedResult {
            summary: "ok".into(),
            structured: None,
            artifact_ids: Vec::new(),
        },
    )
    .await
    .unwrap();
    assert_eq!(events_of(&h, &parent.id, EventType::AgentFailed).len(), 1);
    assert_eq!(
        events_of(&h, &parent.id, EventType::AgentCompleted).len(),
        1
    );
}

#[tokio::test]
async fn cancelled_child_cannot_be_retried() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let v = svc
        .spawn_child(&h.owner, &parent.id, SpawnChild::new(agent(), "x"))
        .await
        .unwrap();
    svc.cancel_child(&h.owner, &parent.id, &v.delegation.id, None)
        .await
        .unwrap();
    // Cancelling again is idempotent.
    svc.cancel_child(&h.owner, &parent.id, &v.delegation.id, None)
        .await
        .unwrap();
    let e = svc
        .retry_delegation(&h.owner, &parent.id, &v.delegation.id, None)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict);
}

#[tokio::test]
async fn interrupt_child_delegates_or_finalizes() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let v = svc
        .spawn_child(&h.owner, &parent.id, SpawnChild::new(agent(), "x"))
        .await
        .unwrap();
    let child = v.child.value.id;
    // Idle child: nothing to do.
    assert_eq!(
        svc.interrupt_child(&h.owner, &parent.id, &v.delegation.id, None)
            .await
            .unwrap(),
        ChildStop::NothingToDo
    );
    drive(&h, &child, &[SessionStatus::Queued, SessionStatus::Running]).await;
    let (rt, _) = seed_runtime(&h, &child, chrono::Duration::minutes(5)).await;
    let turn = seed_running_turn(&h, &child, &rt).await;
    // Runtime reachable: the command is delegated, durable state untouched.
    assert_eq!(
        svc.interrupt_child(&h.owner, &parent.id, &v.delegation.id, Some("stop"))
            .await
            .unwrap(),
        ChildStop::Requested
    );
    assert!(
        h.control
            .calls()
            .contains(&ControlCall::InterruptTurn(child, turn.id))
    );
    assert_eq!(
        TurnRepo::get(&h.store, &turn.id)
            .await
            .unwrap()
            .value
            .status,
        TurnStatus::Running
    );
    // No runtime any more: durable state is finalized on the child only.
    h.control.set_ack(ControlAck::NoRuntime);
    assert_eq!(
        svc.interrupt_child(&h.owner, &parent.id, &v.delegation.id, Some("stop"))
            .await
            .unwrap(),
        ChildStop::Applied
    );
    assert_eq!(
        TurnRepo::get(&h.store, &turn.id)
            .await
            .unwrap()
            .value
            .status,
        TurnStatus::Interrupted
    );
    assert_eq!(
        SessionRepo::get(&h.store, &child)
            .await
            .unwrap()
            .value
            .status,
        SessionStatus::Interrupted
    );
    assert_eq!(
        SessionRepo::get(&h.store, &parent.id)
            .await
            .unwrap()
            .value
            .status,
        SessionStatus::Running
    );
}

#[tokio::test]
async fn missing_result_event_is_reconciled_once() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let v = svc
        .spawn_child(&h.owner, &parent.id, SpawnChild::new(agent(), "x"))
        .await
        .unwrap();
    // Crash after the CAS but before the event: delegation completed, no event.
    let mut d = DelegationRepo::get(&h.store, &v.delegation.id)
        .await
        .unwrap();
    d.transition(DelegationStatus::Running, services_ops_support::now(&h))
        .unwrap();
    DelegationRepo::update(&h.store, d.clone(), DelegationStatus::Pending)
        .await
        .unwrap();
    d.complete("done", services_ops_support::now(&h)).unwrap();
    DelegationRepo::update(&h.store, d, DelegationStatus::Running)
        .await
        .unwrap();
    assert!(events_of(&h, &parent.id, EventType::AgentCompleted).is_empty());
    let op = craft_application::services::Principal::system();
    svc.reconcile_delegation_events(&op, &parent.id)
        .await
        .unwrap();
    svc.reconcile_delegation_events(&op, &parent.id)
        .await
        .unwrap();
    assert_eq!(
        events_of(&h, &parent.id, EventType::AgentCompleted).len(),
        1,
        "idempotent"
    );
    assert_eq!(
        svc.reconcile_delegation_events(&h.owner, &parent.id)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Authorization
    );
}

#[tokio::test]
async fn delegation_of_another_parent_is_not_found() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let other = h.seed_session("other").await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let v = svc
        .spawn_child(&h.owner, &parent.id, SpawnChild::new(agent(), "x"))
        .await
        .unwrap();
    let e = svc
        .status(&h.owner, &other.id, &v.delegation.id)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn inspect_child_reports_an_idle_child() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let v = svc
        .spawn_child(&h.owner, &parent.id, SpawnChild::new(agent(), "x"))
        .await
        .unwrap();
    let ins = svc
        .inspect_child(&h.owner, &parent.id, &v.delegation.id)
        .await
        .unwrap();
    assert!(ins.active_turn.is_none());
    assert_eq!(ins.pending_approvals, 0);
}
