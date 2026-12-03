//! The fenced `StoreGateway`: every write is validated against the durable
//! lease and runtime; stale writers change nothing.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use std::sync::Arc;

use chrono::Duration;
use craft_application::ports::{AppendOptions, PortError, TurnOutcome, WorkerGateway};
use craft_domain::clock::Clock;
use craft_domain::entities::{
    FencingToken, Item, ItemPayload, SideEffectClass, ToolExecution, UserMessage,
};
use craft_domain::ids::{SessionId, TurnId, WorkerId};
use craft_domain::names::ToolId;
use craft_domain::state::{
    ApprovalStatus, ItemStatus, SessionStatus, ToolExecutionStatus, TurnStatus,
};
use craft_runtime::worker::is_fenced;
use support_supervisor::helpers::{approval_request, plain_event};
use support_supervisor::{ScriptedRunner, Stack, StackOptions, World};

/// A session whose runner blocks until cancelled; returns its live token.
async fn blocked_session(
    world: &World,
    stack: &Stack,
    runner: &Arc<ScriptedRunner>,
    nth: usize,
) -> (SessionId, TurnId, FencingToken) {
    let session = stack.create_session(world).await;
    let turn = stack.start_turn(world, session, "work").await;
    runner.wait_started(nth).await;
    let token = runner
        .log()
        .into_iter()
        .find(|r| r.session == session)
        .expect("run recorded")
        .token;
    (session, turn, token)
}

fn item(world: &World, session: SessionId, turn: TurnId, ordinal: u64) -> Item {
    Item::new(
        session,
        turn,
        craft_domain::sequence::Ordinal::new(ordinal).unwrap(),
        ItemPayload::UserMessage(UserMessage {
            text: "x".into(),
            author: None,
            file_references: Vec::new(),
        }),
        world.clock.now(),
    )
}

#[tokio::test]
async fn heartbeat_renews_the_lease_and_never_creates_a_durable_event() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let (session, _turn, token) = blocked_session(&world, &stack, &runner, 1).await;

    let before = stack.events(session).await.len();
    let first = stack.ports.leases.get(&session).await.unwrap().unwrap();
    world.clock.advance(Duration::seconds(20));
    let renewed = stack
        .gateway
        .heartbeat(&token, None, Some("op".into()))
        .await
        .unwrap();
    assert!(renewed.expires_at > first.expires_at);
    assert_eq!(
        renewed.expires_at,
        world.clock.now() + stack.gateway.config().lease_ttl
    );

    let rt = stack.ports.runtimes.get(&token.runtime_id).await.unwrap();
    assert_eq!(rt.heartbeat_at, Some(world.clock.now()));
    assert_eq!(
        stack.events(session).await.len(),
        before,
        "no event per heartbeat"
    );
    let worker = stack.ports.workers.get(&token.worker_id).await.unwrap();
    assert_eq!(worker.health.last_heartbeat_at, Some(world.clock.now()));
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_stale_generation_is_fenced_on_every_method_and_writes_nothing() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let (session, turn, old) = blocked_session(&world, &stack, &runner, 1).await;

    // Replace the runtime: Recovering, then a fenced generation bump.
    let mut rt = stack.ports.runtimes.get(&old.runtime_id).await.unwrap();
    rt.begin_recovery().unwrap();
    stack
        .ports
        .runtimes
        .update(rt.clone(), rt.generation)
        .await
        .unwrap();
    let replacement = WorkerId::new();
    let bumped = stack
        .ports
        .runtimes
        .bump_generation(&old.runtime_id, rt.generation, replacement)
        .await
        .unwrap();
    assert_eq!(bumped.generation.get(), old.generation.get() + 1);

    let events_before = stack.events(session).await.len();
    let gw = &stack.gateway;
    let e = gw
        .publish_events(
            &old,
            vec![plain_event(&world.clock, session)],
            AppendOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(is_fenced(&e), "publish: {e}");
    assert!(is_fenced(
        &gw.heartbeat(&old, None, None).await.unwrap_err()
    ));
    assert!(is_fenced(&gw.load_resume_context(&old).await.unwrap_err()));
    assert!(is_fenced(
        &gw.put_item(&old, item(&world, session, turn, 9))
            .await
            .unwrap_err()
    ));
    assert!(is_fenced(
        &gw.finish_turn(&old, &turn, TurnOutcome::Interrupted)
            .await
            .unwrap_err()
    ));
    assert!(is_fenced(&gw.release(&old).await.unwrap_err()));
    assert_eq!(
        stack.events(session).await.len(),
        events_before,
        "nothing was written"
    );
    assert_eq!(stack.turn_status(turn).await, TurnStatus::Running);
    stack.shutdown_all().await;
}

#[tokio::test]
async fn lease_expiry_is_exclusive_at_the_boundary() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let (session, _turn, token) = blocked_session(&world, &stack, &runner, 1).await;
    let lease = stack.ports.leases.get(&session).await.unwrap().unwrap();

    world
        .clock
        .set(lease.expires_at - Duration::milliseconds(1));
    stack
        .gateway
        .publish_events(
            &token,
            vec![plain_event(&world.clock, session)],
            AppendOptions::default(),
        )
        .await
        .expect("one millisecond before expiry the lease is still live");

    world.clock.set(lease.expires_at);
    let err = stack
        .gateway
        .publish_events(
            &token,
            vec![plain_event(&world.clock, session)],
            AppendOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(is_fenced(&err), "at expiry the writer is fenced: {err}");
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_token_cannot_write_another_session() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let (a, a_turn, token_a) = blocked_session(&world, &stack, &runner, 1).await;
    let (b, b_turn, token_b) = blocked_session(&world, &stack, &runner, 2).await;
    assert_ne!(a, b);
    let gw = &stack.gateway;
    let b_events = stack.events(b).await.len();

    // Events naming session B under token A.
    let e = gw
        .publish_events(
            &token_a,
            vec![plain_event(&world.clock, b)],
            AppendOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(is_fenced(&e));
    // Records of session B under token A.
    assert!(is_fenced(
        &gw.put_item(&token_a, item(&world, b, b_turn, 7))
            .await
            .unwrap_err()
    ));
    let tool = ToolExecution::request(
        b,
        b_turn,
        ToolId::new("shell.exec").unwrap(),
        serde_json::json!({}),
        world.clock.now(),
    );
    assert!(is_fenced(
        &gw.put_tool_execution(&token_a, tool, None)
            .await
            .unwrap_err()
    ));
    // Turn of session B under token A.
    assert!(is_fenced(
        &gw.finish_turn(&token_a, &b_turn, TurnOutcome::Interrupted)
            .await
            .unwrap_err()
    ));
    // Approval of session B requested under token A, and read under token A.
    let req = approval_request(&world.clock, &token_b, b_turn);
    assert!(is_fenced(
        &gw.request_approval(&token_a, req.clone())
            .await
            .unwrap_err()
    ));
    let approval = gw.request_approval(&token_b, req).await.unwrap();
    assert!(is_fenced(
        &gw.get_approval(&token_a, &approval.id).await.unwrap_err()
    ));

    assert_eq!(
        stack.events(b).await.len(),
        b_events + 2,
        "only B's own approval request and its status change"
    );
    assert_eq!(
        stack.turn_status(b_turn).await,
        TurnStatus::WaitingForApproval
    );
    assert_eq!(
        stack.turn_status(a_turn).await,
        TurnStatus::Running,
        "A untouched"
    );
    stack.shutdown_all().await;
}

#[tokio::test]
async fn terminal_records_are_never_replaced_by_older_state() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let (session, turn, token) = blocked_session(&world, &stack, &runner, 1).await;
    let gw = &stack.gateway;
    let now = world.clock.now();

    // Tool execution: Requested -> Running -> Completed; a late Running write
    // (older state) must not undo the recorded result.
    let mut tool = ToolExecution::request(
        session,
        turn,
        ToolId::new("fs.read").unwrap(),
        serde_json::json!({}),
        now,
    );
    tool.classify(SideEffectClass::PureReadOnly).unwrap();
    gw.put_tool_execution(&token, tool.clone(), None)
        .await
        .unwrap();
    let requested = tool.clone();
    tool.start(token.runtime_id, now).unwrap();
    gw.put_tool_execution(&token, tool.clone(), Some(ToolExecutionStatus::Requested))
        .await
        .unwrap();
    let running = tool.clone();
    tool.complete(now).unwrap();
    gw.put_tool_execution(&token, tool.clone(), Some(ToolExecutionStatus::Running))
        .await
        .unwrap();
    gw.put_tool_execution(&token, running, Some(ToolExecutionStatus::Requested))
        .await
        .unwrap();
    gw.put_tool_execution(&token, requested, None)
        .await
        .unwrap();
    let stored = stack.ports.tool_executions.get(&tool.id).await.unwrap();
    assert_eq!(stored.status, ToolExecutionStatus::Completed);

    // Items: a settled item is not replaced by an in-progress version.
    let ordinal = stack.ports.items.next_ordinal(&session).await.unwrap();
    let mut it = item(&world, session, turn, ordinal.get());
    gw.put_item(&token, it.clone()).await.unwrap();
    let created = it.clone();
    it.complete(None, now).unwrap();
    gw.put_item(&token, it.clone()).await.unwrap();
    gw.put_item(&token, created).await.unwrap();
    assert_eq!(
        stack.ports.items.get(&it.id).await.unwrap().value.status,
        ItemStatus::Completed
    );
    stack.shutdown_all().await;
}

#[tokio::test]
async fn finish_turn_is_atomic_and_idempotent() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let (session, turn, token) = blocked_session(&world, &stack, &runner, 1).await;

    let outcome = TurnOutcome::Completed {
        usage: Default::default(),
        cost_micro_usd: 0,
    };
    stack
        .gateway
        .finish_turn(&token, &turn, outcome.clone())
        .await
        .unwrap();
    assert_eq!(stack.turn_status(turn).await, TurnStatus::Completed);
    assert_eq!(
        stack.session_status(session).await,
        SessionStatus::Completed
    );
    let execs = stack
        .ports
        .executions
        .list_by_session(&session, &craft_application::ports::PageRequest::first(10))
        .await
        .unwrap();
    assert_eq!(
        execs.items[0].value.status,
        craft_domain::state::ExecutionStatus::Completed
    );
    // Re-delivery (e.g. after a lost reply) is a no-op, not an error.
    stack
        .gateway
        .finish_turn(&token, &turn, outcome)
        .await
        .unwrap();
    assert_eq!(stack.count_events(session, "turn.completed").await, 1);
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_store_outage_is_not_mistaken_for_a_lost_lease() {
    use support_supervisor::FaultyUow;
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let (session, turn, token) = blocked_session(&world, &stack, &runner, 1).await;
    // A second gateway over the same store whose commits fail once.
    let uow = FaultyUow::new(world.ports().uow.clone());
    uow.fail_next(1, PortError::Unavailable("db down".into()));
    let mut ports = world.ports();
    ports.uow = uow.clone();
    let gw = craft_runtime::worker::StoreGateway::new(
        ports,
        support_supervisor::helpers::factory(&world.clock),
        craft_runtime::worker::GatewayConfig::default(),
    );
    let err = gw
        .finish_turn(&token, &turn, TurnOutcome::Interrupted)
        .await
        .unwrap_err();
    assert!(err.is_transient(), "{err}");
    assert!(!is_fenced(&err));
    assert_eq!(
        stack.turn_status(turn).await,
        TurnStatus::Running,
        "nothing changed"
    );
    // The retry succeeds: the token was never invalidated.
    gw.finish_turn(&token, &turn, TurnOutcome::Interrupted)
        .await
        .unwrap();
    assert_eq!(stack.turn_status(turn).await, TurnStatus::Interrupted);
    let _ = session;
    stack.shutdown_all().await;
}

#[tokio::test]
async fn requesting_an_approval_parks_the_turn_durably() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let (session, turn, token) = blocked_session(&world, &stack, &runner, 1).await;

    let approval = stack
        .gateway
        .request_approval(&token, approval_request(&world.clock, &token, turn))
        .await
        .unwrap();
    assert_eq!(approval.status, ApprovalStatus::Pending);
    assert_eq!(
        stack.session_status(session).await,
        SessionStatus::WaitingForApproval
    );
    assert_eq!(
        stack.turn_status(turn).await,
        TurnStatus::WaitingForApproval
    );
    assert_eq!(stack.count_events(session, "permission.requested").await, 1);
    let read = stack
        .gateway
        .get_approval(&token, &approval.id)
        .await
        .unwrap();
    assert_eq!(read.id, approval.id);
    stack.shutdown_all().await;
}
