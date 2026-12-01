//! Replay modes end to end over the real services, the production fenced
//! gateway and the real agent loop (PRD 04 §16.4).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use craft_application::ports::{
    ApprovalRepo, EventFilter, EventStore, ExecutionRepo, ProviderInvocationRepo, TurnRepo,
};
use craft_application::services::debug::{ComparisonVerdict, steps};
use craft_application::services::{CreateReplay, ReplayService};
use craft_domain::entities::{
    DivergenceKind, ExecutionKind, ReplayConfiguration, ReplayManifest, ReplayMode, ReplayPolicy,
    SideEffectClass,
};
use craft_domain::events::{EventKind, EventType};
use craft_domain::ids::{ExecutionId, SessionId, TurnId};
use craft_domain::names::ToolId;
use craft_domain::state::{ExecutionStatus, ReplayStatus, TurnStatus};
use craft_provider::Provider;
use craft_provider_testing::provider::{MockToolCall, MockedProvider};
use craft_provider_testing::recording::Cassette;
use craft_runtime::seam::TurnEnd;
use support::{CountingToolHost, NoNetworkProvider, TIME_OUTPUT, World};
use tokio_util::sync::CancellationToken;

const MODEL: &str = "test-model";
const PROMPT: &str = "what time is it? then write it down";

fn tools(w_clock: Arc<dyn craft_application::ports::Clock>) -> CountingToolHost {
    CountingToolHost::new(w_clock)
        .with_tool("get_time", TIME_OUTPUT, SideEffectClass::PureReadOnly)
        .with_tool("write_file", "written", SideEffectClass::SideEffecting)
}

fn multi_step_provider() -> MockedProvider {
    MockedProvider::builder()
        .id("scripted")
        .model(MODEL)
        .scenario()
        .respond_with_tool_calls([MockToolCall::new("c1", "get_time")])
        .done()
        .scenario()
        .respond_with_tool_calls([MockToolCall::new("c2", "write_file")
            .arguments(serde_json::json!({"path": "time.txt"}))])
        .done()
        .scenario()
        .respond_with_text("Done: it is noon and I wrote it down.")
        .done()
        .build()
        .unwrap()
}

async fn world() -> World {
    let h_clock: Arc<dyn craft_application::ports::Clock> =
        Arc::new(craft_domain::clock::SystemClock);
    World::new(tools(h_clock), MODEL).await
}

/// Run the multi-step source session; returns (session, execution).
async fn source_run(w: &World) -> (SessionId, ExecutionId) {
    let session = w.new_session("source").await;
    let turn = w.start_turn(session.id, PROMPT).await;
    let runner = w.normal_runner(Arc::new(multi_step_provider()));
    let (end, exec) = w
        .drive(&runner, session.id, turn, CancellationToken::new())
        .await;
    assert_eq!(end, TurnEnd::Completed);
    assert_eq!(w.tools.runs("get_time"), 1);
    assert_eq!(w.tools.runs("write_file"), 1);
    (session.id, exec)
}

async fn create(
    w: &World,
    session: SessionId,
    exec: ExecutionId,
    mode: ReplayMode,
    configuration: ReplayConfiguration,
) -> ReplayManifest {
    w.services
        .replay
        .create(
            w.owner(),
            CreateReplay {
                session_id: session,
                mode,
                source_execution_id: Some(exec),
                source_checkpoint_id: None,
                source_event_sequence: None,
                configuration,
                label: Some("test".into()),
            },
        )
        .await
        .unwrap()
}

async fn replay_turn(w: &World, m: &ReplayManifest) -> (SessionId, TurnId) {
    let exec = ExecutionRepo::get(&w.h.store, &m.target_execution_id.unwrap())
        .await
        .unwrap()
        .value;
    (exec.session_id, exec.trigger_turn_id.unwrap())
}

async fn replay_event_types(w: &World, m: &ReplayManifest) -> Vec<String> {
    EventStore::read_range(
        &w.h.store,
        &m.replay_session_id.unwrap(),
        None,
        None,
        500,
        &EventFilter::default(),
    )
    .await
    .unwrap()
    .iter()
    .map(|e| e.envelope.event_type.as_str().to_owned())
    .filter(|t| t.starts_with("replay."))
    .collect()
}

#[tokio::test]
async fn deterministic_simulation_reproduces_a_multi_step_session_offline() {
    let w = world().await;
    let (session, exec) = source_run(&w).await;
    let before = w.fingerprint(session).await;

    let m = create(
        &w,
        session,
        exec,
        ReplayMode::DeterministicSimulation,
        ReplayConfiguration::default(),
    )
    .await;
    assert_eq!(m.status, ReplayStatus::Created);
    assert!(!ReplayService::requires_confirmation(&m));
    assert_eq!(m.inputs.tool_execution_ids.len(), 2);
    assert_eq!(m.inputs.provider_invocation_ids.len(), 3);
    // Missing inputs are stated honestly: payloads were not captured here.
    assert!(
        m.missing_dependencies
            .iter()
            .any(|d| d.contains("response payload(s) were not captured")),
        "{:?}",
        m.missing_dependencies
    );

    let m = w
        .services
        .replay
        .start(w.owner(), &m.id, false)
        .await
        .unwrap();
    assert_eq!(m.status, ReplayStatus::Running);
    let (rs, rt) = replay_turn(&w, &m).await;
    assert_ne!(rs, session, "a replay never runs in the source session");

    let offline = Arc::new(NoNetworkProvider::new());
    let runner = w.replay_runner(offline.clone());
    let (end, rexec) = w.drive(&runner, rs, rt, CancellationToken::new()).await;
    assert_eq!(end, TurnEnd::Completed);
    assert_eq!(rexec, m.target_execution_id.unwrap());
    // No provider call, no tool execution.
    assert_eq!(offline.calls.load(Ordering::Acquire), 0);
    assert_eq!(w.tools.total_runs(), 2);

    let done = w.services.replay.get(w.owner(), &m.id).await.unwrap();
    assert_eq!(done.status, ReplayStatus::Completed);
    assert_eq!(done.divergence_count, 0, "{done:?}");
    let report = w
        .services
        .replay
        .compare(w.owner(), &m.id, None, None)
        .await
        .unwrap();
    let c = report.comparison.unwrap();
    assert!(
        matches!(
            c.verdict,
            ComparisonVerdict::Identical | ComparisonVerdict::Equivalent
        ),
        "{c:?}"
    );
    // Same tool-call sequence and final text.
    let a = w
        .services
        .replay
        .execution_record(w.owner(), &exec)
        .await
        .unwrap();
    let b = w
        .services
        .replay
        .execution_record(w.owner(), &rexec)
        .await
        .unwrap();
    let names = |r: &craft_application::services::debug::ExecutionRecord| -> Vec<String> {
        steps(r)
            .iter()
            .flat_map(|s| s.calls.iter().map(|c| c.tool_id.to_string()))
            .collect()
    };
    assert_eq!(names(&a), vec!["get_time", "write_file"]);
    assert_eq!(names(&a), names(&b));
    assert_eq!(a.final_text(), b.final_text());
    assert_eq!(b.execution.kind, ExecutionKind::Replay);
    assert_eq!(b.execution.parent_execution_id, Some(exec));
    assert_eq!(b.execution.status, ExecutionStatus::Completed);
    // Replayed tool results are marked as recorded.
    assert!(
        b.tools
            .iter()
            .all(|t| t.execution_backend.as_deref() == Some(craft_replay::RECORDED_BACKEND))
    );

    // The source history is untouched (no event, no revision, no item).
    assert_eq!(w.fingerprint(session).await, before);
    assert_eq!(
        replay_event_types(&w, &m).await,
        vec!["replay.created", "replay.started", "replay.completed"]
    );
}

#[tokio::test]
async fn deterministic_simulation_of_the_recorded_cassette() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../craft-runtime/tests/fixtures/recorded/agent_get_time.cassette.json");
    let cassette = Cassette::load(&path).unwrap();
    let recorded = cassette.to_mocked_provider().await.unwrap();
    let w = World::new(
        CountingToolHost::new(Arc::new(craft_domain::clock::SystemClock)).with_tool(
            "get_time",
            TIME_OUTPUT,
            SideEffectClass::PureReadOnly,
        ),
        &cassette.meta.model,
    )
    .await;
    let session = w.new_session("cassette").await;
    let prompt = "What time is it right now? Call the get_time tool to find out, then answer in one short sentence.";
    let turn = w.start_turn(session.id, prompt).await;
    let (end, exec) = w
        .drive(
            &w.normal_runner(Arc::new(recorded)),
            session.id,
            turn,
            CancellationToken::new(),
        )
        .await;
    assert_eq!(end, TurnEnd::Completed);
    assert_eq!(w.tools.runs("get_time"), 1);

    let m = create(
        &w,
        session.id,
        exec,
        ReplayMode::DeterministicSimulation,
        ReplayConfiguration::default(),
    )
    .await;
    let m = w
        .services
        .replay
        .start(w.owner(), &m.id, false)
        .await
        .unwrap();
    let (rs, rt) = replay_turn(&w, &m).await;
    let offline = Arc::new(NoNetworkProvider::new());
    let (end, rexec) = w
        .drive(
            &w.replay_runner(offline.clone()),
            rs,
            rt,
            CancellationToken::new(),
        )
        .await;
    assert_eq!(end, TurnEnd::Completed);
    assert_eq!(offline.calls.load(Ordering::Acquire), 0);
    assert_eq!(
        w.tools.runs("get_time"),
        1,
        "the tool is not executed again"
    );
    let done = w.services.replay.get(w.owner(), &m.id).await.unwrap();
    assert_eq!(done.status, ReplayStatus::Completed);
    assert_eq!(done.divergence_count, 0);
    let a = w
        .services
        .replay
        .execution_record(w.owner(), &exec)
        .await
        .unwrap();
    let b = w
        .services
        .replay
        .execution_record(w.owner(), &rexec)
        .await
        .unwrap();
    assert_eq!(a.final_text(), b.final_text());
    assert!(a.final_text().is_some());
    // The replay reports the original provider and model.
    let inv = ProviderInvocationRepo::list_by_turn(&w.h.store, &rt)
        .await
        .unwrap();
    assert!(!inv.is_empty());
    assert_eq!(inv[0].provider_id.as_str(), cassette.meta.provider);
}

#[tokio::test]
async fn provider_reexecution_with_another_model_diverges_at_the_right_invocation() {
    let w = world().await;
    let (session, exec) = source_run(&w).await;
    let before = w.fingerprint(session).await;
    let cfg = ReplayConfiguration {
        model_override: Some(craft_domain::names::ModelId::new("other-model").unwrap()),
        ..ReplayConfiguration::default()
    };
    let m = create(&w, session, exec, ReplayMode::ProviderReexecution, cfg).await;
    assert!(ReplayService::requires_confirmation(&m));
    // Starting without the explicit confirmation is refused.
    assert!(
        w.services
            .replay
            .start(w.owner(), &m.id, false)
            .await
            .is_err()
    );
    let m = w
        .services
        .replay
        .start(w.owner(), &m.id, true)
        .await
        .unwrap();

    // The other model calls get_time, then answers without writing.
    let other = MockedProvider::builder()
        .id("scripted")
        .model("other-model")
        .scenario()
        .respond_with_tool_calls([MockToolCall::new("x1", "get_time")])
        .done()
        .scenario()
        .respond_with_text("It is noon.")
        .done()
        .build()
        .unwrap();
    let (rs, rt) = replay_turn(&w, &m).await;
    let (end, _) = w
        .drive(
            &w.replay_runner(Arc::new(other.clone())),
            rs,
            rt,
            CancellationToken::new(),
        )
        .await;
    assert_eq!(end, TurnEnd::Completed);
    assert_eq!(other.invocation_count(), 2);
    // Tools answered from the recording: nothing ran again.
    assert_eq!(w.tools.total_runs(), 2);

    let done = w.services.replay.get(w.owner(), &m.id).await.unwrap();
    assert_eq!(
        done.status,
        ReplayStatus::Completed,
        "a diverged replay still completes"
    );
    assert!(done.divergence_count >= 1);
    let c = w
        .services
        .replay
        .compare(w.owner(), &m.id, None, None)
        .await
        .unwrap()
        .comparison
        .unwrap();
    assert_eq!(c.verdict, ComparisonVerdict::Diverged);
    let first = &c.divergences[0];
    // Response 1 matched (get_time); the first divergence is at response 2.
    let src_completed: Vec<_> = ProviderInvocationRepo::list_by_execution(
        &w.h.store,
        &exec,
        &craft_application::ports::PageRequest::first(50),
    )
    .await
    .unwrap()
    .items;
    assert_eq!(
        first.original.as_ref().unwrap().provider_invocation_id,
        Some(src_completed[1].id),
        "{first:?}"
    );
    assert!(matches!(
        first.kind,
        DivergenceKind::FinishReason | DivergenceKind::ToolCallSequence
    ));
    assert!(
        first
            .replayed
            .as_ref()
            .unwrap()
            .provider_invocation_id
            .is_some()
    );
    assert!(
        c.divergences
            .iter()
            .any(|d| d.kind == DivergenceKind::ToolCallSequence)
    );
    let events = replay_event_types(&w, &m).await;
    assert!(events.iter().any(|t| t == "replay.diverged"), "{events:?}");
    assert_eq!(events.last().map(String::as_str), Some("replay.completed"));
    assert_eq!(w.fingerprint(session).await, before);

    // The replay timeline aligns rows and puts the divergence on a row.
    let tl = w
        .services
        .replay
        .timeline(
            w.owner(),
            &m.id,
            craft_application::services::debug::TimelineSide::Both,
            &Default::default(),
            true,
            0,
            100,
        )
        .await
        .unwrap();
    assert_eq!(tl.total_divergences as usize, c.divergences.len());
    assert!(!tl.rows.is_empty());
    assert!(tl.rows.iter().all(|r| r.divergence.is_some()));
}

#[tokio::test]
async fn side_effecting_tools_are_never_reexecuted_and_approval_gated_ones_wait() {
    let w = world().await;
    let (session, exec) = source_run(&w).await;

    // Tool re-execution with default policies: the read-only tool runs again,
    // the side-effecting one is answered from the recording.
    let m = create(
        &w,
        session,
        exec,
        ReplayMode::ToolReexecution,
        ReplayConfiguration::default(),
    )
    .await;
    let m = w
        .services
        .replay
        .start(w.owner(), &m.id, true)
        .await
        .unwrap();
    let (rs, rt) = replay_turn(&w, &m).await;
    let offline = Arc::new(NoNetworkProvider::new());
    let (end, _) = w
        .drive(
            &w.replay_runner(offline.clone()),
            rs,
            rt,
            CancellationToken::new(),
        )
        .await;
    assert_eq!(end, TurnEnd::Completed);
    assert_eq!(offline.calls.load(Ordering::Acquire), 0);
    assert_eq!(w.tools.runs("get_time"), 2, "read-only tool re-executed");
    assert_eq!(
        w.tools.runs("write_file"),
        1,
        "side-effecting tool executed 0 times by the replay"
    );
    let done = w.services.replay.get(w.owner(), &m.id).await.unwrap();
    assert_eq!(done.status, ReplayStatus::Completed);

    // Explicitly allowed with approval: the turn parks on a durable approval
    // and nothing runs until a human decides.
    let mut cfg = ReplayConfiguration {
        allow_side_effects: true,
        ..ReplayConfiguration::default()
    };
    cfg.tool_policies.insert(
        ToolId::new("write_file").unwrap(),
        ReplayPolicy::ReexecuteWithApproval,
    );
    cfg.tool_policies.insert(
        ToolId::new("get_time").unwrap(),
        ReplayPolicy::ReplayRecordedResult,
    );
    let m2 = create(&w, session, exec, ReplayMode::ToolReexecution, cfg).await;
    let m2 = w
        .services
        .replay
        .start(w.owner(), &m2.id, true)
        .await
        .unwrap();
    let (rs2, rt2) = replay_turn(&w, &m2).await;
    let (end, _) = w
        .drive(
            &w.replay_runner(offline.clone()),
            rs2,
            rt2,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(end, TurnEnd::AwaitingApproval { .. }), "{end:?}");
    assert_eq!(w.tools.runs("write_file"), 1, "still not executed");
    assert_eq!(w.tools.runs("get_time"), 2);
    let pending = ApprovalRepo::list_pending(&w.h.store, &rs2).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert!(pending[0].action_description.contains("write_file"));
    // The replay keeps running while it waits.
    let still = w.services.replay.get(w.owner(), &m2.id).await.unwrap();
    assert_eq!(still.status, ReplayStatus::Running);
}

#[tokio::test]
async fn branch_from_a_checkpoint_leaves_the_original_untouched() {
    let w = world().await;
    let (session, exec) = source_run(&w).await;
    let cp = w
        .services
        .debug
        .create_checkpoint(w.owner(), &session, Some(exec))
        .await
        .unwrap();
    assert!(cp.payload().unwrap().verify_integrity().is_ok());
    let before = w.fingerprint(session).await;

    let m = w
        .services
        .replay
        .create(
            w.owner(),
            CreateReplay {
                session_id: session,
                mode: ReplayMode::Branch,
                source_execution_id: None,
                source_checkpoint_id: Some(cp.id),
                source_event_sequence: None,
                configuration: ReplayConfiguration::default(),
                label: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(m.source_execution_id, exec);
    let m = w
        .services
        .replay
        .start(w.owner(), &m.id, true)
        .await
        .unwrap();
    let (rs, rt) = replay_turn(&w, &m).await;
    let live = MockedProvider::builder()
        .id("scripted")
        .model(MODEL)
        .scenario()
        .respond_with_text("A different line of work.")
        .done()
        .build()
        .unwrap();
    let (end, bexec) = w
        .drive(
            &w.replay_runner(Arc::new(live)),
            rs,
            rt,
            CancellationToken::new(),
        )
        .await;
    assert_eq!(end, TurnEnd::Completed);
    let b = ExecutionRepo::get(&w.h.store, &bexec).await.unwrap().value;
    assert_eq!(b.kind, ExecutionKind::Branch);
    assert_eq!(b.source_checkpoint_id, Some(cp.id));
    assert_eq!(
        w.fingerprint(session).await,
        before,
        "event count and revision unchanged"
    );
    let done = w.services.replay.get(w.owner(), &m.id).await.unwrap();
    assert_eq!(done.status, ReplayStatus::Completed);
}

#[tokio::test]
async fn replay_cancellation_cancels_the_replay_turn() {
    let w = world().await;
    let (session, exec) = source_run(&w).await;
    let m = create(
        &w,
        session,
        exec,
        ReplayMode::DeterministicSimulation,
        ReplayConfiguration::default(),
    )
    .await;
    let m = w
        .services
        .replay
        .start(w.owner(), &m.id, false)
        .await
        .unwrap();
    let (_, rt) = replay_turn(&w, &m).await;
    let cancelled = w
        .services
        .replay
        .cancel(w.owner(), &m.id, Some("not needed"))
        .await
        .unwrap();
    assert_eq!(cancelled.status, ReplayStatus::Failed);
    assert_eq!(cancelled.error.as_ref().unwrap().code, "replay.cancelled");
    let turn = TurnRepo::get(&w.h.store, &rt).await.unwrap().value;
    assert_eq!(turn.status, TurnStatus::Cancelled);
    // Idempotent reads; a second cancel is a conflict.
    let again = w.services.replay.get(w.owner(), &m.id).await.unwrap();
    assert_eq!(again.status, ReplayStatus::Failed);
    assert!(
        w.services
            .replay
            .cancel(w.owner(), &m.id, None)
            .await
            .is_err()
    );
    let events = replay_event_types(&w, &m).await;
    assert_eq!(events.last().map(String::as_str), Some("replay.failed"));
}

#[tokio::test]
async fn inspection_and_comparative_execute_nothing() {
    let w = world().await;
    let (session, exec) = source_run(&w).await;
    let m = create(
        &w,
        session,
        exec,
        ReplayMode::Inspection,
        ReplayConfiguration::default(),
    )
    .await;
    let m = w
        .services
        .replay
        .start(w.owner(), &m.id, false)
        .await
        .unwrap();
    assert_eq!(m.status, ReplayStatus::Completed);
    assert!(m.target_execution_id.is_none());

    // A simulation, then a comparative replay of source vs simulation.
    let sim = create(
        &w,
        session,
        exec,
        ReplayMode::DeterministicSimulation,
        ReplayConfiguration::default(),
    )
    .await;
    let sim = w
        .services
        .replay
        .start(w.owner(), &sim.id, false)
        .await
        .unwrap();
    let (rs, rt) = replay_turn(&w, &sim).await;
    let (_, rexec) = w
        .drive(
            &w.replay_runner(Arc::new(NoNetworkProvider::new())),
            rs,
            rt,
            CancellationToken::new(),
        )
        .await;
    let cfg = ReplayConfiguration {
        compare_with_execution_id: Some(rexec),
        ..ReplayConfiguration::default()
    };
    let cmp = create(&w, session, exec, ReplayMode::Comparative, cfg).await;
    let cmp = w
        .services
        .replay
        .start(w.owner(), &cmp.id, false)
        .await
        .unwrap();
    assert_eq!(cmp.status, ReplayStatus::Completed);
    assert_eq!(cmp.divergence_count, 0);
    let runs = w.tools.total_runs();
    assert_eq!(runs, 2);
    // Strangers see nothing.
    assert!(
        w.services
            .replay
            .get(&w.h.stranger(), &cmp.id)
            .await
            .is_err()
    );
    let _ = (
        EventKind::Known(EventType::ReplayCreated),
        Provider::id(&NoNetworkProvider::new()),
    );
}
