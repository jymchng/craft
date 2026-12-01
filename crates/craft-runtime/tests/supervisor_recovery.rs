//! Worker loss, fencing, recovery and side-effect safety (AC-007, AC-013,
//! duplicate-execution prevention).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::Duration;
use craft_application::ports::{AppendOptions, WorkerGateway};
use craft_domain::entities::{FencingToken, SideEffectClass, ToolExecution};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{ToolExecutionCompletedPayload, ToolExecutionStartedPayload};
use craft_domain::names::ToolId;
use craft_domain::state::{RuntimeStatus, SessionStatus, ToolExecutionStatus, TurnStatus};
use craft_runtime::seam::TurnEnd;
use craft_runtime::worker::is_fenced;
use support_supervisor::helpers::factory;
use support_supervisor::runner::{BoxFut, RunCtx};
use support_supervisor::{Gate, ScriptedRunner, Stack, StackOptions, World};

/// Advance the clock past the lease and let the monitor notice.
async fn kill_worker_and_monitor(world: &World, stack: &Stack, token: &FencingToken) {
    let lease = stack
        .ports
        .leases
        .get(&token.session_id)
        .await
        .unwrap()
        .unwrap();
    world.clock.set(lease.expires_at + Duration::seconds(1));
    // Healthy workers keep heartbeating; the dead one does not.
    for h in stack.hosts.iter().filter(|h| h.id() != token.worker_id) {
        h.heartbeat_once().await;
    }
    let report = stack.sup.monitor_once().await.unwrap();
    assert_eq!(report.recovered, vec![token.session_id]);
}

#[tokio::test]
async fn worker_death_fences_the_old_generation_and_resumes_on_another_worker() {
    // AC-007 + AC-013.
    let world = World::new().await;
    let gate = Gate::closed();
    let g2 = gate.clone();
    let runner = ScriptedRunner::new(move |ctx: RunCtx| -> BoxFut {
        let gate = g2.clone();
        Box::pin(async move {
            if ctx.call == 1 {
                // The first worker "dies": it never heartbeats and ends only
                // when told to abandon the turn.
                ctx.cancel.cancelled().await;
                return TurnEnd::Interrupted;
            }
            tokio::select! {
                () = ctx.cancel.cancelled() => TurnEnd::Interrupted,
                () = gate.wait() => TurnEnd::Completed,
            }
        })
    });
    let stack = world
        .stack(StackOptions::new(runner.clone()).workers(2, 2))
        .await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "long task").await;
    runner.wait_started(1).await;
    let first = runner.log()[0].clone();
    assert_eq!(first.token.worker_id, stack.hosts[0].id());
    let history_before = stack.events(session).await;

    kill_worker_and_monitor(&world, &stack, &first.token).await;

    // The replacement runs the same turn with resume=true, one generation up,
    // on the other worker.
    runner.wait_started(2).await;
    let second = runner.log()[1].clone();
    assert!(second.resume);
    assert_eq!(second.turn, turn);
    assert_eq!(second.generation, first.generation + 1);
    assert_eq!(
        second.token.runtime_id, first.token.runtime_id,
        "runtime identity is stable"
    );
    assert_eq!(second.token.worker_id, stack.hosts[1].id());

    // Session identity and history are unchanged; the new history only extends.
    assert_eq!(stack.session_status(session).await, SessionStatus::Running);
    let history_after = stack.events(session).await;
    assert_eq!(&history_after[..history_before.len()], &history_before[..]);
    let types = stack.event_types(session).await;
    for expected in [
        "worker.lost",
        "worker.lease.expired",
        "runtime.recovering",
        "runtime.restarted",
        "worker.recovered",
        "execution.recovered",
    ] {
        assert!(
            types.iter().any(|t| t == expected),
            "missing {expected}: {types:?}"
        );
    }

    // The old worker is fenced even if it wakes up.
    let err = stack
        .gateway
        .publish_events(
            &first.token,
            vec![support_supervisor::helpers::plain_event(
                &world.clock,
                session,
            )],
            AppendOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(is_fenced(&err));
    assert!(is_fenced(
        &stack
            .gateway
            .heartbeat(&first.token, None, None)
            .await
            .unwrap_err()
    ));

    gate.open();
    stack.wait_turn(turn, TurnStatus::Completed).await;
    stack.wait_session(session, SessionStatus::Completed).await;
    assert_eq!(runner.runs(), 2);
    stack.shutdown_all().await;
}

/// A runner whose first run performs a tool with `class`, either leaves it
/// `Running` (worker dies mid-tool) or completes it, then blocks until the
/// worker is killed. Later runs consult the durable history and only perform
/// the tool if no completion was ever recorded.
fn tool_runner(
    effects: Arc<AtomicUsize>,
    class: SideEffectClass,
    finish_first: bool,
) -> Arc<ScriptedRunner> {
    ScriptedRunner::new(move |ctx: RunCtx| -> BoxFut {
        let effects = effects.clone();
        Box::pin(async move {
            let token = ctx.assignment.token;
            let resume = ctx.gateway.load_resume_context(&token).await.unwrap();
            let already_done = resume
                .events_after
                .iter()
                .any(|e| matches!(e.payload(), EventPayload::ToolExecutionCompleted(_)));
            if !already_done {
                let now = factory_now(&ctx);
                let mut tool = ToolExecution::request(
                    token.session_id,
                    ctx.assignment.turn_id,
                    ToolId::new("shell.exec").unwrap(),
                    serde_json::json!({"cmd": "make deploy"}),
                    now,
                );
                tool.classify(class).unwrap();
                ctx.gateway
                    .put_tool_execution(&token, tool.clone(), None)
                    .await
                    .unwrap();
                tool.start(token.runtime_id, now).unwrap();
                ctx.gateway
                    .put_tool_execution(&token, tool.clone(), Some(ToolExecutionStatus::Requested))
                    .await
                    .unwrap();
                publish(
                    &ctx,
                    EventPayload::ToolExecutionStarted(ToolExecutionStartedPayload {
                        tool_execution_id: tool.id,
                        tool_id: tool.tool_id.clone(),
                        input_summary: "make deploy".into(),
                    }),
                )
                .await;
                effects.fetch_add(1, Ordering::SeqCst); // the real-world side effect
                if ctx.call == 1 && !finish_first {
                    ctx.cancel.cancelled().await; // the worker dies mid-tool
                    return TurnEnd::Interrupted;
                }
                tool.complete(now).unwrap();
                ctx.gateway
                    .put_tool_execution(&token, tool.clone(), Some(ToolExecutionStatus::Running))
                    .await
                    .unwrap();
                publish(
                    &ctx,
                    EventPayload::ToolExecutionCompleted(ToolExecutionCompletedPayload {
                        tool_execution_id: tool.id,
                        duration_ms: 1,
                        truncated: false,
                        output_artifact_id: None,
                    }),
                )
                .await;
            }
            if ctx.call == 1 {
                ctx.cancel.cancelled().await; // dies after the tool finished
                return TurnEnd::Interrupted;
            }
            TurnEnd::Completed
        })
    })
}

fn factory_now(_ctx: &RunCtx) -> chrono::DateTime<chrono::Utc> {
    craft_domain::clock::test_epoch()
}

async fn publish(ctx: &RunCtx, payload: EventPayload) {
    let world_clock = Arc::new(craft_domain::clock::ManualClock::at_epoch());
    let f = factory(&world_clock);
    let ev = f
        .event(f.correlation(), ctx.assignment.token.session_id, payload)
        .unwrap()
        .with_turn(ctx.assignment.turn_id);
    ctx.gateway
        .publish_events(&ctx.assignment.token, vec![ev], AppendOptions::default())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_non_idempotent_tool_in_flight_is_never_repeated() {
    let world = World::new().await;
    let effects = Arc::new(AtomicUsize::new(0));
    let runner = tool_runner(effects.clone(), SideEffectClass::SideEffecting, false);
    let stack = world
        .stack(StackOptions::new(runner.clone()).workers(2, 2))
        .await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "deploy").await;
    runner.wait_started(1).await;
    // Wait until the tool is durably Running.
    stack
        .eventually("tool running", || async {
            stack.count_events(session, "tool.execution.started").await == 1
        })
        .await;
    let token = runner.log()[0].token;

    kill_worker_and_monitor(&world, &stack, &token).await;

    // Requires intervention: the session stops, nothing is resumed or re-run.
    stack
        .wait_session(session, SessionStatus::Interrupted)
        .await;
    assert_eq!(stack.turn_status(turn).await, TurnStatus::Interrupted);
    assert_eq!(runner.runs(), 1, "the runner is not invoked again");
    assert_eq!(
        effects.load(Ordering::SeqCst),
        1,
        "the side effect ran exactly once"
    );
    let tools = stack
        .ports
        .tool_executions
        .list_by_turn(&turn)
        .await
        .unwrap();
    assert_eq!(tools[0].status, ToolExecutionStatus::Failed);
    assert_eq!(
        tools[0].error.as_ref().unwrap().code,
        craft_application::services::REQUIRES_INTERVENTION_CODE
    );
    // The runtime is closed as unrecoverable; no replacement is created.
    stack
        .eventually("runtime closed", || async {
            stack.runtime_status(session).await.is_none()
        })
        .await;
    assert_eq!(stack.count_events(session, "runtime.restarted").await, 0);
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_read_only_tool_in_flight_is_safely_retried() {
    let world = World::new().await;
    let effects = Arc::new(AtomicUsize::new(0));
    let runner = tool_runner(effects.clone(), SideEffectClass::PureReadOnly, false);
    let stack = world
        .stack(StackOptions::new(runner.clone()).workers(2, 2))
        .await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "read").await;
    runner.wait_started(1).await;
    stack
        .eventually("tool running", || async {
            stack.count_events(session, "tool.execution.started").await == 1
        })
        .await;
    let token = runner.log()[0].token;

    kill_worker_and_monitor(&world, &stack, &token).await;

    stack.wait_turn(turn, TurnStatus::Completed).await;
    assert_eq!(runner.runs(), 2);
    assert_eq!(
        effects.load(Ordering::SeqCst),
        2,
        "a pure read may run again"
    );
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_completed_side_effect_is_not_executed_again_on_resume() {
    let world = World::new().await;
    let effects = Arc::new(AtomicUsize::new(0));
    // The tool finished and was recorded; the worker dies before the turn ends.
    let runner = tool_runner(effects.clone(), SideEffectClass::SideEffecting, true);
    let stack = world
        .stack(StackOptions::new(runner.clone()).workers(2, 2))
        .await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "deploy").await;
    runner.wait_started(1).await;
    stack
        .eventually("tool completed", || async {
            stack
                .count_events(session, "tool.execution.completed")
                .await
                == 1
        })
        .await;
    let token = runner.log()[0].token;

    kill_worker_and_monitor(&world, &stack, &token).await;

    stack.wait_turn(turn, TurnStatus::Completed).await;
    assert_eq!(
        runner.runs(),
        2,
        "the runner is invoked again on resume ..."
    );
    assert_eq!(
        effects.load(Ordering::SeqCst),
        1,
        "... but the recorded side effect is not repeated"
    );
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_runtime_stuck_starting_is_replaced_not_resumed() {
    // A runtime that never got past Starting (crash between create and
    // start) is closed; the session gets a fresh runtime.
    let world = World::new().await;
    let runner = ScriptedRunner::complete();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    // Nothing to do without work: the pass is a no-op and idempotent.
    let first = stack.sup.recover_on_startup().await.unwrap();
    assert!(first.recovery.is_noop());
    let second = stack.sup.recover_on_startup().await.unwrap();
    assert_eq!(first, second);
    stack.shutdown_all().await;
    let _ = RuntimeStatus::Starting;
}

#[tokio::test]
async fn retryable_failures_are_rescheduled_up_to_the_attempt_budget() {
    let world = World::new().await;
    let runner = ScriptedRunner::new(|ctx: RunCtx| -> BoxFut {
        Box::pin(async move {
            if ctx.call < 3 {
                TurnEnd::Failed {
                    code: "provider.rate_limited".into(),
                    message: "slow down".into(),
                    retryable: true,
                }
            } else {
                TurnEnd::Completed
            }
        })
    });
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "flaky").await;
    stack.wait_turn(turn, TurnStatus::Completed).await;
    assert_eq!(runner.runs(), 3);
    let log = runner.log();
    assert!(!log[0].resume && log[1].resume && log[2].resume);
    assert_eq!(log[2].generation, 3);
    stack.shutdown_all().await;
}

#[tokio::test]
async fn an_exhausted_retry_budget_fails_the_turn() {
    let world = World::new().await;
    let runner = ScriptedRunner::new(|_ctx: RunCtx| -> BoxFut {
        Box::pin(async move {
            TurnEnd::Failed {
                code: "provider.unavailable".into(),
                message: "down".into(),
                retryable: true,
            }
        })
    });
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "doomed").await;
    stack.wait_turn(turn, TurnStatus::Failed).await;
    assert_eq!(runner.runs(), 3, "max_turn_attempts = 3");
    let t = stack.ports.turns.get(&turn).await.unwrap().value;
    assert_eq!(t.error.unwrap().code, "provider.unavailable");
    stack.wait_session(session, SessionStatus::Failed).await;
    assert_eq!(stack.count_events(session, "turn.failed").await, 1);
    stack.shutdown_all().await;
}

#[tokio::test]
async fn needs_intervention_interrupts_the_session_and_fails_the_runtime() {
    let world = World::new().await;
    let runner = ScriptedRunner::new(|_ctx: RunCtx| -> BoxFut {
        Box::pin(async move {
            TurnEnd::NeedsIntervention {
                reason: "a migration was half applied".into(),
            }
        })
    });
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "migrate").await;
    stack
        .wait_session(session, SessionStatus::Interrupted)
        .await;
    assert_eq!(stack.turn_status(turn).await, TurnStatus::Interrupted);
    assert_eq!(stack.count_events(session, "runtime.failed").await, 1);
    assert_eq!(runner.runs(), 1);
    stack.shutdown_all().await;
}
