//! Assignment, completion, scheduling invariants.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use support_supervisor::{ScriptedRunner, StackOptions, World};

use craft_domain::state::{RuntimeStatus, SessionStatus, TurnStatus};

#[tokio::test]
async fn a_turn_runs_to_completion_without_any_attached_client() {
    // AC-002 / AC-006: no client is attached anywhere; the turn is started,
    // scheduled, executed and completed through the shared services only.
    let world = World::new().await;
    let runner = ScriptedRunner::complete();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "hello").await;

    stack.wait_turn(turn, TurnStatus::Completed).await;
    stack.wait_session(session, SessionStatus::Completed).await;
    assert_eq!(runner.runs(), 1);

    // The runtime is finalized and never outlives the turn.
    stack
        .eventually("runtime terminated", || async {
            stack.runtime_status(session).await.is_none()
        })
        .await;

    let types = stack.event_types(session).await;
    for expected in [
        "runtime.created",
        "worker.assigned",
        "worker.lease.acquired",
        "runtime.started",
        "execution.created",
        "turn.started",
        "turn.completed",
        "runtime.terminated",
    ] {
        assert!(
            types.iter().any(|t| t == expected),
            "missing {expected} in {types:?}"
        );
    }
    // No heartbeat is ever a durable event.
    assert!(!types.iter().any(|t| t == "runtime.heartbeat"));
    // Sequences are gapless.
    let events = stack.events(session).await;
    for (i, e) in events.iter().enumerate() {
        assert_eq!(e.sequence.get(), i as u64 + 1);
    }
    stack.shutdown_all().await;
    let _ = RuntimeStatus::Terminated;
}
