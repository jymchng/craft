//! Messaging (WP11) with turns in real `craft-worker` processes
//! (`execution.workers.mode = "process"`, ADR 0018): the recipient's runtime
//! marks the message delivered through the worker channel, and its model
//! replies with the `send_message` tool, whose control-plane side runs in
//! the daemon (`WorkerRequest::MessageSend`).

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../../craft-daemon/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_config::{CraftConfig, PermissionPolicy, PermissionRuleConfig, WorkerMode};
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::{Value, json};
use support::{
    chat_requests, connect, git_repo, mock, params, rule, scenario, start, stop, wait_for_status,
    within,
};

fn process_config(root: &Path, base_url: &str, rules: Vec<PermissionRuleConfig>) -> CraftConfig {
    let mut config = support::config(root, base_url, rules);
    config.execution.workers.mode = WorkerMode::Process;
    config.execution.workers.count = 1;
    config.execution.workers.capacity = 2;
    config.execution.workers.restart_backoff_ms = 100;
    config.execution.workers.binary = Some(PathBuf::from(env!("CARGO_BIN_EXE_craft-worker")));
    config
}

async fn messages(client: &craft_client::Client, session: &str) -> Vec<Value> {
    client
        .items()
        .list(params(
            json!({ "session_id": session, "kinds": ["message"] }),
        ))
        .await
        .expect("item.list")
        .items
        .iter()
        .map(|i| serde_json::to_value(i).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_reaches_a_worker_process_and_its_model_replies_with_the_tool() {
    let provider = mock()
        .stream_tool_calls([ToolCall::new("call_msg", "send_message")
            .arguments(json!({ "to": "alpha", "message": "pong from the worker" }))])
        .stream_text("Replied.")
        .stream_text("Noted.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let daemon = start(
        root.path(),
        process_config(
            root.path(),
            &provider.openai_base_url(),
            vec![rule("send_message", PermissionPolicy::Allow)],
        ),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let alpha = scenario(&client, repo.path(), "alpha").await;
    let beta = client
        .sessions()
        .create(params(json!({
            "project_id": alpha.project_id,
            "workspace_id": alpha.workspace_id,
            "title": "beta",
        })))
        .await
        .expect("session.create")
        .session
        .id;
    let alpha_id = alpha.session_id.to_string();
    let beta_id = beta.to_string();

    client
        .sessions()
        .send_message(params(json!({
            "session_id": alpha_id,
            "to": "beta",
            "body": "ping across the worker channel",
        })))
        .await
        .expect("session.message.send");
    within("three model calls", async {
        while chat_requests(&provider).len() < 3 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    wait_for_status(&client, &beta, "completed").await;
    wait_for_status(&client, &alpha.session_id, "completed").await;

    // beta's runtime (in the worker) marked alpha's message delivered.
    let at_beta = messages(&client, &beta_id).await;
    assert_eq!(at_beta.len(), 1);
    assert!(
        at_beta[0]["payload"]["delivered_at"].is_string(),
        "{}",
        at_beta[0]
    );
    // beta's model replied through the tool: the message is in alpha's
    // transcript, from beta's agent.
    let at_alpha = messages(&client, &alpha_id).await;
    assert_eq!(at_alpha.len(), 1);
    assert_eq!(at_alpha[0]["payload"]["from"]["name"], "beta");
    assert_eq!(at_alpha[0]["payload"]["from"]["kind"], "agent");
    assert_eq!(at_alpha[0]["payload"]["body"], "pong from the worker");
    let first = chat_requests(&provider)[0]["messages"].to_string();
    assert!(
        first.contains("<session-message from=\\\"alpha ["),
        "{first}"
    );

    stop(&daemon).await;
}
