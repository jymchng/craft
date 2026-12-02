//! End to end: permission modes and "allow for this session" grants, driven
//! by a client with exactly the TUI's capability set (no
//! `interactive_approval`).
//!
//! * plan mode denies a write tool and the model is told "plan mode:
//!   read-only";
//! * accept-edits approves an in-workspace write without a prompt but still
//!   asks for shell;
//! * the mode survives a daemon restart;
//! * approving with `scope: "session"` creates a session grant and the next
//!   identical call runs without a prompt.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;
use std::time::Duration;

use craft_client::protocol::capabilities::{CapabilitySet, names};
use craft_client::protocol::ids::SessionId;
use craft_client::protocol::methods::{Request, Response};
use craft_client::{Auth, Client, ConnectOptions, Endpoint};
use craft_config::PermissionPolicy;
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::{Value, json};
use support::{
    events_until, git_repo, mock, params, rule, scenario, start, start_turn, stop, subscribe,
    types, wait_for_status, within,
};

/// `craft_tui::recommended_capabilities()`.
fn tui_capabilities() -> CapabilitySet {
    CapabilitySet::try_from_names([
        names::SESSION_SUBSCRIBE,
        names::SESSION_ATTACH,
        names::SESSION_CREATE,
        names::PERMISSION_APPROVE,
        names::STREAMING,
        names::RICH_DIFF,
        names::TERMINAL,
        names::NOTIFICATIONS,
        names::TRANSCRIPT_READ,
        names::DEBUG_INSPECT,
    ])
    .unwrap()
}

async fn connect_as_tui(socket: &Path) -> Client {
    within(
        "client connect",
        Client::connect(
            ConnectOptions::new(Endpoint::Unix(socket.to_path_buf()))
                .with_auth(Auth::LocalOwnerSocket)
                .with_capabilities(tui_capabilities())
                .with_request_timeout(Duration::from_secs(20)),
        ),
    )
    .await
    .expect("connect")
}

fn rules() -> Vec<craft_config::PermissionRuleConfig> {
    vec![rule("fs_read", PermissionPolicy::Allow)]
}

const MARK_SCRIPT: &str = "#!/bin/sh\necho ran >> marker.txt\n";

fn run_marker(id: &str) -> ToolCall {
    ToolCall::new(id, "shell_run").arguments(json!({ "argv": ["sh", "mark.sh"] }))
}

fn write_file(id: &str, path: &str) -> ToolCall {
    ToolCall::new(id, "fs_write").arguments(json!({ "path": path, "content": "hello\n" }))
}

fn marker_lines(repo: &Path) -> usize {
    std::fs::read_to_string(repo.join("marker.txt"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

async fn set_mode(client: &Client, session: &SessionId, mode: &str) -> Value {
    let Response::SessionSetPermissionMode(r) = client
        .call(Request::SessionSetPermissionMode(params(json!({
            "session_id": session,
            "permission_mode": mode,
        }))))
        .await
        .expect("session.set_permission_mode")
    else {
        unreachable!("typed dispatch")
    };
    serde_json::to_value(r.session).unwrap()
}

async fn session_mode(client: &Client, session: &SessionId) -> Value {
    let s = client
        .sessions()
        .get(params(json!({ "session_id": session })))
        .await
        .expect("session.get");
    serde_json::to_value(s.session).unwrap()["permission_mode"].clone()
}

async fn pending(client: &Client, session: &SessionId) -> Vec<Value> {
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plan_mode_denies_writes_with_a_model_visible_reason_and_survives_a_restart() {
    let provider = mock()
        .stream_tool_calls([write_file("call_write", "plan.txt")])
        .stream_text("I will only describe the change.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("notes.txt", "hi\n")]);
    let config = support::config(root.path(), &provider.openai_base_url(), rules());
    let daemon = start(root.path(), config.clone()).await;
    let client = connect_as_tui(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "plan").await;

    let session = set_mode(&client, &s.session_id, "plan").await;
    assert_eq!(session["permission_mode"], "plan");
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Create plan.txt").await;
    let events = events_until(&mut sub, "turn.completed").await;
    let seen = types(&events);
    assert!(
        seen.contains(&"session.permission_mode.changed"),
        "{seen:?}"
    );
    assert!(!seen.contains(&"permission.requested"), "{seen:?}");
    assert!(seen.contains(&"tool.execution.failed"), "{seen:?}");
    assert!(
        !repo.path().join("plan.txt").exists(),
        "plan mode wrote a file"
    );
    let chats = support::chat_requests(&provider);
    assert_eq!(chats.len(), 2);
    let followup = chats[1]["messages"].to_string();
    assert!(
        followup.contains("plan mode: read-only"),
        "the model must be told: {followup}"
    );

    // The mode is durable: it survives a daemon restart.
    wait_for_status(&client, &s.session_id, "completed").await;
    within("close", client.close()).await;
    stop(&daemon).await;
    let daemon = start(root.path(), config).await;
    let client = connect_as_tui(daemon.socket_path()).await;
    assert_eq!(session_mode(&client, &s.session_id).await, "plan");
    let Response::PermissionListPolicies(listing) = client
        .call(Request::PermissionListPolicies(params(
            json!({ "session_id": s.session_id }),
        )))
        .await
        .expect("permission.list_policies")
    else {
        unreachable!("typed dispatch")
    };
    let listing = serde_json::to_value(listing).unwrap();
    assert_eq!(listing["permission_mode"], "plan");
    assert_eq!(listing["bypass_mode_enabled"], false);
    let items = listing["items"].as_array().unwrap();
    assert!(
        items
            .iter()
            .any(|r| r["source"] == "config" && r["tool"] == "fs_read" && r["effect"] == "allow"),
        "{listing}"
    );

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn accept_edits_writes_without_asking_but_shell_still_asks() {
    let provider = mock()
        // turn 1: an in-workspace write, approved by the mode.
        .stream_tool_calls([write_file("call_write", "edited.txt")])
        .stream_text("Wrote the file.")
        // turn 2: a shell command, which still asks.
        .stream_tool_calls([run_marker("call_shell")])
        .stream_text("Not run.")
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
    let client = connect_as_tui(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "accept-edits").await;
    set_mode(&client, &s.session_id, "accept_edits").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;

    start_turn(&client, &s.session_id, "Write edited.txt").await;
    let events = events_until(&mut sub, "turn.completed").await;
    let seen = types(&events);
    assert!(!seen.contains(&"permission.requested"), "{seen:?}");
    assert!(seen.contains(&"tool.execution.completed"), "{seen:?}");
    assert_eq!(
        std::fs::read_to_string(repo.path().join("edited.txt")).unwrap(),
        "hello\n"
    );

    wait_for_status(&client, &s.session_id, "completed").await;
    start_turn(&client, &s.session_id, "Run the marker script").await;
    // The TUI capability set receives the prompt.
    let events = events_until(&mut sub, "permission.requested").await;
    let request = events.last().unwrap();
    assert_eq!(request.payload["approval"]["status"], "pending");
    wait_for_status(&client, &s.session_id, "waiting_for_approval").await;
    assert_eq!(marker_lines(repo.path()), 0);
    let approval = pending(&client, &s.session_id).await.remove(0);
    client
        .permissions()
        .reject(params(json!({ "approval_id": approval["id"] })))
        .await
        .expect("permission.reject");
    events_until(&mut sub, "turn.completed").await;
    assert_eq!(marker_lines(repo.path()), 0);

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approving_for_the_session_skips_the_next_identical_prompt() {
    let provider = mock()
        .stream_tool_calls([run_marker("call_1")])
        .stream_text("Ran once.")
        .stream_tool_calls([run_marker("call_2")])
        .stream_text("Ran twice.")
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
    let client = connect_as_tui(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "grant").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;

    start_turn(&client, &s.session_id, "Run the marker script").await;
    let events = events_until(&mut sub, "permission.requested").await;
    let offered = &events.last().unwrap().payload["approval"]["offered_scopes"];
    assert_eq!(offered, &json!(["once", "session", "workspace", "project"]));
    wait_for_status(&client, &s.session_id, "waiting_for_approval").await;
    let approval = pending(&client, &s.session_id).await.remove(0);
    assert_eq!(approval["offered_scopes"], *offered);
    let decision = client
        .permissions()
        .approve(params(
            json!({ "approval_id": approval["id"], "scope": "session" }),
        ))
        .await
        .expect("permission.approve");
    let decision = serde_json::to_value(decision).unwrap();
    assert_eq!(decision["applied"], true);
    assert_eq!(decision["grant"]["created"], true, "{decision}");
    assert_eq!(decision["grant"]["scope"], "session");
    events_until(&mut sub, "turn.completed").await;
    assert_eq!(marker_lines(repo.path()), 1);

    // The same command again: no prompt, it runs.
    wait_for_status(&client, &s.session_id, "completed").await;
    start_turn(&client, &s.session_id, "Run it again").await;
    let events = events_until(&mut sub, "turn.completed").await;
    let seen = types(&events);
    assert!(!seen.contains(&"permission.requested"), "{seen:?}");
    assert!(seen.contains(&"tool.execution.completed"), "{seen:?}");
    assert_eq!(marker_lines(repo.path()), 2);

    // The grant is listed as a session rule.
    let Response::PermissionListPolicies(listing) = client
        .call(Request::PermissionListPolicies(params(
            json!({ "session_id": s.session_id }),
        )))
        .await
        .expect("permission.list_policies")
    else {
        unreachable!("typed dispatch")
    };
    let listing = serde_json::to_value(listing).unwrap();
    assert!(
        listing["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["source"] == "session" && r["effect"] == "allow"),
        "{listing}"
    );

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}
