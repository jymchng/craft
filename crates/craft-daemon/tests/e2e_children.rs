//! End to end: child sessions (AC-012).
//!
//! `agent.spawn` creates a durable child session with its delegation record
//! and queues the child's first turn (its input is the task description). The
//! child then runs like any other session; when its delegated turn ends, the
//! daemon's settlement reactor (fed by the outbox) records the result on the
//! delegation, emits `agent.completed` / `agent.failed` on the parent and,
//! for `resume_parent` / agent-initiated delegations, resumes the parent with
//! a new turn whose input is the result. The `delegate` tool is the agent's
//! way to do the same from inside a turn.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use craft_config::PermissionPolicy;
use craft_provider_testing::server::emulation::{ApiError, ToolCall};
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

/// The events of `sub` until `n` events of type `ty` arrived.
async fn until_n(
    sub: &mut craft_client::SessionSubscription,
    ty: &str,
    n: usize,
) -> Vec<craft_client::protocol::events::EventEnvelope> {
    let mut seen = 0;
    events_until_matching(sub, ty, |e| {
        if e.event_type == ty {
            seen += 1;
        }
        seen == n
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_finished_child_reports_its_result_to_the_parent() {
    let provider = mock()
        .stream_text("Parent answer.")
        .stream_text("Child report: all good.")
        .stream_text("Second report: tests pass.")
        .stream_text("Parent resumed with the result.")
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
    events_until(&mut parent_sub, "runtime.terminated").await;
    wait_for_status(&client, &s.session_id, "completed").await;

    // ---- a human-spawned child: the parent gets the result event only -------
    let spawned = client
        .agents()
        .spawn(params(json!({
            "parent_session_id": s.session_id,
            "task_description": "summarise the repository",
        })))
        .await
        .expect("agent.spawn")
        .agent;
    let child = spawned.session.expect("child").id;
    let delegation_id = spawned.delegation.id.clone();
    let completed = until_n(&mut parent_sub, "agent.completed", 1).await;
    let event = serde_json::to_string(completed.last().unwrap()).unwrap();
    assert!(event.contains(&delegation_id.to_string()), "{event}");
    assert!(event.contains("Child report: all good."), "{event}");
    let got = client
        .agents()
        .get(params(json!({ "delegation_id": delegation_id })))
        .await
        .expect("agent.get")
        .agent;
    assert_eq!(support::wire_name(&got.delegation.status), "completed");
    let result = got
        .delegation
        .result
        .expect("a completed delegation has a result");
    assert_eq!(result.summary, "Child report: all good.");
    // `notify` delivery: the parent did not run again.
    assert_eq!(
        support::session_status(&client, &s.session_id).await,
        "completed"
    );

    // agent.inspect shows the child's items.
    let inspected = client
        .agents()
        .inspect(params(json!({ "delegation_id": delegation_id })))
        .await
        .expect("agent.inspect");
    let items = serde_json::to_string(&inspected.recent_items).unwrap();
    assert!(items.contains("Child report"), "{items}");
    assert!(inspected.pending_approvals.is_empty());

    // ---- agent.delegate: a new task for the same child, resuming the parent --
    wait_for_status(&client, &child, "completed").await;
    let second = client
        .agents()
        .delegate(params(json!({
            "parent_session_id": s.session_id,
            "child_session_id": child,
            "task_description": "now run the tests",
            "resume_parent": true,
        })))
        .await
        .expect("agent.delegate")
        .agent;
    assert_ne!(second.delegation.id, delegation_id);
    assert_eq!(second.session.as_ref().unwrap().id, child);
    until_n(&mut parent_sub, "agent.completed", 1).await;
    // The parent is resumed with a new turn whose input is the result.
    let wake = events_until(&mut parent_sub, "turn.completed").await;
    assert!(
        wake.iter().any(|e| e.event_type == "turn.created"),
        "a wake turn was created: {:?}",
        support::types(&wake)
    );
    let parent_text = serde_json::to_string(&transcript(&client, &s.session_id).await).unwrap();
    assert!(
        parent_text.contains("Second report: tests pass."),
        "{parent_text}"
    );
    assert!(
        parent_text.contains("Parent resumed with the result."),
        "{parent_text}"
    );
    // The resumed parent's model saw the child's report (framed as data).
    let requests = support::chat_requests(&provider);
    let last = requests.last().unwrap().to_string();
    assert!(last.contains("Second report: tests pass."), "{last}");
    events_until(&mut parent_sub, "runtime.terminated").await;

    // ---- a failing child: agent.failed with the child's error ---------------
    let failing = client
        .agents()
        .spawn(params(json!({
            "parent_session_id": s.session_id,
            "task_description": "this one fails",
        })))
        .await
        .expect("agent.spawn")
        .agent
        .delegation
        .id;
    let failed = until_n(&mut parent_sub, "agent.failed", 1).await;
    let event = serde_json::to_string(failed.last().unwrap()).unwrap();
    assert!(event.contains(&failing.to_string()), "{event}");
    let got = client
        .agents()
        .get(params(json!({ "delegation_id": failing })))
        .await
        .expect("agent.get")
        .agent;
    assert_eq!(support::wire_name(&got.delegation.status), "failed");
    assert!(got.delegation.result.unwrap().error.is_some());
    // Exactly one result event per delegation in the durable history.
    let mut all = subscribe(&client, &s.session_id, 0).await;
    let history = until_n(&mut all, "agent.failed", 1).await;
    let results = history
        .iter()
        .filter(|e| e.event_type == "agent.completed" || e.event_type == "agent.failed")
        .count();
    assert_eq!(results, 3, "{:?}", support::types(&history));

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_agent_delegates_with_the_delegate_tool_and_waits_for_the_report() {
    let provider = mock()
        .stream_tool_calls(
            [ToolCall::new("call_delegate", "delegate").arguments(json!({
                "prompt": "count the files in the repository",
                "description": "Count files",
                "subagent_type": "explore",
                "run_in_background": false,
            }))],
        )
        .stream_text("Child report: 2 files.")
        .stream_text("The child found 2 files.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("a.txt", "a"), ("b.txt", "b")]);
    let daemon = start(
        root.path(),
        support::config(
            root.path(),
            &provider.openai_base_url(),
            vec![support::rule("delegate", PermissionPolicy::Allow)],
        ),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "parent").await;
    let mut parent_sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "how many files?").await;
    let events = events_until(&mut parent_sub, "turn.completed").await;
    let seen = support::types(&events);
    assert!(seen.contains(&"agent.delegated"), "{seen:?}");
    assert!(seen.contains(&"agent.completed"), "{seen:?}");

    // Foreground: the report came back as the tool result, in the same turn.
    let parent_text = serde_json::to_string(&transcript(&client, &s.session_id).await).unwrap();
    assert!(
        parent_text.contains("Child report: 2 files."),
        "{parent_text}"
    );
    assert!(
        parent_text.contains("The child found 2 files."),
        "{parent_text}"
    );
    let listed = client
        .agents()
        .list(params(json!({ "session_id": s.session_id })))
        .await
        .expect("agent.list");
    assert_eq!(listed.items.len(), 1);
    let node = &listed.items[0];
    assert_eq!(support::wire_name(&node.delegation.status), "completed");
    assert_eq!(node.session.as_ref().unwrap().title.as_str(), "Count files");
    let activity = node.activity.as_ref().expect("activity for a TUI row");
    assert_eq!(activity.description.as_deref(), Some("Count files"));
    assert_eq!(activity.agent_type.as_deref(), Some("explore"));
    assert_eq!(activity.depth, Some(1));
    assert_eq!(activity.run, Some(1));
    assert!(activity.started_at.is_some());
    // The child ran the read-only `explore` type and saw only its prompt.
    let requests = support::chat_requests(&provider);
    let child_request = requests[1].to_string();
    assert!(child_request.contains("count the files"), "{child_request}");
    assert!(
        !child_request.contains("how many files?"),
        "{child_request}"
    );
    let child_tools = support::offered_tools(&requests[1]);
    assert!(
        child_tools.contains(&"fs_list".to_owned()),
        "{child_tools:?}"
    );
    assert!(
        !child_tools.contains(&"fs_write".to_owned()),
        "{child_tools:?}"
    );
    // No wake turn: the result was consumed in the turn.
    wait_for_status(&client, &s.session_id, "completed").await;
    let turns = client
        .turns()
        .list(params(json!({ "session_id": s.session_id })))
        .await
        .expect("turn.list");
    assert_eq!(turns.items.len(), 1);

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}
