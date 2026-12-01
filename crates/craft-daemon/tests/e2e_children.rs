//! End to end: child sessions (AC-012), as far as the protocol reaches today.
//!
//! `agent.spawn` creates a durable child session and its delegation record.
//! The server does not start the child's first turn by itself yet
//! (`OrchestrationService::start_delegation` is not exposed and
//! `agent.delegate` answers not-implemented), so the test starts the child's
//! turn with `turn.start` on the child session, which is a genuine session.
//! Result collection (`agent.completed` on the parent) has no protocol method
//! either; see the ignored test at the end.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use craft_provider_testing::server::emulation::ApiError;
use serde_json::json;
use support::{
    connect, events_until, git_repo, mock, params, scenario, start, start_turn, stop, subscribe,
    transcript, wait_for_status, within,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_child_session_has_its_own_identity_and_lifecycle() {
    let provider = mock()
        .stream_text("Parent answer.")
        .stream_text("Child answer.")
        // The second child's only model call fails for good.
        .respond_with_error(ApiError::invalid_request("the scripted model refuses"))
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), vec![]),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "parent").await;
    let mut parent_sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "parent question").await;
    events_until(&mut parent_sub, "turn.completed").await;
    wait_for_status(&client, &s.session_id, "completed").await;

    // ---- spawn: a durable child with its own identity ----------------------
    let spawned = client
        .agents()
        .spawn(params(json!({
            "parent_session_id": s.session_id,
            "task_description": "summarise the repository",
        })))
        .await
        .expect("agent.spawn")
        .agent;
    let child = spawned.session.expect("the child session is returned");
    assert_ne!(child.id, s.session_id);
    let delegation_id = spawned.delegation.id.clone();
    // The parent learns about the delegation through its own event log.
    let delegated = events_until(&mut parent_sub, "agent.delegated").await;
    assert_eq!(delegated.last().unwrap().session_id, s.session_id);

    let child_session = client
        .sessions()
        .get(params(json!({ "session_id": child.id })))
        .await
        .expect("the child is a real session")
        .session;
    assert_eq!(
        child_session.parent_session_id.as_ref(),
        Some(&s.session_id)
    );

    // The tree shows the child under the parent.
    let tree = client
        .sessions()
        .tree(params(json!({ "session_id": s.session_id })))
        .await
        .expect("session.tree");
    let tree = serde_json::to_string(&tree).unwrap();
    assert!(tree.contains(&child.id.to_string()), "{tree}");

    // ---- the child runs its own turn, independently ------------------------
    let parent_before = client
        .sessions()
        .get(params(json!({ "session_id": s.session_id })))
        .await
        .unwrap()
        .session;
    let parent_transcript = transcript(&client, &s.session_id).await;

    let mut child_sub = subscribe(&client, &child.id, 0).await;
    start_turn(&client, &child.id, "child question").await;
    let child_events = events_until(&mut child_sub, "turn.completed").await;
    support::assert_contiguous(&child_events);
    assert!(child_events.iter().all(|e| e.session_id == child.id));
    let child_text = serde_json::to_string(&transcript(&client, &child.id).await).unwrap();
    assert!(child_text.contains("Child answer."), "{child_text}");

    // The parent can inspect the child without attaching to it.
    let inspected = client
        .agents()
        .inspect(params(json!({ "delegation_id": delegation_id })))
        .await
        .expect("agent.inspect");
    assert!(!inspected.recent_events.is_empty());
    let got = client
        .agents()
        .get(params(json!({ "delegation_id": delegation_id })))
        .await
        .expect("agent.get");
    assert_eq!(got.agent.delegation.id, delegation_id);

    // ---- a failing child does not change the parent ------------------------
    let failing = client
        .agents()
        .spawn(params(json!({
            "parent_session_id": s.session_id,
            "task_description": "this one fails",
        })))
        .await
        .expect("agent.spawn")
        .agent
        .session
        .unwrap();
    events_until(&mut parent_sub, "agent.delegated").await;
    let mut failing_sub = subscribe(&client, &failing.id, 0).await;
    start_turn(&client, &failing.id, "doomed").await;
    events_until(&mut failing_sub, "turn.failed").await;

    let parent_after = client
        .sessions()
        .get(params(json!({ "session_id": s.session_id })))
        .await
        .unwrap()
        .session;
    assert_eq!(parent_after.status, parent_before.status);
    assert_eq!(parent_after.current_turn_id, parent_before.current_turn_id);
    assert_eq!(transcript(&client, &s.session_id).await, parent_transcript);
    // The parent's log gained exactly the second `agent.delegated`, nothing
    // about the child's turn or its failure.
    assert_eq!(
        parent_after.last_event_sequence,
        parent_before.last_event_sequence + 1
    );
    // The first child is untouched by its sibling's failure.
    let first_child = client
        .sessions()
        .get(params(json!({ "session_id": child.id })))
        .await
        .unwrap()
        .session;
    assert_ne!(support::wire_name(&first_child.status), "failed");

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test]
#[ignore = "missing capability: the server does not start a spawned child's first turn nor report its result to the parent (`agent.delegate` is not implemented and `OrchestrationService::start_delegation` / `collect_result` have no protocol method), so `agent.completed` / `agent.failed` on the parent cannot be driven through the public protocol"]
async fn a_spawned_child_runs_and_reports_back_to_its_parent_without_client_help() {}
