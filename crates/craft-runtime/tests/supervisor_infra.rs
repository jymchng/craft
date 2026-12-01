//! Architecture, metrics and managed-process integration.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_domain::entities::ProcessRecord;
use craft_domain::state::{ProcessStatus, SessionStatus, TurnStatus};
use craft_execution::{
    ExecutionPolicy, HostEnv, LocalExecutor, ManagerConfig, NullProcessEventSink, ProcessManager,
};
use craft_observability::{MetricsRegistry, metric_catalog as cat};
use craft_runtime::seam::TurnEnd;
use support_supervisor::runner::{BoxFut, RunCtx};
use support_supervisor::{ScriptedRunner, StackOptions, World};

#[test]
fn the_runtime_never_depends_on_a_client() {
    // CLAUDE.md 6: the runtime must not depend on the client that controls it.
    let manifest = include_str!("../Cargo.toml");
    let deps: String = manifest
        .split("[dev-dependencies]")
        .next()
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    for forbidden in ["craft-server", "craft-client", "craft-tui", "craft-cli"] {
        assert!(
            !deps.contains(forbidden),
            "craft-runtime must not depend on {forbidden}"
        );
    }
}

#[tokio::test]
async fn supervisor_metrics_follow_the_catalog() {
    let world = World::new().await;
    let registry = MetricsRegistry::with_catalog();
    let runner = ScriptedRunner::complete();
    let mut opts = StackOptions::new(runner.clone());
    opts.metrics = Some(registry.clone());
    let stack = world.stack(opts).await;
    assert_eq!(
        registry.gauge(&cat::WORKERS_ACTIVE, &[]).unwrap().get(),
        1.0
    );

    let mut turns = Vec::new();
    for i in 0..2 {
        let s = stack.create_session(&world).await;
        turns.push(stack.start_turn(&world, s, &format!("t{i}")).await);
    }
    for t in &turns {
        stack.wait_turn(*t, TurnStatus::Completed).await;
    }
    assert_eq!(
        registry
            .histogram(&cat::QUEUE_LATENCY_SECONDS, &[])
            .unwrap()
            .count(),
        2
    );
    assert_eq!(
        registry
            .histogram(&cat::RUNTIME_EXECUTION_DURATION_SECONDS, &[])
            .unwrap()
            .count(),
        2
    );
    stack
        .eventually("gauges settle", || async {
            registry.gauge(&cat::SESSIONS_ACTIVE, &[]).unwrap().get() == 0.0
                && registry.gauge(&cat::SESSIONS_QUEUED, &[]).unwrap().get() == 0.0
        })
        .await;
    stack.shutdown_all().await;
}

#[tokio::test]
async fn recoveries_and_restarts_are_counted() {
    let world = World::new().await;
    let registry = MetricsRegistry::with_catalog();
    let runner = ScriptedRunner::new(|ctx: RunCtx| -> BoxFut {
        Box::pin(async move {
            if ctx.call == 1 {
                ctx.cancel.cancelled().await;
                return TurnEnd::Interrupted;
            }
            TurnEnd::Completed
        })
    });
    let mut opts = StackOptions::new(runner.clone()).workers(2, 1);
    opts.metrics = Some(registry.clone());
    let stack = world.stack(opts).await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "work").await;
    runner.wait_started(1).await;
    let lease = stack.ports.leases.get(&session).await.unwrap().unwrap();
    world.clock.set(lease.expires_at);
    stack.hosts[1].heartbeat_once().await;
    stack.sup.monitor_once().await.unwrap();
    stack.wait_turn(turn, TurnStatus::Completed).await;

    let resumed = registry
        .counter(&cat::RUNTIME_RECOVERIES_TOTAL, &["resumed"])
        .unwrap();
    assert_eq!(resumed.get(), 1.0);
    let restarts = registry
        .counter(&cat::WORKER_RESTARTS_TOTAL, &["lease_expired"])
        .unwrap();
    assert_eq!(restarts.get(), 1.0);
    assert!(
        registry
            .counter(&cat::HEARTBEAT_FAILURES_TOTAL, &[])
            .unwrap()
            .get()
            >= 1.0
    );
    stack.shutdown_all().await;
}

fn process_manager(root: &std::path::Path) -> Arc<ProcessManager> {
    let mut env = BTreeMap::new();
    env.insert("PATH".to_owned(), "/usr/bin:/bin".to_owned());
    let policy = Arc::new(
        ExecutionPolicy::builder([root.to_path_buf()])
            .host_env(HostEnv::Fixed(env))
            .build()
            .unwrap(),
    );
    let executor = Arc::new(LocalExecutor::new(policy.clone()));
    Arc::new(
        ProcessManager::new(
            executor,
            Arc::new(NullProcessEventSink),
            ManagerConfig::for_policy(&policy),
        )
        .unwrap(),
    )
}

fn orphan_process(
    session: craft_domain::ids::SessionId,
    runtime: craft_domain::ids::RuntimeId,
) -> ProcessRecord {
    let now = craft_domain::clock::test_epoch();
    let mut p = ProcessRecord::new(
        runtime,
        session,
        "sleep",
        vec!["1000".into()],
        "/work/demo",
        None,
        now,
    )
    .unwrap();
    // A pid that cannot exist: the previous daemon's process is long gone.
    p.mark_running(4_194_000, now).unwrap();
    p
}

#[tokio::test]
async fn a_live_process_of_a_lost_runtime_needs_intervention_and_is_marked_lost() {
    let world = World::new().await;
    let tmp = tempfile::tempdir().unwrap();
    let runner = ScriptedRunner::new(|ctx: RunCtx| -> BoxFut {
        Box::pin(async move {
            let t = ctx.assignment.token;
            ctx.gateway
                .put_process(&t, orphan_process(t.session_id, t.runtime_id), None)
                .await
                .unwrap();
            ctx.cancel.cancelled().await;
            TurnEnd::Interrupted
        })
    });
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "serve").await;
    runner.wait_started(1).await;
    stack
        .eventually("process recorded", || async {
            !stack
                .ports
                .processes
                .list_active(&session)
                .await
                .unwrap()
                .is_empty()
        })
        .await;

    // A new daemon (new supervisor over the same store) with process supervision.
    let runner2 = ScriptedRunner::complete();
    let mut opts = StackOptions::new(runner2.clone());
    opts.process_manager = Some(process_manager(tmp.path()));
    let second = world.stack(opts).await;
    let report = second.sup.recover_on_startup().await.unwrap();
    assert_eq!(report.recovery.sessions_interrupted, vec![session]);
    assert_eq!(
        second.session_status(session).await,
        SessionStatus::Interrupted
    );
    assert_eq!(second.turn_status(turn).await, TurnStatus::Interrupted);
    assert_eq!(runner2.runs(), 0, "a lost process is not re-run");
    let procs = second.ports.processes.list_active(&session).await.unwrap();
    assert_eq!(procs.len(), 1);
    assert_eq!(
        procs[0].status,
        ProcessStatus::Lost,
        "the process is marked lost"
    );
    stack.shutdown_all().await;
    second.shutdown_all().await;
}

#[tokio::test]
async fn leftover_process_records_of_settled_sessions_are_reconciled_at_startup() {
    let world = World::new().await;
    let tmp = tempfile::tempdir().unwrap();
    let runner = ScriptedRunner::complete();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "done").await;
    stack.wait_turn(turn, TurnStatus::Completed).await;
    // A record the previous daemon left `running` for a finished session.
    let leftover = orphan_process(session, craft_domain::ids::RuntimeId::new());
    stack
        .ports
        .processes
        .create(leftover.clone())
        .await
        .unwrap();
    stack.shutdown_all().await;

    let mut opts = StackOptions::new(ScriptedRunner::complete());
    opts.process_manager = Some(process_manager(tmp.path()));
    let second = world.stack(opts).await;
    let report = second.sup.recover_on_startup().await.unwrap();
    assert_eq!(report.processes_reconciled, 1);
    let stored = second.ports.processes.get(&leftover.id).await.unwrap();
    assert_eq!(stored.status, ProcessStatus::Lost);
    second.shutdown_all().await;
}
