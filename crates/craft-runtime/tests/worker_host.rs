//! The in-process worker host on its own: bounded intake, duplicate and
//! closed handling, idempotent stop, bounded steer inbox, clean shutdown.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use std::sync::Arc;
use std::time::Duration;

use craft_application::ports::{RandomIdGenerator, WorkerGateway};
use craft_domain::entities::FencingToken;
use craft_domain::ids::{ExecutionId, RuntimeId, SessionId, TurnId, WorkerId};
use craft_domain::sequence::Generation;
use craft_runtime::seam::{SteerMessage, TurnAssignment, WorkspaceRef};
use craft_runtime::worker::{
    AssignError, CancelMode, DeliverError, EventFactory, GatewayConfig, HostConfig, HostDeps,
    HostEvent, Settlement, StopResult, StoreGateway, StoreWorkerDirectory, WorkerEndpoint,
    WorkerHost,
};
use support_supervisor::{ScriptedRunner, World};
use tokio::sync::mpsc;

fn assignment(worker: WorkerId) -> TurnAssignment {
    TurnAssignment {
        token: FencingToken {
            session_id: SessionId::new(),
            runtime_id: RuntimeId::new(),
            generation: Generation::INITIAL,
            worker_id: worker,
        },
        turn_id: TurnId::new(),
        execution_id: ExecutionId::new(),
        workspace: WorkspaceRef {
            workspace_id: craft_domain::ids::WorkspaceId::new(),
            root: "/work".into(),
            executor_id: craft_domain::ids::ExecutorId::new(),
        },
        resume: false,
        activated_skills: Vec::new(),
    }
}

async fn host(
    world: &World,
    runner: Arc<ScriptedRunner>,
    config: HostConfig,
) -> (Arc<WorkerHost>, mpsc::Receiver<HostEvent>) {
    let ports = world.ports();
    let factory = EventFactory::new(world.clock.clone(), Arc::new(RandomIdGenerator));
    let gateway: Arc<dyn WorkerGateway> = Arc::new(StoreGateway::new(
        ports.clone(),
        factory.clone(),
        GatewayConfig::default(),
    ));
    let (tx, rx) = mpsc::channel(16);
    let host = WorkerHost::start(
        HostDeps {
            runner,
            gateway,
            directory: Arc::new(StoreWorkerDirectory::new(
                ports.workers.clone(),
                world.clock.clone(),
            )),
            events_tx: tx,
            clock: world.clock.clone(),
            factory,
        },
        config,
    )
    .await
    .unwrap();
    (Arc::new(host), rx)
}

fn config(capacity: u32) -> HostConfig {
    HostConfig {
        capacity,
        spawn_heartbeat: false,
        cancel_grace: Duration::from_millis(100),
        steer_capacity: 2,
        ..HostConfig::default()
    }
}

#[tokio::test]
async fn the_intake_is_bounded_and_rejects_duplicates_and_closed_hosts() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let (host, _rx) = host(&world, runner.clone(), config(2)).await;
    let a = assignment(host.id());
    let b = assignment(host.id());
    let c = assignment(host.id());
    host.assign(a.clone()).unwrap();
    host.assign(b.clone()).unwrap();
    assert!(
        matches!(host.assign(c), Err(AssignError::Full(_))),
        "at capacity"
    );
    let mut dup = assignment(host.id());
    dup.token.session_id = a.token.session_id;
    assert!(matches!(host.assign(dup), Err(AssignError::Duplicate(_))));
    let mut expected = vec![a.token.session_id, b.token.session_id];
    expected.sort();
    assert_eq!(host.running_sessions(), expected);

    let report = host.shutdown(Duration::from_secs(2)).await;
    assert_eq!(report.leaked_tasks, 0);
    assert_eq!(host.running(), 0);
    assert!(matches!(
        host.assign(assignment(host.id())),
        Err(AssignError::Closed(_))
    ));
    // Idempotent.
    assert_eq!(host.shutdown(Duration::from_secs(1)).await.leaked_tasks, 0);
}

#[tokio::test]
async fn stopping_is_idempotent_and_the_steer_inbox_is_bounded() {
    let world = World::new().await;
    let runner = ScriptedRunner::new(|ctx| {
        Box::pin(async move {
            // Never reads its inbox (but keeps it open); honours cancellation.
            let _inbox = ctx.inbox;
            ctx.cancel.cancelled().await;
            craft_runtime::seam::TurnEnd::Interrupted
        })
    });
    let (host, mut rx) = host(&world, runner.clone(), config(2)).await;
    let a = assignment(host.id());
    let session = a.token.session_id;
    host.assign(a).unwrap();
    runner.wait_started(1).await;

    assert_eq!(
        host.deliver(&session, SteerMessage::Input("1".into())),
        Ok(())
    );
    assert_eq!(
        host.deliver(&session, SteerMessage::Input("2".into())),
        Ok(())
    );
    assert_eq!(
        host.deliver(&session, SteerMessage::Input("3".into())),
        Err(DeliverError::Full),
        "a runner that does not read cannot make the inbox grow"
    );
    assert_eq!(
        host.deliver(&SessionId::new(), SteerMessage::Input("x".into())),
        Err(DeliverError::NotRunning)
    );

    assert_eq!(
        host.stop_turn(&session, CancelMode::Interrupt).await,
        StopResult::Stopped
    );
    assert_eq!(
        host.stop_turn(&session, CancelMode::Interrupt).await,
        StopResult::NotRunning
    );
    // The token is not backed by a lease, so nothing could be persisted: the
    // host reports that it is no longer the owner instead of writing.
    let HostEvent::TurnEnded(report) = rx.recv().await.unwrap();
    assert_eq!(report.settlement, Settlement::LeaseLost);
    host.shutdown(Duration::from_secs(1)).await;
}
