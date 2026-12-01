//! End to end: tools and approvals (AC-010, AC-018; PRD Phase 5 exit
//! criterion).
//!
//! * a tool the policy allows runs and its result goes back to the model;
//! * a tool the policy asks about parks the session until a client decides;
//! * the decision may come from a client that never saw the request;
//! * an approved tool runs exactly once, a rejected tool never runs.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use craft_client::Client;
use craft_client::protocol::ids::SessionId;
use craft_config::PermissionPolicy;
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::{Value, json};
use support::{
    assert_ordered, connect, events_until, git_repo, mock, params, rule, scenario, start,
    start_turn, stop, subscribe, types, wait_for_status, within,
};

/// A script the "model" asks to run: appends one line to `marker.txt`.
const MARK_SCRIPT: &str = "#!/bin/sh\necho ran >> marker.txt\n";

fn rules() -> Vec<craft_config::PermissionRuleConfig> {
    vec![
        rule("fs_read", PermissionPolicy::Allow),
        rule("shell_run", PermissionPolicy::Ask),
    ]
}

fn run_marker() -> ToolCall {
    ToolCall::new("call_shell", "shell_run").arguments(json!({ "argv": ["sh", "mark.sh"] }))
}

async fn pending_approvals(client: &Client, session: &SessionId) -> Vec<Value> {
    let listed = client
        .permissions()
        .list(params(
            json!({ "session_id": session, "status": ["pending"] }),
        ))
        .await
        .expect("permission.list");
    listed
        .items
        .iter()
        .map(|a| serde_json::to_value(a).unwrap())
        .collect()
}

fn marker_lines(repo: &std::path::Path) -> usize {
    std::fs::read_to_string(repo.join("marker.txt"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_allowed_tool_runs_and_an_asked_tool_waits_for_a_second_client() {
    let provider = mock()
        // turn 1: read a file (allowed by policy), then answer.
        .stream_tool_calls([
            ToolCall::new("call_read", "fs_read").arguments(json!({ "path": "notes.txt" }))
        ])
        .stream_text("The note says: buy milk.")
        // turn 2: run a command (policy: ask), then answer.
        .stream_tool_calls([run_marker()])
        .stream_text("The script ran.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("notes.txt", "buy milk\n"), ("mark.sh", MARK_SCRIPT)]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), rules()),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "tools").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;

    // ---- an allowed tool --------------------------------------------------
    start_turn(&client, &s.session_id, "What does notes.txt say?").await;
    let events = events_until(&mut sub, "turn.completed").await;
    assert_ordered(&events);
    let seen = types(&events);
    for expected in [
        "tool.execution.started",
        "permission.evaluated",
        "tool.execution.completed",
    ] {
        assert!(seen.contains(&expected), "missing `{expected}` in {seen:?}");
    }
    assert!(
        !seen.contains(&"permission.requested"),
        "an allowed tool must not ask: {seen:?}"
    );
    // The second provider request carries the tool result (the file content).
    let chats = support::chat_requests(&provider);
    assert_eq!(chats.len(), 2, "one request per model step");
    support::assert_message(&chats[1], "tool", "buy milk");
    // The tools are offered to the model by their registered names.
    let offered = support::offered_tools(&chats[0]);
    for tool in ["fs_read", "shell_run"] {
        assert!(
            offered.iter().any(|t| t == tool),
            "{tool} not in {offered:?}"
        );
    }

    // The durable tool record is inspectable through the protocol.
    let tools = client
        .tool_invocations()
        .list(params(json!({ "session_id": s.session_id })))
        .await
        .expect("tool_invocation.list");
    let tools = serde_json::to_value(&tools).unwrap();
    let text = tools.to_string();
    assert!(text.contains("fs_read"), "{text}");
    assert!(text.contains("completed"), "{text}");

    // ---- a tool that needs approval ---------------------------------------
    wait_for_status(&client, &s.session_id, "completed").await;
    let turn = start_turn(&client, &s.session_id, "Run the marker script.").await;
    let events = events_until(&mut sub, "permission.requested").await;
    assert_ordered(&events);
    wait_for_status(&client, &s.session_id, "waiting_for_approval").await;
    assert_eq!(marker_lines(repo.path()), 0, "the tool ran before approval");

    let pending = pending_approvals(&client, &s.session_id).await;
    assert_eq!(pending.len(), 1, "{pending:?}");
    let approval_id = pending[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(pending[0]["status"], json!("pending"));
    assert_eq!(
        pending[0]["turn_id"].as_str(),
        Some(turn.turn.id.to_string().as_str())
    );

    // A second client, which never saw the request, approves (AC-010).
    let approver = connect(daemon.socket_path()).await;
    let seen_by_approver = pending_approvals(&approver, &s.session_id).await;
    assert_eq!(seen_by_approver.len(), 1);
    let decision = approver
        .permissions()
        .approve(params(json!({ "approval_id": approval_id })))
        .await
        .expect("permission.approve");
    assert!(decision.applied);
    assert_eq!(support::wire_name(&decision.approval.status), "approved");

    // The turn resumes without the requesting client doing anything.
    let events = events_until(&mut sub, "turn.completed").await;
    let seen = types(&events);
    assert!(seen.contains(&"permission.approved"), "{seen:?}");
    assert!(seen.contains(&"tool.execution.completed"), "{seen:?}");
    assert_eq!(
        marker_lines(repo.path()),
        1,
        "the tool must run exactly once"
    );
    assert!(pending_approvals(&client, &s.session_id).await.is_empty());

    // A repeated approval by the same user changes nothing (`applied: false`);
    // the opposite decision on a resolved approval is refused. Nothing runs twice.
    let again = approver
        .permissions()
        .approve(params(json!({ "approval_id": approval_id })))
        .await
        .expect("a repeated identical decision is idempotent");
    assert!(!again.applied, "a resolved approval must stay resolved");
    let opposite = approver
        .permissions()
        .reject(params(json!({ "approval_id": approval_id })))
        .await;
    assert!(
        opposite.is_err(),
        "an approved approval cannot be rejected afterwards"
    );
    wait_for_status(&client, &s.session_id, "completed").await;
    assert_eq!(marker_lines(repo.path()), 1);

    within("close", approver.close()).await;
    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rejected_tool_never_runs_and_the_model_is_told() {
    let provider = mock()
        .stream_tool_calls([run_marker()])
        .stream_text("Understood, I will not run it.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("mark.sh", MARK_SCRIPT)]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), rules()),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "reject").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;

    start_turn(&client, &s.session_id, "Run the marker script.").await;
    events_until(&mut sub, "permission.requested").await;
    wait_for_status(&client, &s.session_id, "waiting_for_approval").await;
    let pending = pending_approvals(&client, &s.session_id).await;
    let approval_id = pending[0]["id"].as_str().unwrap().to_owned();

    let decision = client
        .permissions()
        .reject(params(
            json!({ "approval_id": approval_id, "comment": "not on this machine" }),
        ))
        .await
        .expect("permission.reject");
    assert_eq!(support::wire_name(&decision.approval.status), "rejected");

    let events = events_until(&mut sub, "turn.completed").await;
    let seen = types(&events);
    assert!(seen.contains(&"permission.rejected"), "{seen:?}");
    assert!(
        !seen.contains(&"tool.execution.completed"),
        "a denied tool must not complete: {seen:?}"
    );
    // AC-018: the body never ran.
    assert_eq!(marker_lines(repo.path()), 0);
    // The model received the denial as the tool result and answered.
    let chats = support::chat_requests(&provider);
    assert_eq!(chats.len(), 2);
    let followup = chats[1]["messages"].to_string().to_lowercase();
    assert!(
        followup.contains("denied") || followup.contains("rejected"),
        "the model must be told about the denial: {followup}"
    );

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tool_the_policy_denies_never_asks_and_never_runs() {
    let provider = mock()
        .stream_tool_calls([run_marker()])
        .stream_text("I cannot run commands here.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("mark.sh", MARK_SCRIPT)]);
    let daemon = start(
        root.path(),
        support::config(
            root.path(),
            &provider.openai_base_url(),
            vec![rule("shell_run", PermissionPolicy::Deny)],
        ),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "deny").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;

    start_turn(&client, &s.session_id, "Run the marker script.").await;
    let events = events_until(&mut sub, "turn.completed").await;
    let seen = types(&events);
    assert!(seen.contains(&"permission.evaluated"), "{seen:?}");
    assert!(!seen.contains(&"permission.requested"), "{seen:?}");
    assert!(seen.contains(&"tool.execution.failed"), "{seen:?}");
    assert_eq!(marker_lines(repo.path()), 0);

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}
