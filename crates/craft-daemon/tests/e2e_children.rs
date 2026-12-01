//! End to end: child sessions (AC-012), as far as the protocol reaches today.
//!
//! `agent.spawn` creates a durable child session with its delegation record
//! and queues the child's first turn (its input is the task description). The
//! child then runs like any other session. What is missing is the way back:
//! nothing reports the child's result to the parent delegation, so the parent
//! never receives `agent.completed` / `agent.failed` (see the ignored test).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use craft_provider_testing::server::emulation::ApiError;
use serde_json::json;
use support::{
    connect, events_until, events_until_matching, git_repo, mock, params, scenario, start,
    start_turn, stop, subscribe, transcript, wait_for_status, within,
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
    // The parent's own turn is fully settled once its runtime is released.
    let parent_turn = events_until(&mut parent_sub, "runtime.terminated").await;
    let parent_done_at = parent_turn.last().unwrap().sequence;
    wait_for_status(&client, &s.session_id, "completed").await;
    let parent_before = client
        .sessions()
        .get(params(json!({ "session_id": s.session_id })))
        .await
        .unwrap()
        .session;
    let parent_transcript = transcript(&client, &s.session_id).await;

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
    let mut child_sub = subscribe(&client, &child.id, 0).await;
    let child_events = events_until(&mut child_sub, "turn.completed").await;
    support::assert_ordered(&child_events);
    assert!(child_events.iter().all(|e| e.session_id == child.id));
    let child_text = serde_json::to_string(&transcript(&client, &child.id).await).unwrap();
    assert!(
        child_text.contains("summarise the repository"),
        "{child_text}"
    );
    assert!(child_text.contains("Child answer."), "{child_text}");
    wait_for_status(&client, &child.id, "completed").await;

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
    let mut failing_sub = subscribe(&client, &failing.id, 0).await;
    events_until(&mut failing_sub, "turn.failed").await;
    wait_for_status(&client, &failing.id, "failed").await;

    let parent_after = client
        .sessions()
        .get(params(json!({ "session_id": s.session_id })))
        .await
        .unwrap()
        .session;
    assert_eq!(parent_after.status, parent_before.status);
    assert_eq!(parent_after.current_turn_id, parent_before.current_turn_id);
    assert_eq!(transcript(&client, &s.session_id).await, parent_transcript);
    // Since its own turn ended, the parent's log gained delegation events
    // only: nothing about a child's turns, items or failure.
    let mut after = subscribe(&client, &s.session_id, parent_done_at).await;
    let mut delegations = 0;
    let parent_tail = events_until_matching(&mut after, "the second agent.delegated", |e| {
        if e.event_type == "agent.delegated" {
            delegations += 1;
        }
        delegations == 2
    })
    .await;
    for event in &parent_tail {
        assert!(
            event.event_type.starts_with("agent."),
            "unexpected event on the parent after its turn settled: {}",
            event.event_type
        );
    }
    // The first child is untouched by its sibling's failure.
    assert_eq!(
        support::session_status(&client, &child.id).await,
        "completed"
    );

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test]
#[ignore = "missing capability: nothing reports a child's result to its parent (`OrchestrationService::collect_result` / `fail_delegation` are not called by the runtime and have no protocol method; `agent.delegate` is not implemented), so the delegation never leaves `running` and the parent never receives `agent.completed` / `agent.failed`"]
async fn a_finished_child_reports_its_result_to_the_parent() {}
