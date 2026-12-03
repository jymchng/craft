//! Scheduling invariants and runtime control: one active turn per session,
//! backpressure, interrupt/cancel, forced termination, panic isolation, lease
//! loss, steering, many sessions.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use craft_application::services::{ControlAck, RuntimeControl, StopOutcome, TurnScheduler};
use craft_domain::state::{SessionStatus, TurnStatus};
use craft_runtime::seam::{SteerMessage, TurnEnd};
use support_supervisor::runner::{BoxFut, RunCtx};
use support_supervisor::{Fault, FaultyGateway, Gate, Method, ScriptedRunner, StackOptions, World};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_active_turn_per_session_under_32_concurrent_enqueues() {
    let world = World::new().await;
    let current = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let (c2, p2) = (current.clone(), peak.clone());
    let runner = ScriptedRunner::new(move |_ctx: RunCtx| -> BoxFut {
        let (current, peak) = (c2.clone(), p2.clone());
        Box::pin(async move {
            let now = current.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            tokio::task::yield_now().await;
            tokio::task::yield_now().await;
            current.fetch_sub(1, Ordering::SeqCst);
            TurnEnd::Completed
        })
    });
    let stack = Arc::new(
        world
            .stack(StackOptions::new(runner.clone()).workers(4, 8))
            .await,
    );
    let session = stack.create_session(&world).await;

    let world = Arc::new(world);
    let mut tasks = Vec::new();
    for i in 0..32 {
        let (stack, world) = (stack.clone(), world.clone());
        tasks.push(tokio::spawn(async move {
            stack
                .start_turn(&world, session, &format!("turn {i}"))
                .await
        }));
    }
    let mut turns = Vec::new();
    for t in tasks {
        turns.push(t.await.unwrap());
    }
    for t in &turns {
        stack.wait_turn(*t, TurnStatus::Completed).await;
    }
    assert_eq!(runner.runs(), 32);
    assert_eq!(
        peak.load(Ordering::SeqCst),
        1,
        "never two turns of one session at once"
    );
    // Turns ran in ordinal order.
    let ordinals: BTreeMap<_, _> = {
        let mut m = BTreeMap::new();
        for t in &turns {
            m.insert(
                *t,
                stack.ports.turns.get(t).await.unwrap().value.ordinal.get(),
            );
        }
        m
    };
    let ran: Vec<u64> = runner.log().iter().map(|r| ordinals[&r.turn]).collect();
    let mut sorted = ran.clone();
    sorted.sort_unstable();
    assert_eq!(ran, sorted, "queued turns drain in order");
    stack.shutdown_all().await;
}

#[tokio::test]
async fn two_supervisors_over_one_store_never_double_assign_a_turn() {
    let world = World::new().await;
    let runner_a = ScriptedRunner::block_until_cancel();
    let runner_b = ScriptedRunner::block_until_cancel();
    let a = world.stack(StackOptions::new(runner_a.clone())).await;
    let b = world.stack(StackOptions::new(runner_b.clone())).await;
    let session = a.create_session(&world).await;
    let turn = a.start_turn(&world, session, "once").await; // A schedules it
    runner_a.wait_started(1).await;
    // B is told about the same turn (at-least-once scheduling).
    b.sup.enqueue(&session, &turn).await.unwrap();
    b.sup.dispatch().await;
    assert_eq!(runner_b.runs(), 0, "the durable gates keep B out");
    assert_eq!(a.turn_status(turn).await, TurnStatus::Running);
    a.shutdown_all().await;
    b.shutdown_all().await;
}

#[tokio::test]
async fn capacity_and_queue_limits_apply_backpressure() {
    let world = World::new().await;
    let gate = Gate::closed();
    let runner = ScriptedRunner::gated(gate.clone());
    let mut opts = StackOptions::new(runner.clone()).workers(1, 1);
    opts.supervisor.max_queued = 2;
    let stack = world.stack(opts).await;

    let mut sessions = Vec::new();
    let mut turns = Vec::new();
    for i in 0..4 {
        let s = stack.create_session(&world).await;
        let started = stack
            .services
            .turns
            .start(
                &world.owner,
                craft_application::services::StartTurn {
                    session_id: s,
                    text: format!("t{i}"),
                    idempotency_key: None,
                    queue_if_busy: true,
                    skills: Vec::new(),
                    file_references: Vec::new(),
                },
            )
            .await
            .unwrap();
        sessions.push(s);
        turns.push((started.turn.value.id, started.scheduled));
    }
    // Slot taken by the first, two waiting, the fourth refused by the bounded
    // queue (it stays durably Queued).
    runner.wait_started(1).await;
    assert_eq!(runner.runs(), 1);
    assert_eq!(stack.sup.queued(), 2);
    assert!(turns[..3].iter().all(|(_, scheduled)| *scheduled));
    assert!(!turns[3].1, "the full queue pushes back");
    assert_eq!(stack.turn_status(turns[3].0).await, TurnStatus::Queued);

    gate.open();
    for (t, _) in &turns[..3] {
        stack.wait_turn(*t, TurnStatus::Completed).await;
    }
    // FIFO: the sessions ran in the order they were queued.
    let ran: Vec<_> = runner.log().iter().map(|r| r.session).collect();
    assert_eq!(ran, sessions[..3].to_vec());
    // The refused turn is re-offered by the next recovery pass.
    stack.sup.recover_on_startup().await.unwrap();
    stack.wait_turn(turns[3].0, TurnStatus::Completed).await;
    stack.shutdown_all().await;
}

#[tokio::test]
async fn interrupt_is_prompt_and_idempotent() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "long").await;
    runner.wait_started(1).await;

    let first = stack
        .services
        .turns
        .interrupt(&world.owner, &turn, Some("stop"))
        .await
        .unwrap();
    assert_eq!(first, StopOutcome::Requested);
    stack.wait_turn(turn, TurnStatus::Interrupted).await;
    stack
        .wait_session(session, SessionStatus::Interrupted)
        .await;

    // Repeats are no-ops at every layer.
    let again = stack
        .services
        .turns
        .interrupt(&world.owner, &turn, None)
        .await
        .unwrap();
    assert_eq!(again, StopOutcome::NothingToDo);
    assert_eq!(
        stack
            .sup
            .interrupt_turn(&session, &turn, None)
            .await
            .unwrap(),
        ControlAck::NoRuntime
    );
    assert_eq!(stack.count_events(session, "turn.interrupted").await, 1);
    stack
        .eventually("runtime closed", || async {
            stack.runtime_status(session).await.is_none()
        })
        .await;
    assert_eq!(runner.runs(), 1, "interrupt never restarts the turn");
    stack.shutdown_all().await;
}

#[tokio::test]
async fn cancel_work_cancels_queued_and_active_turns() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let session = stack.create_session(&world).await;
    let active = stack.start_turn(&world, session, "first").await;
    runner.wait_started(1).await;
    let queued = stack.start_turn(&world, session, "second").await;
    assert_eq!(stack.sup.queued(), 1);

    stack
        .services
        .sessions
        .cancel(&world.owner, &session, Some("enough"))
        .await
        .unwrap();
    stack.wait_turn(active, TurnStatus::Cancelled).await;
    stack.wait_turn(queued, TurnStatus::Cancelled).await;
    stack.wait_session(session, SessionStatus::Cancelled).await;
    assert_eq!(stack.sup.queued(), 0);
    assert_eq!(runner.runs(), 1, "the queued turn never started");
    // Idempotent at the control port.
    assert_eq!(
        stack.sup.cancel_work(&session, None).await.unwrap(),
        ControlAck::NoRuntime
    );
    stack.shutdown_all().await;
}

#[tokio::test(start_paused = true)]
async fn a_runner_that_ignores_cancellation_is_terminated_after_the_grace_period() {
    struct DropFlag(Arc<AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let world = World::new().await;
    let dropped = Arc::new(AtomicBool::new(false));
    let d2 = dropped.clone();
    let runner = ScriptedRunner::new(move |_ctx: RunCtx| -> BoxFut {
        let flag = DropFlag(d2.clone());
        Box::pin(async move {
            let _flag = flag;
            std::future::pending::<TurnEnd>().await
        })
    });
    let mut opts = StackOptions::new(runner.clone());
    opts.host.cancel_grace = Duration::from_secs(5);
    let stack = world.stack(opts).await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "stuck").await;
    runner.wait_started(1).await;

    let started = tokio::time::Instant::now();
    let ack = stack
        .sup
        .interrupt_turn(&session, &turn, None)
        .await
        .unwrap();
    assert_eq!(ack, ControlAck::Delivered);
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_secs(5),
        "the runner got its grace period"
    );
    // In process the runner is dropped before the ack; behind the worker
    // channel (`CRAFT_TEST_REMOTE_WORKERS=1`) the worker drops it when the
    // termination reaches it, just after. Either way it is gone well before
    // the grace period plus two seconds.
    while !dropped.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(7) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let terminated = started.elapsed();
    assert!(
        dropped.load(Ordering::SeqCst),
        "the runner future was dropped"
    );
    assert!(
        terminated < Duration::from_secs(7),
        "and was then terminated: {terminated:?}"
    );
    stack.wait_turn(turn, TurnStatus::Interrupted).await;
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_panicking_runner_fails_only_its_own_turn() {
    let world = World::new().await;
    let runner = ScriptedRunner::new(|ctx: RunCtx| -> BoxFut {
        Box::pin(async move {
            if ctx.call == 1 {
                panic!("boom");
            }
            TurnEnd::Completed
        })
    });
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let bad = stack.create_session(&world).await;
    let bad_turn = stack.start_turn(&world, bad, "panic please").await;
    stack.wait_turn(bad_turn, TurnStatus::Failed).await;
    stack.wait_session(bad, SessionStatus::Failed).await;

    let t = stack.ports.turns.get(&bad_turn).await.unwrap().value;
    assert_eq!(t.error.unwrap().code, "runtime.panic");
    assert_eq!(stack.count_events(bad, "runtime.failed").await, 1);
    assert_eq!(stack.count_events(bad, "turn.failed").await, 1);
    // The failed runtime is a terminal record; nothing was retried.
    stack
        .eventually("runtime closed", || async {
            stack.runtime_status(bad).await.is_none()
        })
        .await;

    // Other sessions on the same worker are unaffected, and the worker serves
    // more work afterwards.
    let ok = stack.create_session(&world).await;
    let ok_turn = stack.start_turn(&world, ok, "fine").await;
    stack.wait_turn(ok_turn, TurnStatus::Completed).await;
    assert_eq!(stack.count_events(ok, "runtime.failed").await, 0);
    assert_eq!(stack.hosts[0].running(), 0);
    stack.shutdown_all().await;
}

#[tokio::test]
async fn losing_the_lease_cancels_the_running_turn_and_the_worker_goes_quiet() {
    let world = World::new().await;
    let cancelled = Arc::new(AtomicBool::new(false));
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
    let mut opts = StackOptions::new(runner.clone()).workers(2, 2);
    let faulty = Arc::new(std::sync::Mutex::new(None::<Arc<FaultyGateway>>));
    let slot = faulty.clone();
    opts.gateway = Some(Box::new(move |inner| {
        let f = FaultyGateway::new(inner);
        *slot.lock().unwrap() = Some(f.clone());
        f
    }));
    let stack = world.stack(opts).await;
    let gateway = faulty.lock().unwrap().clone().unwrap();
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "work").await;
    runner.wait_started(1).await;
    let token = runner.log()[0].token;

    // The lease expires (the worker could not renew it); its next heartbeat is
    // answered "fenced": the host cancels the turn at once and writes nothing.
    let lease = stack.ports.leases.get(&session).await.unwrap().unwrap();
    world.clock.set(lease.expires_at);
    stack.hosts[0].heartbeat_once().await;
    stack
        .eventually("runner cancelled", || async {
            cancelled.load(Ordering::SeqCst)
        })
        .await;

    // Control plane: the turn is still Running (not Interrupted/Failed) and is
    // resumed on a replacement runtime.
    stack.wait_turn(turn, TurnStatus::Completed).await;
    // Only the replacement finished the turn: the fenced worker wrote nothing.
    assert_eq!(gateway.calls(Method::FinishTurn), 1);
    // `release` follows `finish_turn` on the worker; wait for it.
    stack
        .eventually("lease handed back", || async {
            gateway.calls(Method::Release) == 1
        })
        .await;
    assert_eq!(stack.count_events(session, "turn.completed").await, 1);
    assert_eq!(stack.count_events(session, "turn.interrupted").await, 0);
    let log = runner.log();
    assert_eq!(log.len(), 2);
    assert!(log[1].resume);
    assert_eq!(log[1].generation, token.generation.get() + 1);
    stack.shutdown_all().await;
    let _ = Fault::Fail(craft_application::ports::PortError::Other(String::new()));
}

#[tokio::test]
async fn steering_input_reaches_the_active_runner() {
    let world = World::new().await;
    let runner = ScriptedRunner::new(|mut ctx: RunCtx| -> BoxFut {
        Box::pin(async move {
            tokio::select! {
                () = ctx.cancel.cancelled() => TurnEnd::Interrupted,
                msg = ctx.inbox.recv() => match msg {
                    Some(SteerMessage::Input(text)) if text == "go left" => TurnEnd::Completed,
                    _ => TurnEnd::Interrupted,
                },
            }
        })
    });
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "navigate").await;
    runner.wait_started(1).await;
    let steered = stack
        .services
        .turns
        .steer(&world.owner, &session, "go left".into())
        .await
        .unwrap();
    assert!(steered.delivered);
    stack.wait_turn(turn, TurnStatus::Completed).await;
    // Without an active runtime the input is durable but not delivered.
    let late = stack
        .sup
        .deliver_input(
            &session,
            &turn,
            &craft_application::services::SteerInput {
                text: "late".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(late, ControlAck::NoRuntime);
    stack.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hundred_concurrent_sessions_across_four_workers_do_not_leak_state() {
    let world = World::new().await;
    let gate = Gate::closed();
    let g2 = gate.clone();
    // Each run records an item carrying its own session id, then waits.
    let runner = ScriptedRunner::new(move |ctx: RunCtx| -> BoxFut {
        let gate = g2.clone();
        Box::pin(async move {
            let token = ctx.assignment.token;
            let event = {
                let clock = Arc::new(craft_domain::clock::ManualClock::at_epoch());
                let f = support_supervisor::helpers::factory(&clock);
                f.event(
                    f.correlation(),
                    token.session_id,
                    craft_domain::events::EventPayload::RuntimeStalled(
                        craft_domain::events::payloads::RuntimeStalledPayload {
                            last_heartbeat_at: None,
                        },
                    ),
                )
                .unwrap()
                .with_turn(ctx.assignment.turn_id)
            };
            ctx.gateway
                .publish_events(
                    &token,
                    vec![event],
                    craft_application::ports::AppendOptions::default(),
                )
                .await
                .unwrap();
            gate.wait().await;
            TurnEnd::Completed
        })
    });
    let mut opts = StackOptions::new(runner.clone()).workers(4, 25);
    opts.supervisor.max_concurrent_runtimes = 128;
    opts.supervisor.max_queued = 256;
    let stack = Arc::new(world.stack(opts).await);
    let world = Arc::new(world);

    let mut sessions = Vec::new();
    let mut turns = Vec::new();
    for i in 0..100 {
        let s = stack.create_session(&world).await;
        turns.push(stack.start_turn(&world, s, &format!("job {i}")).await);
        sessions.push(s);
    }
    runner.wait_started(100).await;
    // Least-loaded placement: exactly 25 per worker.
    let mut per_worker: BTreeMap<_, usize> = BTreeMap::new();
    for r in runner.log() {
        *per_worker.entry(r.token.worker_id).or_default() += 1;
    }
    assert_eq!(per_worker.len(), 4);
    assert!(per_worker.values().all(|n| *n == 25), "{per_worker:?}");

    gate.open();
    for t in &turns {
        stack.wait_turn(*t, TurnStatus::Completed).await;
    }
    // No cross-session leakage: every runtime/lease/event belongs to its own
    // session, and all tokens were distinct.
    let tokens: HashSet<_> = runner.log().iter().map(|r| r.token.runtime_id).collect();
    assert_eq!(tokens.len(), 100);
    for s in &sessions {
        let events = stack.events(*s).await;
        assert!(events.iter().all(|e| e.envelope.session_id == *s));
        assert_eq!(
            events
                .iter()
                .filter(|e| e.envelope.event_type.to_string() == "runtime.stalled")
                .count(),
            1
        );
    }
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_turn_never_overtakes_an_earlier_turn_whose_enqueue_is_late() {
    let world = World::new().await;
    let gate = Gate::closed();
    let runner = ScriptedRunner::gated(gate.clone());
    let stack = world
        .stack(StackOptions::new(runner.clone()).workers(1, 1))
        .await;

    // Another session holds the only slot.
    let other = stack.create_session(&world).await;
    let other_turn = stack.start_turn(&world, other, "occupy").await;
    runner.wait_started(1).await;

    // Two turns of one session wait; the first one's hand-off is "late".
    let session = stack.create_session(&world).await;
    let first = stack.start_turn(&world, session, "first").await;
    let second = stack.start_turn(&world, session, "second").await;
    stack.sup.withdraw(&session, &first).await.unwrap();
    assert_eq!(
        stack.sup.queued(),
        1,
        "only the later turn is known to the scheduler"
    );

    gate.open();
    stack.wait_turn(other_turn, TurnStatus::Completed).await;
    stack.sup.dispatch().await;
    assert_eq!(
        runner.runs(),
        1,
        "the later turn must not overtake the earlier one"
    );
    assert_eq!(stack.turn_status(second).await, TurnStatus::Queued);

    // The late hand-off arrives: the earlier turn runs first, then the later one.
    stack.sup.enqueue(&session, &first).await.unwrap();
    stack.wait_turn(first, TurnStatus::Completed).await;
    stack.wait_turn(second, TurnStatus::Completed).await;
    let ran: Vec<_> = runner.log().iter().map(|r| r.turn).collect();
    assert_eq!(ran, vec![other_turn, first, second]);
    stack.shutdown_all().await;
}
