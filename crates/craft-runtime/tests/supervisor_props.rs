//! Property tests: recovery never repeats unresolved side effects; fencing is
//! monotonic.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use chrono::Duration;
use craft_application::ports::{AppendOptions, WorkerGateway};
use craft_domain::clock::Clock;
use craft_domain::entities::{ExecutionLease, FencingToken, SideEffectClass, ToolExecution};
use craft_domain::ids::WorkerId;
use craft_domain::names::ToolId;
use craft_domain::state::{SessionStatus, ToolExecutionStatus, TurnStatus};
use craft_runtime::seam::TurnEnd;
use craft_runtime::worker::is_fenced;
use proptest::prelude::*;
use support_supervisor::helpers::plain_event;
use support_supervisor::runner::{BoxFut, RunCtx};
use support_supervisor::{ScriptedRunner, StackOptions, World};

#[derive(Debug, Clone, Copy)]
enum InFlight {
    Requested,
    Running,
    Completed,
}

fn class_strategy() -> impl Strategy<Value = SideEffectClass> {
    prop_oneof![
        Just(SideEffectClass::PureReadOnly),
        Just(SideEffectClass::Deterministic),
        Just(SideEffectClass::Recordable),
        Just(SideEffectClass::SideEffecting),
        Just(SideEffectClass::Irreversible),
        Just(SideEffectClass::Unknown),
    ]
}

fn state_strategy() -> impl Strategy<Value = InFlight> {
    prop_oneof![
        Just(InFlight::Requested),
        Just(InFlight::Running),
        Just(InFlight::Completed),
    ]
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// After a worker loss the turn is resumed iff no side-effecting tool is
    /// running without a recorded outcome; otherwise the session stops for a
    /// human and the runner is never invoked again.
    #[test]
    fn recovery_never_repeats_unresolved_side_effects(
        tools in proptest::collection::vec((class_strategy(), state_strategy()), 0..4)
    ) {
        let expect_intervention = tools.iter().any(|(class, state)| {
            matches!(state, InFlight::Running)
                && matches!(
                    class,
                    SideEffectClass::SideEffecting
                        | SideEffectClass::Irreversible
                        | SideEffectClass::Unknown
                )
        });
        let tools2 = tools.clone();
        block_on(async move {
            let world = World::new().await;
            let runner = ScriptedRunner::new(move |ctx: RunCtx| -> BoxFut {
                let tools = tools2.clone();
                Box::pin(async move {
                    if ctx.call > 1 {
                        return TurnEnd::Completed;
                    }
                    let t = ctx.assignment.token;
                    let now = craft_domain::clock::test_epoch();
                    for (i, (class, state)) in tools.iter().enumerate() {
                        let mut tool = ToolExecution::request(
                            t.session_id,
                            ctx.assignment.turn_id,
                            ToolId::new(format!("tool.t{i}")).unwrap(),
                            serde_json::json!({}),
                            now,
                        );
                        tool.classify(*class).unwrap();
                        ctx.gateway.put_tool_execution(&t, tool.clone(), None).await.unwrap();
                        if matches!(state, InFlight::Requested) {
                            continue;
                        }
                        tool.start(t.runtime_id, now).unwrap();
                        ctx.gateway
                            .put_tool_execution(&t, tool.clone(), Some(ToolExecutionStatus::Requested))
                            .await
                            .unwrap();
                        if matches!(state, InFlight::Completed) {
                            tool.complete(now).unwrap();
                            ctx.gateway
                                .put_tool_execution(&t, tool, Some(ToolExecutionStatus::Running))
                                .await
                                .unwrap();
                        }
                    }
                    ctx.cancel.cancelled().await;
                    TurnEnd::Interrupted
                })
            });
            let stack = world.stack(StackOptions::new(runner.clone()).workers(2, 2)).await;
            let session = stack.create_session(&world).await;
            let turn = stack.start_turn(&world, session, "work").await;
            runner.wait_started(1).await;
            let token = runner.log()[0].token;
            // Wait for the last write of the script (Running/Completed states).
            stack
                .eventually("tool states", || async {
                    let recs = stack.ports.tool_executions.list_by_turn(&turn).await.unwrap();
                    let running = recs.iter().filter(|r| r.status == ToolExecutionStatus::Running).count();
                    let done = recs.iter().filter(|r| r.status == ToolExecutionStatus::Completed).count();
                    running == tools.iter().filter(|(_, s)| matches!(s, InFlight::Running)).count()
                        && done == tools.iter().filter(|(_, s)| matches!(s, InFlight::Completed)).count()
                })
                .await;

            let lease = stack.ports.leases.get(&session).await.unwrap().unwrap();
            world.clock.set(lease.expires_at + Duration::seconds(1));
            for h in stack.hosts.iter().filter(|h| h.id() != token.worker_id) {
                h.heartbeat_once().await;
            }
            stack.sup.monitor_once().await.unwrap();

            if expect_intervention {
                stack.wait_session(session, SessionStatus::Interrupted).await;
                assert_eq!(runner.runs(), 1, "never re-run");
                assert_eq!(stack.turn_status(turn).await, TurnStatus::Interrupted);
            } else {
                stack.wait_turn(turn, TurnStatus::Completed).await;
                assert_eq!(runner.runs(), 2, "safe to resume");
            }
            stack.shutdown_all().await;
        });
    }

    /// Whatever sequence of replacements happens, the generation only grows,
    /// every older token is fenced (and writes nothing), and the newest token
    /// keeps working.
    #[test]
    fn fencing_is_monotonic(steps in proptest::collection::vec(0u8..3, 1..8)) {
        block_on(async move {
            let world = World::new().await;
            let runner = ScriptedRunner::block_until_cancel();
            let stack = world.stack(StackOptions::new(runner.clone())).await;
            let session = stack.create_session(&world).await;
            stack.start_turn(&world, session, "work").await;
            runner.wait_started(1).await;
            let mut tokens: Vec<FencingToken> = vec![runner.log()[0].token];

            for step in steps {
                let current = *tokens.last().unwrap();
                match step {
                    0 => {
                        // Replace the runtime: recovering, then a fenced bump.
                        let mut rt = stack.ports.runtimes.get(&current.runtime_id).await.unwrap();
                        rt.begin_recovery().unwrap();
                        stack.ports.runtimes.update(rt.clone(), rt.generation).await.unwrap();
                        let mut next = stack
                            .ports
                            .runtimes
                            .bump_generation(&current.runtime_id, rt.generation, WorkerId::new())
                            .await
                            .unwrap();
                        assert!(next.generation > current.generation);
                        let token = next.fencing_token().unwrap();
                        let lease = ExecutionLease::issue(token, world.clock.now(), Duration::seconds(45)).unwrap();
                        stack.ports.leases.issue(lease, world.clock.now()).await.unwrap();
                        next.mark_running(world.clock.now()).unwrap();
                        stack.ports.runtimes.update(next.clone(), next.generation).await.unwrap();
                        tokens.push(token);
                    }
                    1 => {
                        // The newest token writes.
                        stack
                            .gateway
                            .publish_events(&current, vec![plain_event(&world.clock, session)], AppendOptions::default())
                            .await
                            .unwrap();
                    }
                    _ => {
                        // Every older token is rejected and changes nothing.
                        let before = stack.events(session).await.len();
                        for old in &tokens[..tokens.len() - 1] {
                            let e = stack
                                .gateway
                                .publish_events(old, vec![plain_event(&world.clock, session)], AppendOptions::default())
                                .await
                                .unwrap_err();
                            assert!(is_fenced(&e));
                        }
                        assert_eq!(stack.events(session).await.len(), before);
                    }
                }
            }
            // Generations are strictly increasing along the chain.
            for w in tokens.windows(2) {
                assert!(w[1].generation > w[0].generation);
            }
            assert_eq!(session, tokens[0].session_id);
            let _ = stack.session_status(session).await;
            stack.shutdown_all().await;
        });
    }
}
