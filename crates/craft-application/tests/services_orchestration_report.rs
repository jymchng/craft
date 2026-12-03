//! Child result reporting: settling delegations from durable child state,
//! exactly-once parent notification and wake-ups, in-turn delivery claims,
//! cascades, and delegation to existing children.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod services_ops_support;

use craft_application::ports::{DelegationRepo, ItemRepo, PageRequest, SessionRepo, TurnRepo};
use craft_application::services::ErrorKind;
use craft_application::services::orchestration::{
    ChildOutcome, DelegateTask, InTurnResult, OrchestrationService, SpawnChild,
};
use craft_application::services::testing::Harness;
use craft_domain::entities::{
    AssistantMessage, DelegationContext, DelegationOrigin, ErrorInfo, Item, ItemPayload,
    OutputContract, ResultDelivery, Session, StreamingText, TokenUsage, Turn,
};
use craft_domain::events::{EventPayload, EventType};
use craft_domain::ids::{RuntimeId, SessionId, ToolExecutionId};
use craft_domain::names::AgentId;
use craft_domain::state::{DelegationStatus, SessionStatus, TurnStatus};
use services_ops_support::{drive, events_of, now, restarted_ctx, seed_running_turn, seed_runtime};

fn agent() -> AgentId {
    AgentId::new("researcher").unwrap()
}

async fn parent_running(h: &Harness) -> Session {
    let p = h.seed_session("parent").await;
    drive(h, &p.id, &[SessionStatus::Queued, SessionStatus::Running]).await
}

/// Spawn a started child with `delivery`.
async fn spawn(
    h: &Harness,
    svc: &OrchestrationService,
    parent: &SessionId,
    delivery: ResultDelivery,
    origin: Option<DelegationOrigin>,
) -> (craft_domain::ids::DelegationId, SessionId) {
    let mut req = SpawnChild::new(agent(), "look into it");
    req.start_turn_input = Some("look into it".into());
    req.delivery = delivery;
    req.origin = origin;
    let view = svc.spawn_child(&h.owner, parent, req).await.unwrap();
    assert_eq!(view.delegation.status, DelegationStatus::Running);
    (view.delegation.id, view.child.value.id)
}

async fn child_turn(h: &Harness, child: &SessionId) -> craft_application::ports::Versioned<Turn> {
    TurnRepo::list_by_session(&h.store, child, &PageRequest::first(10))
        .await
        .unwrap()
        .items
        .into_iter()
        .next()
        .expect("the delegated turn")
}

/// End the child's delegated turn: completed with `text` as its final
/// assistant message, or failed with `error`.
async fn finish_child(h: &Harness, child: &SessionId, end: Result<&str, ErrorInfo>) {
    let t = now(h);
    let stored = child_turn(h, child).await;
    let mut turn = stored.value.clone();
    turn.start(RuntimeId::new(), t).unwrap();
    match end {
        Ok(text) => {
            let ordinal = ItemRepo::next_ordinal(&h.store, child).await.unwrap();
            let mut item = Item::new(
                *child,
                turn.id,
                ordinal,
                ItemPayload::AssistantMessage(AssistantMessage {
                    content: StreamingText::partial(),
                    model: None,
                }),
                t,
            );
            item.complete(Some(text.to_owned()), t).unwrap();
            ItemRepo::append(&h.store, item).await.unwrap();
            turn.complete(TokenUsage::default(), 0, t).unwrap();
        }
        Err(e) => turn.fail(e, t).unwrap(),
    }
    TurnRepo::update(&h.store, turn, stored.revision)
        .await
        .unwrap();
}

fn turns_of(h: &Harness, session: &SessionId) -> usize {
    events_of(h, session, EventType::TurnCreated).len()
}

#[tokio::test]
async fn a_completed_child_is_reported_once_and_notify_does_not_wake() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let (dlg, child) = spawn(&h, &svc, &parent.id, ResultDelivery::Notify, None).await;

    // Not final yet: nothing happens.
    assert_eq!(svc.report_child(&child).await.unwrap(), 0);

    finish_child(&h, &child, Ok("All call sites are in src/a.rs.")).await;
    let before = SessionRepo::get(&h.store, &parent.id).await.unwrap().value;
    assert_eq!(svc.report_child(&child).await.unwrap(), 1);
    // Repeated triggers (outbox redelivery, startup scan) are no-ops.
    assert_eq!(svc.report_child(&child).await.unwrap(), 0);
    assert_eq!(svc.reconcile_active_delegations().await.unwrap(), 0);

    let d = DelegationRepo::get(&h.store, &dlg).await.unwrap();
    assert_eq!(d.status, DelegationStatus::Completed);
    assert_eq!(
        d.result_summary.as_deref(),
        Some("All call sites are in src/a.rs.")
    );
    let completed = events_of(&h, &parent.id, EventType::AgentCompleted);
    assert_eq!(completed.len(), 1);
    assert!(matches!(
        completed[0].payload(),
        EventPayload::AgentCompleted(p) if p.delegation_id == dlg && p.summary.contains("src/a.rs")
    ));
    // `notify`: the parent's own state is untouched.
    let after = SessionRepo::get(&h.store, &parent.id).await.unwrap().value;
    assert_eq!(after.status, before.status);
    assert_eq!(after.current_turn_id, before.current_turn_id);
    assert_eq!(turns_of(&h, &parent.id), 0);
}

#[tokio::test]
async fn a_failed_child_reports_agent_failed_with_its_error() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let (dlg, child) = spawn(&h, &svc, &parent.id, ResultDelivery::Notify, None).await;
    finish_child(&h, &child, Err(ErrorInfo::new("provider.error", "refused"))).await;
    assert_eq!(svc.report_child(&child).await.unwrap(), 1);
    let d = DelegationRepo::get(&h.store, &dlg).await.unwrap();
    assert_eq!(d.status, DelegationStatus::Failed);
    assert_eq!(d.result_error.unwrap().code, "provider.error");
    let failed = events_of(&h, &parent.id, EventType::AgentFailed);
    assert_eq!(failed.len(), 1);
    assert!(matches!(
        failed[0].payload(),
        EventPayload::AgentFailed(p) if p.error.code == "provider.error"
    ));
}

#[tokio::test]
async fn wake_parent_queues_exactly_one_parent_turn_with_the_result() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    drive(&h, &parent.id, &[SessionStatus::Completed]).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let (dlg, child) = spawn(&h, &svc, &parent.id, ResultDelivery::WakeParent, None).await;
    finish_child(&h, &child, Ok("done: 3 files")).await;

    assert_eq!(svc.report_child(&child).await.unwrap(), 1);
    assert_eq!(svc.report_child(&child).await.unwrap(), 0);
    assert_eq!(turns_of(&h, &parent.id), 1, "one wake turn");

    let wake = TurnRepo::list_by_session(&h.store, &parent.id, &PageRequest::first(10))
        .await
        .unwrap()
        .items
        .remove(0)
        .value;
    assert_eq!(wake.status, TurnStatus::Queued);
    let input = ItemRepo::get(&h.store, &wake.input_item_id.unwrap())
        .await
        .unwrap()
        .value;
    assert!(matches!(
        &input.payload,
        ItemPayload::AgentResult(r) if r.delegation_id == dlg
            && r.status == DelegationStatus::Completed
            && r.summary == "done: 3 files"
    ));
    let p = SessionRepo::get(&h.store, &parent.id).await.unwrap().value;
    assert_eq!(p.status, SessionStatus::Queued);
}

#[tokio::test]
async fn a_crash_between_notification_and_settlement_is_recovered_once() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    drive(&h, &parent.id, &[SessionStatus::Completed]).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let (dlg, child) = spawn(&h, &svc, &parent.id, ResultDelivery::WakeParent, None).await;
    finish_child(&h, &child, Ok("result")).await;
    let running = DelegationRepo::get(&h.store, &dlg).await.unwrap();
    assert_eq!(svc.report_child(&child).await.unwrap(), 1);
    // Simulate the crash: the event and the wake turn are durable, the
    // delegation compare-and-set never happened.
    DelegationRepo::update(&h.store, running, DelegationStatus::Completed)
        .await
        .unwrap();
    assert_eq!(
        DelegationRepo::get(&h.store, &dlg).await.unwrap().status,
        DelegationStatus::Running
    );

    // A restarted daemon's scan finishes the job without duplicates.
    let restarted = OrchestrationService::new(restarted_ctx(&h));
    assert_eq!(restarted.reconcile_active_delegations().await.unwrap(), 1);
    assert_eq!(restarted.reconcile_active_delegations().await.unwrap(), 0);
    assert_eq!(
        DelegationRepo::get(&h.store, &dlg).await.unwrap().status,
        DelegationStatus::Completed
    );
    assert_eq!(
        events_of(&h, &parent.id, EventType::AgentCompleted).len(),
        1
    );
    assert_eq!(turns_of(&h, &parent.id), 1);
}

#[tokio::test]
async fn structured_results_are_validated_against_the_contract() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let contract = OutputContract {
        description: "files".into(),
        schema: Some(serde_json::json!({"type": "object", "required": ["files"]})),
    };
    let mut ok = SpawnChild::new(agent(), "list files");
    ok.output_contract = contract.clone();
    ok.start_turn_input = Some("list files".into());
    let ok = svc.spawn_child(&h.owner, &parent.id, ok).await.unwrap();
    let mut bad = SpawnChild::new(agent(), "list files again");
    bad.output_contract = contract;
    bad.start_turn_input = Some("list files".into());
    let bad = svc.spawn_child(&h.owner, &parent.id, bad).await.unwrap();

    finish_child(
        &h,
        &ok.child.value.id,
        Ok("Found them.\n```json\n{\"files\": [\"a.rs\"]}\n```"),
    )
    .await;
    finish_child(&h, &bad.child.value.id, Ok("{\"other\": 1}")).await;
    svc.report_child(&ok.child.value.id).await.unwrap();
    svc.report_child(&bad.child.value.id).await.unwrap();

    let ok = DelegationRepo::get(&h.store, &ok.delegation.id)
        .await
        .unwrap();
    assert_eq!(ok.status, DelegationStatus::Completed);
    assert_eq!(
        ok.result_structured,
        Some(serde_json::json!({"files": ["a.rs"]}))
    );
    let bad = DelegationRepo::get(&h.store, &bad.delegation.id)
        .await
        .unwrap();
    assert_eq!(bad.status, DelegationStatus::Failed);
    assert_eq!(bad.result_error.unwrap().code, "delegation.invalid_output");
}

#[tokio::test]
async fn an_in_turn_claim_suppresses_the_wake() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let (rt, _) = seed_runtime(&h, &parent.id, chrono::Duration::seconds(60)).await;
    let pturn = seed_running_turn(&h, &parent.id, &rt).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let origin = DelegationOrigin {
        turn_id: pturn.id,
        tool_execution_id: Some(ToolExecutionId::new()),
    };
    let (dlg, child) = spawn(
        &h,
        &svc,
        &parent.id,
        ResultDelivery::AwaitInTurn,
        Some(origin),
    )
    .await;
    assert_eq!(
        svc.take_in_turn_result(&h.owner, &parent.id, &dlg)
            .await
            .unwrap(),
        InTurnResult::Pending
    );
    finish_child(&h, &child, Ok("in turn")).await;
    // The parent turn still executes: the reporter leaves delivery to the
    // waiting tool.
    svc.report_child(&child).await.unwrap();
    assert_eq!(turns_of(&h, &parent.id), 0);
    let taken = svc
        .take_in_turn_result(&h.owner, &parent.id, &dlg)
        .await
        .unwrap();
    assert!(
        matches!(taken, InTurnResult::Claimed(ChildOutcome::Completed(r)) if r.summary == "in turn")
    );
    // The parent turn ends: the result was consumed, nothing wakes.
    svc.parent_turn_ended(&parent.id, &pturn.id, TurnStatus::Completed)
        .await
        .unwrap();
    assert_eq!(turns_of(&h, &parent.id), 0);
    assert_eq!(
        events_of(&h, &parent.id, EventType::AgentCompleted).len(),
        1
    );
}

#[tokio::test]
async fn an_unconsumed_in_turn_result_wakes_the_parent_when_its_turn_ends() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let (rt, _) = seed_runtime(&h, &parent.id, chrono::Duration::seconds(60)).await;
    let pturn = seed_running_turn(&h, &parent.id, &rt).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let origin = DelegationOrigin {
        turn_id: pturn.id,
        tool_execution_id: Some(ToolExecutionId::new()),
    };
    let (dlg, child) = spawn(
        &h,
        &svc,
        &parent.id,
        ResultDelivery::AwaitInTurn,
        Some(origin),
    )
    .await;
    finish_child(&h, &child, Ok("late")).await;
    svc.report_child(&child).await.unwrap();
    assert_eq!(turns_of(&h, &parent.id), 0);

    // The tool gave up waiting and the parent turn ended (Dekker side 2).
    let t = now(&h);
    let stored = TurnRepo::get(&h.store, &pturn.id).await.unwrap();
    let mut ended = stored.value.clone();
    ended.complete(TokenUsage::default(), 0, t).unwrap();
    TurnRepo::update(&h.store, ended, stored.revision)
        .await
        .unwrap();
    assert_eq!(
        svc.parent_turn_ended(&parent.id, &pturn.id, TurnStatus::Completed)
            .await
            .unwrap(),
        1
    );
    svc.parent_turn_ended(&parent.id, &pturn.id, TurnStatus::Completed)
        .await
        .unwrap();
    assert_eq!(turns_of(&h, &parent.id), 1, "one wake turn");
    // The tool, if it polled now, would learn the result went elsewhere.
    assert_eq!(
        svc.take_in_turn_result(&h.owner, &parent.id, &dlg)
            .await
            .unwrap(),
        InTurnResult::DeliveredByWake
    );
}

#[tokio::test]
async fn cancelling_the_parent_session_cascades_to_active_children() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let (dlg, child) = spawn(&h, &svc, &parent.id, ResultDelivery::Notify, None).await;
    assert_eq!(svc.parent_session_cancelled(&parent.id).await.unwrap(), 1);
    assert_eq!(svc.parent_session_cancelled(&parent.id).await.unwrap(), 0);
    let d = DelegationRepo::get(&h.store, &dlg).await.unwrap();
    assert_eq!(d.status, DelegationStatus::Cancelled);
    assert_eq!(
        SessionRepo::get(&h.store, &child)
            .await
            .unwrap()
            .value
            .status,
        SessionStatus::Cancelled
    );
    assert_eq!(
        child_turn(&h, &child).await.value.status,
        TurnStatus::Cancelled
    );
    assert_eq!(events_of(&h, &parent.id, EventType::AgentFailed).len(), 1);
}

#[tokio::test]
async fn a_cancelled_parent_turn_cancels_the_children_it_spawned() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let (rt, _) = seed_runtime(&h, &parent.id, chrono::Duration::seconds(60)).await;
    let pturn = seed_running_turn(&h, &parent.id, &rt).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let origin = DelegationOrigin {
        turn_id: pturn.id,
        tool_execution_id: Some(ToolExecutionId::new()),
    };
    let (mine, _) = spawn(
        &h,
        &svc,
        &parent.id,
        ResultDelivery::WakeParent,
        Some(origin),
    )
    .await;
    let (other, _) = spawn(&h, &svc, &parent.id, ResultDelivery::Notify, None).await;
    // Interrupt keeps children; cancel cascades.
    svc.parent_turn_ended(&parent.id, &pturn.id, TurnStatus::Interrupted)
        .await
        .unwrap();
    assert_eq!(
        DelegationRepo::get(&h.store, &mine).await.unwrap().status,
        DelegationStatus::Running
    );
    svc.parent_turn_ended(&parent.id, &pturn.id, TurnStatus::Cancelled)
        .await
        .unwrap();
    assert_eq!(
        DelegationRepo::get(&h.store, &mine).await.unwrap().status,
        DelegationStatus::Cancelled
    );
    assert_eq!(
        DelegationRepo::get(&h.store, &other).await.unwrap().status,
        DelegationStatus::Running
    );
}

#[tokio::test]
async fn a_repeated_tool_call_returns_the_same_delegation() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let origin = Some(DelegationOrigin {
        turn_id: craft_domain::ids::TurnId::new(),
        tool_execution_id: Some(ToolExecutionId::new()),
    });
    let (a, _) = spawn(&h, &svc, &parent.id, ResultDelivery::WakeParent, origin).await;
    let (b, _) = spawn(&h, &svc, &parent.id, ResultDelivery::WakeParent, origin).await;
    assert_eq!(a, b);
    assert_eq!(
        svc.list_children(&h.owner, &parent.id).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn delegating_to_an_existing_child_runs_a_new_delegation() {
    let h = Harness::new().await;
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let (first, child) = spawn(&h, &svc, &parent.id, ResultDelivery::Notify, None).await;
    let task = DelegateTask {
        task_description: "now the tests".into(),
        input_context: DelegationContext::default(),
        output_contract: OutputContract::default(),
        delivery: ResultDelivery::Notify,
        timeout_secs: None,
    };
    // Busy: the first delegation is still active.
    let busy = svc
        .delegate_existing(&h.owner, &parent.id, &child, task.clone())
        .await
        .unwrap_err();
    assert_eq!(busy.kind(), ErrorKind::SessionConflict);

    finish_child(&h, &child, Ok("first done")).await;
    svc.report_child(&child).await.unwrap();
    drive(
        &h,
        &child,
        &[SessionStatus::Running, SessionStatus::Completed],
    )
    .await;
    let second = svc
        .delegate_existing(&h.owner, &parent.id, &child, task)
        .await
        .unwrap();
    assert_ne!(second.delegation.id, first);
    assert_eq!(second.delegation.status, DelegationStatus::Running);
    assert_eq!(second.delegation.child_session_id, child);
    let turns = TurnRepo::list_by_session(&h.store, &child, &PageRequest::first(10))
        .await
        .unwrap()
        .items;
    assert_eq!(turns.len(), 2, "a new delegated turn on the same child");

    // A session that is not a child of the parent is refused.
    let stranger = h.seed_session("stranger").await;
    let err = svc
        .delegate_existing(
            &h.owner,
            &parent.id,
            &stranger.id,
            DelegateTask {
                task_description: "x".into(),
                input_context: DelegationContext::default(),
                output_contract: OutputContract::default(),
                delivery: ResultDelivery::Notify,
                timeout_secs: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
}
