//! Daemon restarts (AC-008), durable approvals across restarts (AC-009/010).
//!
//! A "crash" is simulated faithfully: each daemon incarnation runs on its own
//! Tokio runtime, and `shutdown_background` kills every task of the old one
//! without running any shutdown logic (like `kill -9`). The store survives.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use craft_application::services::Principal;
use craft_domain::events::Event;
use craft_domain::ids::{ClientId, SessionId, TurnId};
use craft_domain::state::{ApprovalStatus, SessionStatus, TurnStatus};
use craft_runtime::seam::TurnEnd;
use support_supervisor::helpers::approval_request;
use support_supervisor::runner::{BoxFut, RunCtx};
use support_supervisor::{ScriptedRunner, StackOptions, World};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn a_crashed_daemon_is_recovered_on_restart_with_history_intact() {
    // ---- incarnation 1: a turn is running when the daemon dies -------------
    let rt1 = runtime();
    let (world, session, turn, history): (World, SessionId, TurnId, Vec<Event>) =
        rt1.block_on(async {
            let world = World::new().await;
            let runner = ScriptedRunner::block_until_cancel();
            let stack = world.stack(StackOptions::new(runner.clone())).await;
            let session = stack.create_session(&world).await;
            let turn = stack.start_turn(&world, session, "long task").await;
            runner.wait_started(1).await;
            let history = stack.events(session).await;
            (world, session, turn, history)
        });
    rt1.shutdown_background(); // kill -9

    // ---- incarnation 2 -----------------------------------------------------
    let rt2 = runtime();
    rt2.block_on(async {
        let runner = ScriptedRunner::complete();
        let stack = world.stack(StackOptions::new(runner.clone())).await;

        // Before recovery nothing has been altered by the new daemon.
        assert_eq!(stack.session_status(session).await, SessionStatus::Running);

        let report = stack.sup.recover_on_startup().await.unwrap();
        assert_eq!(report.foreign_runtimes_fenced.len(), 1);
        assert_eq!(report.workers_lost.len(), 1);
        assert_eq!(report.resumes_scheduled, vec![session]);

        // The turn is resumed (not restarted from scratch, not completed
        // silently) on a new generation of the same runtime.
        stack.wait_turn(turn, TurnStatus::Completed).await;
        let run = runner.log();
        assert_eq!(run.len(), 1);
        assert!(run[0].resume, "the resumed run is told to resume");
        assert_eq!(run[0].generation, 2);

        // History preserved; the new history only extends the old.
        let after = stack.events(session).await;
        assert_eq!(&after[..history.len()], &history[..]);
        let types = stack.event_types(session).await;
        for expected in [
            "worker.lost",
            "runtime.recovering",
            "runtime.restarted",
            "turn.completed",
        ] {
            assert!(
                types.iter().any(|t| t == expected),
                "missing {expected}: {types:?}"
            );
        }

        // Running the pass again changes nothing and starts nothing.
        stack
            .eventually("settled", || async {
                stack.runtime_status(session).await.is_none()
            })
            .await;
        let events_before = stack.events(session).await.len();
        let again = stack.sup.recover_on_startup().await.unwrap();
        assert!(again.recovery.is_noop(), "{again:?}");
        assert!(again.foreign_runtimes_fenced.is_empty());
        assert!(again.resumes_scheduled.is_empty());
        assert_eq!(stack.events(session).await.len(), events_before);
        assert_eq!(runner.runs(), 1);
        stack.shutdown_all().await;
    });
    rt2.shutdown_background();
}

#[test]
fn a_crash_while_a_side_effect_was_in_flight_needs_intervention_after_restart() {
    use craft_domain::entities::{SideEffectClass, ToolExecution};
    use craft_domain::names::ToolId;
    use craft_domain::state::ToolExecutionStatus;

    let rt1 = runtime();
    let (world, session, turn) = rt1.block_on(async {
        let world = World::new().await;
        let runner = ScriptedRunner::new(|ctx: RunCtx| -> BoxFut {
            Box::pin(async move {
                let t = ctx.assignment.token;
                let now = craft_domain::clock::test_epoch();
                let mut tool = ToolExecution::request(
                    t.session_id,
                    ctx.assignment.turn_id,
                    ToolId::new("shell.exec").unwrap(),
                    serde_json::json!({}),
                    now,
                );
                tool.classify(SideEffectClass::Irreversible).unwrap();
                ctx.gateway
                    .put_tool_execution(&t, tool.clone(), None)
                    .await
                    .unwrap();
                tool.start(t.runtime_id, now).unwrap();
                ctx.gateway
                    .put_tool_execution(&t, tool, Some(ToolExecutionStatus::Requested))
                    .await
                    .unwrap();
                ctx.cancel.cancelled().await;
                TurnEnd::Interrupted
            })
        });
        let stack = world.stack(StackOptions::new(runner.clone())).await;
        let session = stack.create_session(&world).await;
        let turn = stack.start_turn(&world, session, "drop table").await;
        runner.wait_started(1).await;
        stack
            .eventually("tool running", || async {
                let tools = stack
                    .ports
                    .tool_executions
                    .list_by_turn(&turn)
                    .await
                    .unwrap();
                tools
                    .iter()
                    .any(|t| t.status == ToolExecutionStatus::Running)
            })
            .await;
        (world, session, turn)
    });
    rt1.shutdown_background();

    let rt2 = runtime();
    rt2.block_on(async {
        let runner = ScriptedRunner::complete();
        let stack = world.stack(StackOptions::new(runner.clone())).await;
        let report = stack.sup.recover_on_startup().await.unwrap();
        assert_eq!(report.recovery.sessions_interrupted, vec![session]);
        assert_eq!(
            stack.session_status(session).await,
            SessionStatus::Interrupted
        );
        assert_eq!(stack.turn_status(turn).await, TurnStatus::Interrupted);
        assert!(report.resumes_scheduled.is_empty());
        assert_eq!(
            runner.runs(),
            0,
            "the non-idempotent operation is never repeated"
        );
        assert_eq!(
            stack.runtime_status(session).await,
            None,
            "the runtime is closed, not resumed"
        );
        stack.shutdown_all().await;
    });
    rt2.shutdown_background();
}

fn approval_runner(
    clock: std::sync::Arc<craft_domain::clock::ManualClock>,
) -> std::sync::Arc<ScriptedRunner> {
    ScriptedRunner::new(move |ctx: RunCtx| -> BoxFut {
        let clock = clock.clone();
        Box::pin(async move {
            if ctx.assignment.resume {
                return TurnEnd::Completed; // the decision is durable; carry on
            }
            let t = ctx.assignment.token;
            let approval = ctx
                .gateway
                .request_approval(&t, approval_request(&clock, &t, ctx.assignment.turn_id))
                .await
                .unwrap();
            TurnEnd::AwaitingApproval {
                approval_id: approval.id,
            }
        })
    })
}

#[test]
fn a_pending_approval_survives_a_restart_and_resumes_from_another_client() {
    // AC-009 / AC-010.
    let rt1 = runtime();
    let (world, session, turn, approval_id) = rt1.block_on(async {
        let world = World::new().await;
        let runner = approval_runner(world.clock.clone());
        let stack = world.stack(StackOptions::new(runner.clone())).await;
        let session = stack.create_session(&world).await;
        let turn = stack.start_turn(&world, session, "needs approval").await;
        stack
            .wait_session(session, SessionStatus::WaitingForApproval)
            .await;
        // The runtime is released while the approval is pending.
        stack
            .eventually("runtime parked", || async {
                stack.runtime_status(session).await.is_none()
            })
            .await;
        let pending = stack.ports.approvals.list_pending(&session).await.unwrap();
        assert_eq!(pending.len(), 1);
        (world, session, turn, pending[0].id)
    });
    rt1.shutdown_background();

    let rt2 = runtime();
    rt2.block_on(async {
        let runner = approval_runner(world.clock.clone());
        let stack = world.stack(StackOptions::new(runner.clone())).await;
        stack.sup.recover_on_startup().await.unwrap();

        // Still pending, still waiting, nothing running.
        let approval = stack.ports.approvals.get(&approval_id).await.unwrap();
        assert_eq!(approval.status, ApprovalStatus::Pending);
        assert_eq!(
            stack.session_status(session).await,
            SessionStatus::WaitingForApproval
        );
        assert_eq!(
            stack.turn_status(turn).await,
            TurnStatus::WaitingForApproval
        );
        assert_eq!(runner.runs(), 0);

        // A different client path (no attachment, new connection id) decides.
        let elsewhere = Principal::user(world.owner.user_id).with_client(ClientId::new());
        stack
            .services
            .approvals
            .approve(
                &elsewhere,
                &session,
                &approval_id,
                Some("looks fine".into()),
            )
            .await
            .unwrap();

        stack.wait_turn(turn, TurnStatus::Completed).await;
        assert_eq!(runner.runs(), 1);
        assert!(
            runner.log()[0].resume,
            "the turn resumes, it does not restart"
        );
        assert_eq!(stack.count_events(session, "permission.approved").await, 1);
        stack.shutdown_all().await;
    });
    rt2.shutdown_background();
}

#[test]
fn an_approval_decided_before_the_startup_pass_still_resumes_exactly_once() {
    let rt1 = runtime();
    let (world, session, turn, approval_id) = rt1.block_on(async {
        let world = World::new().await;
        let runner = approval_runner(world.clock.clone());
        let stack = world.stack(StackOptions::new(runner.clone())).await;
        let session = stack.create_session(&world).await;
        let turn = stack.start_turn(&world, session, "needs approval").await;
        stack
            .wait_session(session, SessionStatus::WaitingForApproval)
            .await;
        let id = stack.ports.approvals.list_pending(&session).await.unwrap()[0].id;
        (world, session, turn, id)
    });
    rt1.shutdown_background();

    let rt2 = runtime();
    rt2.block_on(async {
        let runner = approval_runner(world.clock.clone());
        let stack = world.stack(StackOptions::new(runner.clone())).await;
        // The decision arrives before the new daemon ran its startup pass.
        stack
            .services
            .approvals
            .approve(&world.owner, &session, &approval_id, None)
            .await
            .unwrap();
        stack.wait_turn(turn, TurnStatus::Completed).await;
        stack.sup.recover_on_startup().await.unwrap();
        assert_eq!(
            runner.runs(),
            1,
            "the startup pass does not start it a second time"
        );
        stack.shutdown_all().await;
    });
    rt2.shutdown_background();
}
