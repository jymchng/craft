//! Graceful shutdown: ordering, deadline, no leaked tasks, resumability.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use std::time::Duration;

use craft_application::ports::PortErrorKind;
use craft_application::services::TurnScheduler;
use craft_domain::state::{RuntimeStatus, SessionStatus, TurnStatus};
use support_supervisor::{ScriptedRunner, StackOptions, World};

#[tokio::test]
async fn graceful_shutdown_keeps_running_sessions_resumable() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world
        .stack(StackOptions::new(runner.clone()).workers(2, 4))
        .await;
    let mut sessions = Vec::new();
    let mut turns = Vec::new();
    for i in 0..3 {
        let s = stack.create_session(&world).await;
        turns.push(stack.start_turn(&world, s, &format!("t{i}")).await);
        sessions.push(s);
    }
    runner.wait_started(3).await;

    let report = stack.sup.shutdown(Some(Duration::from_secs(5))).await;
    assert_eq!(report.turns_at_start, 3);
    assert_eq!(report.runtimes_marked_for_recovery, 3);
    assert_eq!(report.leaked_tasks, 0, "no owned task survives");
    assert!(!report.timed_out);
    for h in &stack.hosts {
        assert_eq!(h.running(), 0);
    }

    // A restart never turns an active session into a finished one: turns are
    // still Running, sessions Recovering, runtimes marked for recovery, leases
    // handed back.
    for (s, t) in sessions.iter().zip(&turns) {
        assert_eq!(stack.session_status(*s).await, SessionStatus::Recovering);
        assert_eq!(stack.turn_status(*t).await, TurnStatus::Running);
        assert_eq!(
            stack.runtime_status(*s).await,
            Some(RuntimeStatus::Recovering)
        );
        assert!(stack.ports.leases.get(s).await.unwrap().is_none());
    }
    // New work is refused with a distinguishable error.
    let late = stack
        .sup
        .enqueue(&sessions[0], &turns[0])
        .await
        .unwrap_err();
    assert_eq!(late.kind(), PortErrorKind::Unavailable);

    // The next daemon picks every session up where it stopped.
    let runner2 = ScriptedRunner::complete();
    let next = world
        .stack(StackOptions::new(runner2.clone()).workers(1, 4))
        .await;
    next.sup.recover_on_startup().await.unwrap();
    for t in &turns {
        next.wait_turn(*t, TurnStatus::Completed).await;
    }
    assert!(runner2.log().iter().all(|r| r.resume));
    assert_eq!(runner2.runs(), 3);
    next.shutdown_all().await;
}

#[tokio::test(start_paused = true)]
async fn shutdown_has_a_deadline_and_terminates_a_hung_runner() {
    let world = World::new().await;
    let runner = ScriptedRunner::hangs();
    let mut opts = StackOptions::new(runner.clone());
    // The runner would be given a minute before being dropped; the shutdown
    // deadline is what cuts it short.
    opts.host.cancel_grace = Duration::from_secs(60);
    opts.supervisor.worker_shutdown_timeout = Duration::from_millis(500);
    let stack = world.stack(opts).await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "stuck").await;
    runner.wait_started(1).await;

    let started = tokio::time::Instant::now();
    let report = stack.sup.shutdown(Some(Duration::from_secs(2))).await;
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "bounded: {:?}",
        started.elapsed()
    );
    assert_eq!(
        report.turns_aborted, 1,
        "the hung runner was aborted after the deadline"
    );
    assert_eq!(report.leaked_tasks, 0);
    assert_eq!(stack.hosts[0].running(), 0);
    // Even a forced stop leaves the turn resumable.
    assert_eq!(stack.turn_status(turn).await, TurnStatus::Running);
    assert_eq!(
        stack.session_status(session).await,
        SessionStatus::Recovering
    );
}

#[tokio::test]
async fn shutdown_is_idempotent_and_rejects_new_work() {
    let world = World::new().await;
    let runner = ScriptedRunner::complete();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let first = stack.sup.shutdown(None).await;
    assert_eq!(first.leaked_tasks, 0);
    let second = stack.sup.shutdown(None).await;
    assert_eq!(second.leaked_tasks, 0);
    let session = stack.create_session(&world).await;
    let started = stack
        .services
        .turns
        .start(
            &world.owner,
            craft_application::services::StartTurn {
                session_id: session,
                text: "too late".into(),
                idempotency_key: None,
                queue_if_busy: false,
                skills: Vec::new(),
                file_references: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert!(
        !started.scheduled,
        "the stopped scheduler refuses; the turn stays durably queued"
    );
    assert_eq!(
        stack.turn_status(started.turn.value.id).await,
        TurnStatus::Queued
    );
    assert_eq!(runner.runs(), 0);
}
