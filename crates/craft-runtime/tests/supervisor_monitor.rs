//! Heartbeat, stall and lease thresholds with a manual clock: boundary
//! conditions on both sides.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use chrono::Duration;
use craft_application::ports::WorkerGateway;
use craft_domain::clock::Clock;
use craft_domain::state::{RuntimeStatus, SessionStatus, WorkerStatus};
use craft_runtime::worker::is_fenced;
use support_supervisor::{ScriptedRunner, StackOptions, World};

#[tokio::test]
async fn a_silent_runtime_is_stalled_strictly_after_the_threshold_and_a_heartbeat_revives_it() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let session = stack.create_session(&world).await;
    stack.start_turn(&world, session, "work").await;
    runner.wait_started(1).await;
    let token = runner.log()[0].token;
    // Defaults: interval 10 s, threshold 3 -> stall after 30 s of silence.
    let started = world.clock.now();

    world.clock.set(started + Duration::seconds(30));
    let r = stack.sup.monitor_once().await.unwrap();
    assert!(
        r.runtimes_stalled.is_empty(),
        "exactly at the threshold is still healthy"
    );

    world.clock.set(started + Duration::seconds(31));
    let r = stack.sup.monitor_once().await.unwrap();
    assert_eq!(r.runtimes_stalled, vec![token.runtime_id]);
    assert_eq!(
        stack.runtime_status(session).await,
        Some(RuntimeStatus::Stalled)
    );
    assert_eq!(stack.count_events(session, "runtime.stalled").await, 1);

    // Not stalled twice.
    let r = stack.sup.monitor_once().await.unwrap();
    assert!(r.runtimes_stalled.is_empty());
    assert_eq!(stack.count_events(session, "runtime.stalled").await, 1);

    // The worker comes back before the lease expires: it keeps the runtime.
    stack.gateway.heartbeat(&token, None, None).await.unwrap();
    assert_eq!(
        stack.runtime_status(session).await,
        Some(RuntimeStatus::Running)
    );
    let r = stack.sup.monitor_once().await.unwrap();
    assert!(r.recovered.is_empty());
    assert_eq!(runner.runs(), 1);
    stack.shutdown_all().await;
}

#[tokio::test]
async fn lease_expiry_triggers_recovery_exactly_at_the_boundary() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world
        .stack(StackOptions::new(runner.clone()).workers(2, 1))
        .await;
    let session = stack.create_session(&world).await;
    stack.start_turn(&world, session, "work").await;
    runner.wait_started(1).await;
    let token = runner.log()[0].token;
    let lease = stack.ports.leases.get(&session).await.unwrap().unwrap();

    world
        .clock
        .set(lease.expires_at - Duration::milliseconds(1));
    let r = stack.sup.monitor_once().await.unwrap();
    assert!(r.recovered.is_empty(), "a live lease is never recovered");

    world.clock.set(lease.expires_at);
    stack.hosts[1].heartbeat_once().await; // the healthy worker keeps beating
    let r = stack.sup.monitor_once().await.unwrap();
    assert_eq!(
        r.recovered,
        vec![session],
        "expired (exclusive) leases are recovered"
    );

    // The silent worker is recorded offline and the session moves to the
    // other worker under a higher generation.
    let old = stack.ports.workers.get(&token.worker_id).await.unwrap();
    assert_eq!(old.status, WorkerStatus::Offline);
    runner.wait_started(2).await;
    let log = runner.log();
    assert_eq!(log[1].generation, token.generation.get() + 1);
    assert_ne!(log[1].token.worker_id, token.worker_id);
    assert!(is_fenced(
        &stack
            .gateway
            .heartbeat(&token, None, None)
            .await
            .unwrap_err()
    ));
    stack.shutdown_all().await;
}

#[tokio::test]
async fn idle_workers_become_unhealthy_then_offline_and_stop_receiving_work() {
    let world = World::new().await;
    let runner = ScriptedRunner::complete();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let id = stack.hosts[0].id();
    let t0 = world.clock.now();

    // interval 10 s: missed = floor(elapsed / 10) - 1; unhealthy at 3, offline at 6.
    world.clock.set(t0 + Duration::seconds(39));
    let r = stack.sup.monitor_once().await.unwrap();
    assert!(
        r.workers_unhealthy.is_empty(),
        "2 missed intervals are tolerated"
    );

    world.clock.set(t0 + Duration::seconds(40));
    let r = stack.sup.monitor_once().await.unwrap();
    assert_eq!(r.workers_unhealthy, vec![id]);
    assert_eq!(
        stack.ports.workers.get(&id).await.unwrap().status,
        WorkerStatus::Unhealthy
    );

    // An unhealthy worker receives no new assignments.
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "waits").await;
    assert_eq!(runner.runs(), 0);
    assert_eq!(stack.sup.queued(), 1);

    // A heartbeat from the worker recovers it, and the queued turn runs.
    stack.hosts[0].heartbeat_once().await;
    assert_eq!(
        stack.ports.workers.get(&id).await.unwrap().status,
        WorkerStatus::Ready
    );
    stack.sup.dispatch().await;
    stack
        .wait_turn(turn, craft_domain::state::TurnStatus::Completed)
        .await;

    world.clock.set(t0 + Duration::seconds(40 + 70));
    let r = stack.sup.monitor_once().await.unwrap();
    assert_eq!(r.workers_offline, vec![id]);
    stack.shutdown_all().await;
    let _ = SessionStatus::Created;
}

#[tokio::test(start_paused = true)]
async fn the_heartbeat_loop_renews_the_lease_on_its_interval() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let mut opts = StackOptions::new(runner.clone());
    opts.host.spawn_heartbeat = true;
    opts.host.heartbeat_interval = std::time::Duration::from_secs(10);
    let stack = world.stack(opts).await;
    let session = stack.create_session(&world).await;
    stack.start_turn(&world, session, "work").await;
    runner.wait_started(1).await;
    let token = runner.log()[0].token;
    let first = stack.ports.leases.get(&session).await.unwrap().unwrap();

    // Domain time and runtime time advance together.
    world.clock.advance(Duration::seconds(10));
    tokio::time::sleep(std::time::Duration::from_secs(11)).await;
    stack
        .eventually("lease renewed", || async {
            stack
                .ports
                .leases
                .get(&session)
                .await
                .unwrap()
                .unwrap()
                .expires_at
                > first.expires_at
        })
        .await;
    let rt = stack.ports.runtimes.get(&token.runtime_id).await.unwrap();
    assert_eq!(rt.heartbeat_at, Some(world.clock.now()));
    assert_eq!(stack.count_events(session, "runtime.heartbeat").await, 0);
    stack.shutdown_all().await;
}
