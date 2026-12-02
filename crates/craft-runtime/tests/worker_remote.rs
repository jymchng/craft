//! The worker channel (ADR 0018): authentication, identity binding, fencing
//! across the wire, hostile input, and worker loss (AC-007) with hosts that
//! reach the control plane only through the channel.
//!
//! The full gateway contract and fencing suites also run against the remote
//! gateway: `CRAFT_TEST_REMOTE_WORKERS=1 cargo test -p craft-runtime --test
//! worker_gateway --test worker_contract` (see `support_supervisor/remote.rs`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use std::sync::Arc;
use std::time::Duration;

use craft_application::ports::{PortError, WorkerGateway};
use craft_domain::clock::Clock;
use craft_domain::entities::{FencingToken, Item, ItemPayload, UserMessage};
use craft_domain::ids::{SessionId, TurnId, WorkerId};
use craft_domain::sequence::Ordinal;
use craft_domain::state::{RuntimeStatus, SessionStatus, TurnStatus};
use craft_runtime::context::ConversationSource;
use craft_runtime::seam::TurnEnd;
use craft_runtime::worker::is_fenced;
use craft_runtime::worker::remote::{
    ControlLink, Hello, PeerConfig, RemoteConversationSource, RpcPeer, Secret, VersionRange,
    WireErrorCode, WorkerAgent, accept, worker_handshake,
};
use proptest::prelude::*;
use support_supervisor::remote::{self, RemoteWorker, settings};
use support_supervisor::runner::{BoxFut, RunCtx};
use support_supervisor::{Gate, ScriptedRunner, Stack, StackOptions, World};
use tokio::io::AsyncWriteExt;

fn remote_opts(runner: Arc<ScriptedRunner>) -> StackOptions {
    let mut o = StackOptions::new(runner);
    o.remote = true;
    o
}

fn item(world: &World, session: SessionId, turn: TurnId, ordinal: u64) -> Item {
    Item::new(
        session,
        turn,
        Ordinal::new(ordinal).unwrap(),
        ItemPayload::UserMessage(UserMessage { text: "x".into() }),
        world.clock.now(),
    )
}

/// A stack whose single remote worker runs a blocking turn.
async fn live(world: &World, workers: usize) -> (Stack, Arc<ScriptedRunner>, FencingToken) {
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world
        .stack(remote_opts(runner.clone()).workers(workers, 2))
        .await;
    let session = stack.create_session(world).await;
    stack.start_turn(world, session, "work").await;
    runner.wait_started(1).await;
    let token = runner.log()[0].token;
    (stack, runner, token)
}

#[tokio::test]
async fn a_turn_runs_to_completion_through_the_channel() {
    let world = World::new().await;
    let runner = ScriptedRunner::complete();
    let stack = world.stack(remote_opts(runner.clone())).await;
    assert!(stack.gateway.is_remote());
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "hello").await;
    stack.wait_turn(turn, TurnStatus::Completed).await;
    // The supervisor got the report over the wire and settled the runtime.
    stack
        .eventually("runtime settled", || async {
            stack.runtime_status(session).await.is_none()
                || stack.runtime_status(session).await == Some(RuntimeStatus::Terminated)
        })
        .await;
    assert_eq!(stack.count_events(session, "turn.completed").await, 1);
    assert_eq!(runner.log()[0].token.worker_id, stack.hosts[0].id());
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_token_of_another_worker_is_fenced_by_the_connection_binding() {
    let world = World::new().await;
    let (stack, _runner, token) = live(&world, 1).await;
    let forged = FencingToken {
        worker_id: WorkerId::new(),
        ..token
    };
    let rw: &RemoteWorker = &stack.remote_workers[0];
    let gw = rw.gateway();
    let e = gw.heartbeat(&forged, None, None).await.unwrap_err();
    assert!(is_fenced(&e), "{e}");
    let e = gw
        .put_item(&forged, item(&world, token.session_id, TurnId::new(), 1))
        .await
        .unwrap_err();
    assert!(is_fenced(&e), "{e}");
    // The real token still works over the same connection.
    gw.heartbeat(&token, None, None).await.unwrap();
    stack.shutdown_all().await;
}

#[tokio::test]
async fn tool_commits_are_fenced_by_token_or_by_the_live_lease() {
    use craft_application::ports::{AppendOptions, UnitOfWork, WriteBatch};
    use craft_domain::entities::ToolExecution;
    use craft_domain::names::ToolId;
    use craft_runtime::worker::remote::RemoteToolCommits;

    let world = World::new().await;
    let (stack, _runner, token) = live(&world, 1).await;
    let commits =
        RemoteToolCommits::new(stack.remote_workers[0].peer.clone() as Arc<dyn ControlLink>);
    let turn = stack.turns_of(token.session_id).await[0];
    let record = |runtime| {
        let mut t = ToolExecution::request(
            token.session_id,
            turn,
            ToolId::new("shell.exec").unwrap(),
            serde_json::json!({}),
            world.clock.now(),
        );
        t.runtime_id = Some(runtime);
        t
    };
    // Record-only (no append options): authorised by this worker's lease.
    let rec = record(token.runtime_id);
    commits
        .commit(WriteBatch::new().tool_execution(rec.clone()))
        .await
        .unwrap();
    assert_eq!(
        stack.ports.tool_executions.get(&rec.id).await.unwrap().id,
        rec.id
    );
    // A record of another runtime is fenced.
    let e = commits
        .commit(WriteBatch::new().tool_execution(record(craft_domain::ids::RuntimeId::new())))
        .await
        .unwrap_err();
    assert!(is_fenced(&e), "{e}");
    // Events require the token; a forged token is fenced.
    let forged = FencingToken {
        worker_id: WorkerId::new(),
        ..token
    };
    let e = commits
        .commit(
            WriteBatch::new()
                .tool_execution(record(token.runtime_id))
                .append_events(
                    token.session_id,
                    vec![support_supervisor::helpers::plain_event(
                        &world.clock,
                        token.session_id,
                    )],
                    AppendOptions::fenced(forged),
                ),
        )
        .await
        .unwrap_err();
    assert!(is_fenced(&e), "{e}");
    // Anything but tool records and their events is refused locally.
    let e = commits
        .commit(
            WriteBatch::new()
                .append_events(SessionId::new(), vec![], AppendOptions::fenced(token))
                .tool_execution(record(token.runtime_id)),
        )
        .await
        .unwrap_err();
    assert!(matches!(e, PortError::Constraint(_)), "{e}");
    stack.shutdown_all().await;
}

#[tokio::test]
async fn reads_are_limited_to_sessions_assigned_to_the_worker() {
    let world = World::new().await;
    let (stack, _runner, token) = live(&world, 1).await;
    let rw = &stack.remote_workers[0];
    #[derive(Debug)]
    struct NoFiles;
    #[async_trait::async_trait]
    impl craft_runtime::worker::remote::ProjectFileReader for NoFiles {
        async fn read_project_file(
            &self,
            _w: &craft_runtime::seam::WorkspaceRef,
            _r: &str,
            _m: usize,
        ) -> craft_application::ports::PortResult<Option<String>> {
            Ok(None)
        }
    }
    let source =
        RemoteConversationSource::new(rw.peer.clone() as Arc<dyn ControlLink>, Arc::new(NoFiles));
    // The assigned session is readable (the in-memory source knows nothing
    // about it: not found, but not fenced) ...
    let assigned = source.items(&token.session_id).await;
    assert!(assigned.as_ref().is_ok_and(Vec::is_empty) || assigned.is_err());
    if let Err(e) = &assigned {
        assert!(!is_fenced(e), "{e}");
    }
    // ... another session is not.
    let other = stack.create_session(&world).await;
    let e = source.items(&other).await.unwrap_err();
    assert!(is_fenced(&e), "{e}");
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_lost_worker_process_is_recovered_and_its_zombie_token_is_fenced() {
    // AC-007 over the channel: the worker "process" disappears (its slot is
    // revoked as the pool does on exit); the supervisor fences the old
    // generation and resumes the turn on the other worker; the zombie's
    // token can write nothing afterwards.
    let world = World::new().await;
    let gate = Gate::closed();
    let g2 = gate.clone();
    let runner = ScriptedRunner::new(move |ctx: RunCtx| -> BoxFut {
        let gate = g2.clone();
        Box::pin(async move {
            if ctx.call == 1 {
                ctx.cancel.cancelled().await;
                return TurnEnd::Interrupted;
            }
            tokio::select! {
                () = ctx.cancel.cancelled() => TurnEnd::Interrupted,
                () = gate.wait() => TurnEnd::Completed,
            }
        })
    });
    let stack = world.stack(remote_opts(runner.clone()).workers(2, 2)).await;
    let session = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, session, "long task").await;
    runner.wait_started(1).await;
    let first = runner.log()[0].clone();
    let dead = stack
        .remote_workers
        .iter()
        .find(|w| w.binding.worker_id() == Some(first.token.worker_id))
        .expect("the worker that runs the turn");

    dead.binding.revoke().await;

    runner.wait_started(2).await;
    let second = runner.log()[1].clone();
    assert!(second.resume, "resumed, not restarted");
    assert_eq!(second.turn, turn);
    assert_eq!(second.generation, first.generation + 1);
    assert_ne!(second.token.worker_id, first.token.worker_id);
    let types = stack.event_types(session).await;
    assert!(types.iter().any(|t| t == "worker.lost"), "{types:?}");

    // The zombie (old token) is fenced on every write, even through the
    // control plane's own gateway.
    let e = stack
        .gateway
        .store()
        .put_item(&first.token, item(&world, session, turn, 99))
        .await
        .unwrap_err();
    assert!(is_fenced(&e), "{e}");
    let e = stack
        .gateway
        .store()
        .heartbeat(&first.token, None, None)
        .await
        .unwrap_err();
    assert!(is_fenced(&e), "{e}");
    // And its channel is closed: nothing reaches the control plane.
    let e = dead
        .gateway()
        .heartbeat(&first.token, None, None)
        .await
        .unwrap_err();
    assert!(matches!(e, PortError::Unavailable(_)), "{e}");

    gate.open();
    stack.wait_turn(turn, TurnStatus::Completed).await;
    stack.wait_session(session, SessionStatus::Completed).await;
    stack.shutdown_all().await;
}

#[tokio::test]
async fn shutdown_through_the_channel_parks_running_turns_for_recovery() {
    let world = World::new().await;
    let (stack, _runner, token) = live(&world, 1).await;
    let report = stack.sup.shutdown(Some(Duration::from_secs(5))).await;
    assert_eq!(report.leaked_tasks, 0, "{report:?}");
    assert!(!report.timed_out, "{report:?}");
    assert_eq!(report.workers_signalled, 1);
    // Nothing finalized: the session is resumable after a restart.
    assert_eq!(
        stack.session_status(token.session_id).await,
        SessionStatus::Recovering
    );
    assert!(stack.remote_workers[0].agent.shutdown_report().is_some());
}

// ---- handshake and authentication -------------------------------------------

async fn handshake_with(
    hello_secret: &str,
    slot: &str,
    protocol: VersionRange,
) -> Result<(), WireErrorCode> {
    let world = World::new().await;
    let stack = world
        .stack(StackOptions::new(ScriptedRunner::complete()))
        .await;
    let services = remote::services(
        &stack.ports,
        &world.store,
        world.clock.clone(),
        stack.gateway.store().clone(),
        world.policies.clone(),
    );
    let binding = craft_runtime::worker::remote::WorkerBinding::new(
        "slot-a",
        Secret::new("right-secret".into()),
        services,
        stack.sup.clone(),
        craft_runtime::worker::remote::EndpointConfig::default(),
    );
    let (control, worker) = tokio::net::UnixStream::pair().unwrap();
    let (cr, cw) = control.into_split();
    let b = binding.clone();
    let server = tokio::spawn(async move {
        accept(
            cr,
            cw,
            move |s| (s == b.slot()).then(|| b.clone()),
            |_| settings(),
            PeerConfig::default(),
            Duration::from_secs(2),
        )
        .await
        .map(|_| ())
    });
    let (mut wr, mut ww) = worker.into_split();
    let hello = Hello {
        protocol,
        worker_version: "test".into(),
        slot: slot.into(),
        secret: Secret::new(hello_secret.into()),
        resume: None,
    };
    let r = worker_handshake(&mut wr, &mut ww, &hello, Duration::from_secs(2)).await;
    let _ = server.await;
    match r {
        Ok(_) => Ok(()),
        Err(craft_runtime::worker::remote::HandshakeError::Refused(e)) => Err(e.code),
        Err(e) => panic!("unexpected handshake failure: {e}"),
    }
}

#[tokio::test]
async fn the_handshake_checks_secret_slot_and_version() {
    assert_eq!(
        handshake_with("right-secret", "slot-a", VersionRange::current()).await,
        Ok(())
    );
    assert_eq!(
        handshake_with("wrong-secret", "slot-a", VersionRange::current()).await,
        Err(WireErrorCode::Unauthenticated)
    );
    assert_eq!(
        handshake_with("right-secret", "slot-b", VersionRange::current()).await,
        Err(WireErrorCode::Unauthenticated)
    );
    assert_eq!(
        handshake_with("right-secret", "slot-a", VersionRange { min: 90, max: 99 }).await,
        Err(WireErrorCode::VersionMismatch)
    );
}

#[tokio::test]
async fn a_slot_accepts_one_live_connection_and_resume_must_match_the_identity() {
    let world = World::new().await;
    let (stack, _runner, token) = live(&world, 1).await;
    let rw = &stack.remote_workers[0];
    let mut hello = Hello {
        protocol: VersionRange::current(),
        worker_version: "test".into(),
        slot: rw.binding.slot().into(),
        secret: rw.secret.clone(),
        resume: Some(token.worker_id),
    };
    // Live connection: a second one is refused.
    assert!(rw.binding.authenticate(&hello).is_err());
    rw.peer.close(Duration::from_secs(1)).await;
    stack
        .eventually("binding sees the closed channel", || async {
            !rw.binding.is_connected()
        })
        .await;
    // Reconnect with the bound identity: accepted; any other identity or a
    // fresh registration: refused.
    assert!(rw.binding.authenticate(&hello).is_ok());
    hello.resume = Some(WorkerId::new());
    assert!(rw.binding.authenticate(&hello).is_err());
    hello.resume = None;
    assert!(rw.binding.authenticate(&hello).is_err());
    // A revoked slot accepts nobody.
    rw.binding.revoke().await;
    hello.resume = Some(token.worker_id);
    assert!(rw.binding.authenticate(&hello).is_err());
}

// ---- hostile input -------------------------------------------------------------

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, .. ProptestConfig::default() })]

    /// Arbitrary bytes at the handshake never panic and never authenticate.
    #[test]
    fn hostile_bytes_at_the_handshake_are_refused(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        rt().block_on(async {
            let (control, mut worker) = tokio::net::UnixStream::pair().unwrap();
            let (cr, cw) = control.into_split();
            let server = tokio::spawn(async move {
                accept(
                    cr,
                    cw,
                    |_| None,
                    |_| settings(),
                    PeerConfig::default(),
                    Duration::from_millis(200),
                )
                .await
                .is_ok()
            });
            let _ = worker.write_all(&bytes).await;
            let _ = worker.shutdown().await;
            assert!(!server.await.unwrap(), "hostile bytes authenticated");
        });
    }

    /// Arbitrary bytes on an established channel close it; they never panic
    /// the peer or reach a handler as a valid request.
    #[test]
    fn hostile_bytes_on_an_established_channel_close_it(
        bytes in proptest::collection::vec(any::<u8>(), 1..512),
    ) {
        rt().block_on(async {
            let (a, mut b) = tokio::net::UnixStream::pair().unwrap();
            let (ar, aw) = a.into_split();
            let peer = RpcPeer::start(ar, aw, Arc::new(WorkerAgent::new()), PeerConfig::default());
            // A length prefix that is either absurd or followed by garbage.
            let mut framed = (u32::try_from(bytes.len()).unwrap()).to_be_bytes().to_vec();
            framed.extend(bytes.iter().map(|b| b ^ 0x80));
            let _ = b.write_all(&framed).await;
            let _ = b.shutdown().await;
            tokio::time::timeout(Duration::from_secs(2), peer.closed())
                .await
                .expect("the peer closes");
            peer.close(Duration::from_secs(1)).await;
        });
    }
}

/// The worker's permission broker reads the session's permission mode
/// through the channel (never the trait's local `Default`), for assigned
/// sessions only; span records and delegation calls are scoped the same way.
#[tokio::test]
async fn permission_modes_spans_and_delegation_are_scoped_to_assigned_sessions() {
    use craft_domain::entities::{PermissionMode, SpanRecord};
    use craft_permissions::{PolicyStore, RequestScope};
    use craft_runtime::worker::remote::{RemotePolicyStore, RemoteSpanStore};

    let world = World::new().await;
    let (stack, _runner, token) = live(&world, 1).await;
    let rw = &stack.remote_workers[0];
    let link = rw.peer.clone() as Arc<dyn ControlLink>;
    let policies = RemotePolicyStore::new(Arc::clone(&link));
    let scope = |session| RequestScope {
        session_id: session,
        project_id: craft_domain::ids::ProjectId::new(),
        workspace_id: craft_domain::ids::WorkspaceId::new(),
        agent: None,
    };
    assert_eq!(
        policies
            .permission_mode(&scope(token.session_id))
            .await
            .unwrap(),
        PermissionMode::Default
    );
    let other = stack.create_session(&world).await;
    assert!(policies.permission_mode(&scope(other)).await.is_err());

    let spans = RemoteSpanStore::new(Arc::clone(&link));
    let span = |session| {
        let mut s = SpanRecord::start(
            craft_domain::trace::TraceId::new(),
            craft_domain::trace::SpanId::new(),
            None,
            "tool.execution",
            world.clock.now(),
        );
        s.session_id = Some(session);
        s
    };
    use craft_application::ports::SpanStore;
    let e = spans.record(span(other)).await.unwrap_err();
    assert!(is_fenced(&e), "{e}");
    stack.shutdown_all().await;
}

/// A worker's permission broker reads the turn's skill pre-approvals from the
/// control plane through the channel, for its assigned sessions only.
#[tokio::test]
async fn skill_pre_approvals_reach_the_worker_for_assigned_sessions_only() {
    use craft_domain::ids::UserId;
    use craft_permissions::{
        PolicyStore, PreApprovalContext, PreApprovalSource, RequestScope,
        pre_approvals_from_allowed_tools,
    };
    use craft_runtime::worker::remote::RemotePolicyStore;

    let world = World::new().await;
    let (stack, _runner, token) = live(&world, 1).await;
    let link = stack.remote_workers[0].peer.clone() as Arc<dyn ControlLink>;
    let policies = RemotePolicyStore::new(Arc::clone(&link));
    let scope = |session| RequestScope {
        session_id: session,
        project_id: craft_domain::ids::ProjectId::new(),
        workspace_id: craft_domain::ids::WorkspaceId::new(),
        agent: None,
    };
    let turn = TurnId::new();
    let set = pre_approvals_from_allowed_tools(
        &PreApprovalSource::skill("git-helper"),
        &["Bash(git add:*)".to_owned()],
        PreApprovalContext {
            session_id: token.session_id,
            created_by: UserId::new(),
            now: world.clock.now(),
        },
    );
    world
        .policies
        .set_pre_approvals(token.session_id, turn, set.approvals.clone());

    let read = policies
        .pre_approvals(&scope(token.session_id), turn)
        .await
        .unwrap();
    assert_eq!(read, set.approvals);
    // Another turn of the session: nothing.
    assert!(
        policies
            .pre_approvals(&scope(token.session_id), TurnId::new())
            .await
            .unwrap()
            .is_empty()
    );
    // A session this worker is not assigned: refused.
    let other = stack.create_session(&world).await;
    assert!(policies.pre_approvals(&scope(other), turn).await.is_err());
    stack.shutdown_all().await;
}
