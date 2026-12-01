//! Fault injection at the persistence and gateway boundaries.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use std::sync::Arc;
use std::sync::Arc as StdArc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::Duration;
use craft_application::ports::{AppendOptions, PortError, WorkerGateway, WriteOp};
use craft_domain::clock::Clock;
use craft_domain::entities::{Checkpoint, CheckpointKind};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::RuntimeStalledPayload;
use craft_domain::state::TurnStatus;
use craft_runtime::seam::TurnEnd;
use support_supervisor::helpers::factory;
use support_supervisor::runner::{BoxFut, RunCtx};
use support_supervisor::{Fault, Method, ScriptedRunner, StackOptions, World};

#[tokio::test]
async fn transient_heartbeat_failures_are_tolerated_until_the_lease_could_have_expired() {
    // "During lease renewal": a flaky store must not kill a healthy turn, but a
    // worker that cannot prove it holds the lease for a whole ttl fences itself.
    let world = World::new().await;
    let cancelled = StdArc::new(AtomicBool::new(false));
    let c2 = cancelled.clone();
    let runner = ScriptedRunner::new(move |ctx: RunCtx| -> BoxFut {
        let cancelled = c2.clone();
        Box::pin(async move {
            if ctx.call == 1 {
                ctx.cancel.cancelled().await;
                cancelled.store(true, Ordering::SeqCst);
                return TurnEnd::Interrupted;
            }
            TurnEnd::Completed
        })
    });
    let mut opts = StackOptions::new(runner.clone());
    let faults = opts.faulty_gateway();
    let stack = world.stack(opts).await;
    let gw = faults.get();
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "work").await;
    runner.wait_started(1).await;
    gw.inject(
        Method::Heartbeat,
        100,
        Fault::Fail(PortError::Unavailable("db".into())),
    );

    world.clock.advance(Duration::seconds(44));
    stack.hosts[0].heartbeat_once().await;
    assert!(
        !cancelled.load(Ordering::SeqCst),
        "44 s of failures: still within the lease"
    );
    assert_eq!(stack.turn_status(turn).await, TurnStatus::Running);

    world.clock.advance(Duration::seconds(1)); // ttl reached
    stack.hosts[0].heartbeat_once().await;
    stack
        .eventually("self-fenced", || async { cancelled.load(Ordering::SeqCst) })
        .await;

    // The lease is gone, so the supervisor recovers the runtime and the turn
    // finishes on the next generation.
    gw.clear(Method::Heartbeat);
    stack.wait_turn(turn, TurnStatus::Completed).await;
    assert_eq!(runner.runs(), 2);
    assert_eq!(
        gw.calls(Method::FinishTurn),
        1,
        "only the replacement finished the turn"
    );
    assert_eq!(stack.count_events(session, "turn.interrupted").await, 0);
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_lost_finish_reply_does_not_duplicate_the_turn_end() {
    // "After persistence, before delivery": the write is durable, the reply is lost.
    let world = World::new().await;
    let runner = ScriptedRunner::complete();
    let mut opts = StackOptions::new(runner.clone());
    opts.host.persist_backoff = std::time::Duration::from_millis(1);
    let faults = opts.faulty_gateway();
    let stack = world.stack(opts).await;
    let gw = faults.get();
    gw.inject(
        Method::FinishTurn,
        1,
        Fault::FailAfterWrite(PortError::Unavailable("reply lost".into())),
    );
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "work").await;
    stack.wait_turn(turn, TurnStatus::Completed).await;
    // The write is durable after the first call; the retry follows it.
    stack
        .eventually("worker retried the finish", || async {
            gw.calls(Method::FinishTurn) >= 2 && stack.hosts[0].running() == 0
        })
        .await;
    assert_eq!(gw.calls(Method::FinishTurn), 2, "exactly one retry");
    assert_eq!(stack.count_events(session, "turn.completed").await, 1);
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_lost_publish_reply_is_deduplicated_by_event_id() {
    let world = World::new().await;
    let clock = world.clock.clone();
    let runner = ScriptedRunner::new(move |ctx: RunCtx| -> BoxFut {
        let clock = clock.clone();
        Box::pin(async move {
            let t = ctx.assignment.token;
            let f = factory(&clock);
            let event = f
                .event(
                    f.correlation(),
                    t.session_id,
                    EventPayload::RuntimeStalled(RuntimeStalledPayload {
                        last_heartbeat_at: None,
                    }),
                )
                .unwrap();
            // The first attempt is persisted but reports an error; the retry
            // sends the same envelope.
            let first = ctx
                .gateway
                .publish_events(&t, vec![event.clone()], AppendOptions::default())
                .await;
            assert!(first.is_err());
            ctx.gateway
                .publish_events(&t, vec![event], AppendOptions::default())
                .await
                .unwrap();
            TurnEnd::Completed
        })
    });
    let mut opts = StackOptions::new(runner.clone());
    let faults = opts.faulty_gateway();
    let stack = world.stack(opts).await;
    faults.get().inject(
        Method::PublishEvents,
        1,
        Fault::FailAfterWrite(PortError::Unavailable("reply lost".into())),
    );
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "work").await;
    stack.wait_turn(turn, TurnStatus::Completed).await;
    assert_eq!(stack.count_events(session, "runtime.stalled").await, 1);
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_store_failure_before_the_launch_commit_fails_closed_and_leaves_nothing_behind() {
    // "Before event persistence": the batch that starts the runtime fails.
    let world = World::new().await;
    let runner = ScriptedRunner::complete();
    let mut opts = StackOptions::new(runner.clone());
    let uow = opts.faulty_uow();
    let stack = world.stack(opts).await;
    uow.get()
        .fail_matching(1, PortError::Unavailable("db down".into()), |b| {
            b.ops()
                .iter()
                .any(|op| matches!(op, WriteOp::Runtime { .. }))
        });
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "work").await;

    assert_eq!(uow.get().failures(), 1);
    assert_eq!(
        runner.runs(),
        0,
        "no lease is granted while the store is failing"
    );
    assert_eq!(stack.turn_status(turn).await, TurnStatus::Queued);
    assert_eq!(
        stack.runtime_status(session).await,
        None,
        "the half-made runtime was closed"
    );
    let worker = stack.ports.workers.get(&stack.hosts[0].id()).await.unwrap();
    assert_eq!(worker.capacity.active_runtimes, 0, "the slot was returned");
    assert!(stack.ports.leases.get(&session).await.unwrap().is_none());

    // The next dispatch (any trigger) succeeds.
    stack.sup.dispatch().await;
    stack.wait_turn(turn, TurnStatus::Completed).await;
    assert_eq!(runner.runs(), 1);
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_checkpoint_save_in_flight_when_the_worker_is_killed_never_lands() {
    // "During checkpoint save": the call is stuck inside the gateway while the
    // worker is declared dead.
    let world = World::new().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let clock = world.clock.clone();
    let runner = ScriptedRunner::new(move |ctx: RunCtx| -> BoxFut {
        let clock = clock.clone();
        Box::pin(async move {
            if ctx.call > 1 {
                return TurnEnd::Completed;
            }
            let t = ctx.assignment.token;
            let cp = Checkpoint::new(
                t.session_id,
                CheckpointKind::BeforeTool,
                None,
                serde_json::json!({}),
                clock.now(),
            );
            let _ = ctx.gateway.save_checkpoint(&t, cp).await; // never returns
            TurnEnd::Interrupted
        })
    });
    let mut opts = StackOptions::new(runner.clone()).workers(2, 1);
    let faults = opts.faulty_gateway();
    let stack = world.stack(opts).await;
    faults
        .get()
        .inject(Method::SaveCheckpoint, 1, Fault::Pause(gate.clone()));
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "work").await;
    runner.wait_started(1).await;
    let token = runner.log()[0].token;

    let lease = stack.ports.leases.get(&session).await.unwrap().unwrap();
    world.clock.set(lease.expires_at + Duration::seconds(1));
    stack.hosts[1].heartbeat_once().await;
    stack.sup.monitor_once().await.unwrap();
    stack.wait_turn(turn, TurnStatus::Completed).await;

    // Releasing the paused call now would be rejected by the gateway; the
    // killed worker never gets that far, so nothing was written.
    gate.notify_waiters();
    assert!(
        stack
            .ports
            .checkpoints
            .latest_valid(&session)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(stack.count_events(session, "checkpoint.created").await, 0);
    let late = stack
        .gateway
        .save_checkpoint(
            &token,
            Checkpoint::new(
                session,
                CheckpointKind::AfterTool,
                None,
                serde_json::json!({}),
                world.clock.now(),
            ),
        )
        .await
        .unwrap_err();
    assert!(craft_runtime::worker::is_fenced(&late));
    stack.shutdown_all().await;
}
