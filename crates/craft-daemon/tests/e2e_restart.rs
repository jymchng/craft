//! End to end: a graceful daemon restart with a pending approval (AC-008,
//! AC-009, AC-013; PRD Phase 4 exit criterion).
//!
//! The turn has already run one tool (`fs_read`) and is parked on an approval
//! for a second one (`shell_run`) when the daemon is shut down. A new daemon
//! on the same data directory must find the session, its whole history and the
//! approval as they were; approving then finishes the turn without running the
//! completed tool again and without asking the model again for work it
//! already did.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use craft_client::protocol::events::EventEnvelope;
use craft_config::PermissionPolicy;
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::{Value, json};
use support::{
    assert_contiguous, connect, events_until, git_repo, mock, params, rule, scenario, start,
    start_turn, stop, subscribe, transcript, wait_for_status, within,
};

const MARK_SCRIPT: &str = "#!/bin/sh\necho ran >> marker.txt\n";

fn marker_lines(repo: &std::path::Path) -> usize {
    std::fs::read_to_string(repo.join("marker.txt"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

fn identity(events: &[EventEnvelope]) -> Vec<(u64, String, String)> {
    events
        .iter()
        .map(|e| (e.sequence, e.event_id.to_string(), e.event_type.clone()))
        .collect()
}

async fn tools_of(client: &craft_client::Client, session: &Value) -> Vec<Value> {
    let listed = client
        .tool_invocations()
        .list(params(json!({ "session_id": session })))
        .await
        .expect("tool_invocation.list");
    serde_json::to_value(&listed).unwrap()["items"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pending_approval_survives_a_restart_and_the_turn_finishes_once() {
    let provider = mock()
        .stream_tool_calls([
            ToolCall::new("call_read", "fs_read").arguments(json!({ "path": "notes.txt" }))
        ])
        .stream_tool_calls([ToolCall::new("call_shell", "shell_run")
            .arguments(json!({ "argv": ["sh", "mark.sh"] }))])
        .stream_text("All done after the restart.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("notes.txt", "remember\n"), ("mark.sh", MARK_SCRIPT)]);
    let config = || {
        support::config(
            root.path(),
            &provider.openai_base_url(),
            vec![
                rule("fs_read", PermissionPolicy::Allow),
                rule("shell_run", PermissionPolicy::Ask),
            ],
        )
    };

    // ---- first incarnation ------------------------------------------------
    let daemon = start(root.path(), config()).await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "restart").await;
    let session_json = json!(s.session_id);
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    let turn = start_turn(
        &client,
        &s.session_id,
        "Read the notes, then run the script.",
    )
    .await;
    let before = events_until(&mut sub, "permission.requested").await;
    assert_contiguous(&before);
    wait_for_status(&client, &s.session_id, "waiting_for_approval").await;

    let pending = client
        .permissions()
        .list(params(
            json!({ "session_id": s.session_id, "status": ["pending"] }),
        ))
        .await
        .unwrap()
        .items;
    assert_eq!(pending.len(), 1);
    let approval_id = pending[0].id.clone();
    let transcript_before = transcript(&client, &s.session_id).await;
    let tools_before = tools_of(&client, &session_json).await;
    assert_eq!(
        tools_before
            .iter()
            .filter(|t| t.to_string().contains("fs_read"))
            .count(),
        1
    );
    assert_eq!(support::chat_requests(&provider).len(), 2);
    assert_eq!(marker_lines(repo.path()), 0);

    drop(sub);
    within("close", client.close()).await;
    stop(&daemon).await;
    drop(daemon);

    // ---- second incarnation, same data directory --------------------------
    let daemon = start(root.path(), config()).await;
    let recovery = daemon.startup_report();
    assert!(
        recovery.recovery.sessions_interrupted.is_empty(),
        "a session parked on an approval must not need intervention: {recovery:?}"
    );
    let client = connect(daemon.socket_path()).await;

    // AC-008 / AC-013: same session, same history.
    let session = client
        .sessions()
        .get(params(json!({ "session_id": s.session_id })))
        .await
        .expect("the session survives the restart")
        .session;
    assert_eq!(session.id, s.session_id);
    assert_eq!(support::wire_name(&session.status), "waiting_for_approval");
    assert_eq!(transcript(&client, &s.session_id).await, transcript_before);
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    let replayed = events_until(&mut sub, "permission.requested").await;
    assert_eq!(
        identity(&replayed),
        identity(&before),
        "history must be identical after the restart"
    );

    // AC-009: the approval is still pending, with the same identity.
    let pending = client
        .permissions()
        .list(params(
            json!({ "session_id": s.session_id, "status": ["pending"] }),
        ))
        .await
        .unwrap()
        .items;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, approval_id);
    assert_eq!(pending[0].turn_id.as_ref(), Some(&turn.turn.id));
    // Nothing ran and nothing was asked while the approval was pending.
    assert_eq!(marker_lines(repo.path()), 0);
    assert_eq!(support::chat_requests(&provider).len(), 2);

    // ---- approve after the restart ----------------------------------------
    client
        .permissions()
        .approve(params(json!({ "approval_id": approval_id })))
        .await
        .expect("permission.approve");
    let after = events_until(&mut sub, "turn.completed").await;
    assert_contiguous(&after);
    assert_eq!(
        after.first().unwrap().sequence,
        before.last().unwrap().sequence + 1,
        "new events continue the old sequence"
    );
    assert_eq!(
        after
            .last()
            .unwrap()
            .turn_id
            .as_ref()
            .map(ToString::to_string),
        Some(turn.turn.id.to_string()),
        "the SAME turn completes"
    );

    // The approved tool ran exactly once; the completed one was not repeated.
    assert_eq!(marker_lines(repo.path()), 1);
    let tools = tools_of(&client, &session_json).await;
    assert_eq!(
        tools
            .iter()
            .filter(|t| t.to_string().contains("fs_read"))
            .count(),
        1,
        "fs_read must not have been executed again: {tools:?}"
    );
    assert_eq!(
        tools
            .iter()
            .filter(|t| t.to_string().contains("shell_run"))
            .count(),
        1
    );
    // The model was asked exactly once more (for the final answer), and that
    // request carried both tool results.
    let chats = support::chat_requests(&provider);
    assert_eq!(chats.len(), 3, "no model step was repeated");
    support::assert_message(&chats[2], "tool", "remember");
    let text = serde_json::to_string(&transcript(&client, &s.session_id).await).unwrap();
    assert!(text.contains("All done after the restart."), "{text}");
    wait_for_status(&client, &s.session_id, "completed").await;

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_daemon_on_the_same_directories_is_refused() {
    let provider = mock().build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let config = || support::config(root.path(), &provider.openai_base_url(), vec![]);
    let first = start(root.path(), config()).await;

    let second =
        craft_daemon::Daemon::builder(config(), craft_config::CraftPaths::rooted(root.path()))
            .listen(craft_daemon::Listen::Disabled)
            .build()
            .await;
    let error = second.expect_err("the instance lock must be exclusive");
    assert_eq!(error.exit_code(), craft_daemon::ExitCode::AlreadyRunning);
    assert!(error.to_string().contains("already running"), "{error}");
    // The refused daemon did not disturb the running one.
    assert!(first.socket_path().exists());
    assert!(first.pid_file().exists());
    let client = connect(first.socket_path()).await;
    within("close", client.close()).await;

    stop(&first).await;
    // Once released, the directories can be used again.
    let third = start(root.path(), config()).await;
    stop(&third).await;
    provider.shutdown().await;
}
