//! End to end through the SDK: two sessions message each other (WP11).
//!
//! * discovery (`session.peers`) lists the other session by name;
//! * alpha sends to beta **by name**; beta is idle, so the message starts a
//!   turn there; beta's model reads it in the `session-message` envelope
//!   (attributed to alpha, "not from the user") and replies with the
//!   `send_message` tool, which wakes alpha;
//! * alpha answers beta with `reply_to` through the SDK, which wakes beta
//!   again;
//! * both transcripts hold the attributed `message` items, delivered, and
//!   never as user messages.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use craft_config::PermissionPolicy;
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::{Value, json};
use support::{
    chat_requests, connect, git_repo, mock, params, rule, scenario, start, stop, wait_for_status,
    within,
};

/// Message items of `session` (via `item.list`), oldest first.
async fn message_items(client: &craft_client::Client, session: &str) -> Vec<Value> {
    let list = client
        .items()
        .list(params(
            json!({ "session_id": session, "kinds": ["message"] }),
        ))
        .await
        .expect("item.list");
    list.items
        .iter()
        .map(|i| serde_json::to_value(i).unwrap())
        .collect()
}

fn request_text(body: &Value) -> String {
    body["messages"].to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_sessions_exchange_attributed_messages_by_name_and_reply() {
    let provider = mock()
        // beta, woken by alpha's message: reply with the tool, then finish.
        .stream_tool_calls([ToolCall::new("call_msg", "send_message")
            .arguments(json!({ "to": "alpha", "message": "pong from beta" }))])
        .stream_text("Replied to alpha.")
        // alpha, woken by beta's reply.
        .stream_text("Got the pong.")
        // beta, woken by alpha's SDK reply.
        .stream_text("Thanks noted.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let daemon = start(
        root.path(),
        support::config(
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

    // ---- discovery --------------------------------------------------------
    let peers = client
        .sessions()
        .peers(params(json!({ "session_id": alpha_id })))
        .await
        .expect("session.peers");
    assert_eq!(peers.own.name, "alpha");
    let beta_entry = peers
        .peers
        .iter()
        .find(|p| p.name == "beta")
        .expect("beta is listed");
    assert!(beta_entry.address.starts_with("beta ["));
    assert!(!peers.peers.iter().any(|p| p.name == "alpha"));

    // ---- alpha -> beta, by name -------------------------------------------
    let sent = client
        .sessions()
        .send_message(params(json!({
            "session_id": alpha_id,
            "to": "beta",
            "body": "ping from alpha",
        })))
        .await
        .expect("session.message.send");
    assert_eq!(support::wire_name(&sent.outcome), "resumed");
    assert_eq!(sent.recipient.session_id.to_string(), beta_id);

    // beta answers with the tool, which wakes alpha.
    within("both turns", async {
        loop {
            let reqs = chat_requests(&provider);
            if reqs.len() >= 3 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await;
    wait_for_status(&client, &alpha.session_id, "completed").await;
    wait_for_status(&client, &beta, "completed").await;

    let reqs = chat_requests(&provider);
    let to_beta = request_text(&reqs[0]);
    assert!(
        to_beta.contains("<session-message from=\\\"alpha ["),
        "{to_beta}"
    );
    assert!(to_beta.contains("ping from alpha"));
    assert!(to_beta.contains("not from the user"));
    // beta's second model call and alpha's first run concurrently: find
    // alpha's by content.
    let to_alpha = reqs
        .iter()
        .map(request_text)
        .find(|t| t.contains("<session-message from=\\\"beta ["))
        .expect("alpha's model saw beta's reply");
    assert!(to_alpha.contains("kind=\\\"agent\\\""));
    assert!(to_alpha.contains("pong from beta"));

    // ---- alpha replies to beta's message through the SDK ------------------
    let at_alpha = message_items(&client, &alpha_id).await;
    assert_eq!(at_alpha.len(), 1);
    let pong_id = at_alpha[0]["id"].as_str().unwrap().to_owned();
    let reply = client
        .sessions()
        .send_message(params(json!({
            "session_id": alpha_id,
            "reply_to": pong_id,
            "body": "thanks, beta",
        })))
        .await
        .expect("reply");
    assert_eq!(reply.recipient.session_id.to_string(), beta_id);
    within("the reply turn", async {
        while chat_requests(&provider).len() < 4 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await;
    wait_for_status(&client, &beta, "completed").await;

    // ---- both transcripts hold the attributed messages --------------------
    let at_beta = message_items(&client, &beta_id).await;
    assert_eq!(at_beta.len(), 2, "{at_beta:?}");
    let first = &at_beta[0]["payload"];
    assert_eq!(first["from"]["name"], "alpha");
    assert_eq!(first["from"]["kind"], "session");
    assert_eq!(first["body"], "ping from alpha");
    assert!(first["delivered_at"].is_string(), "delivered: {first}");
    let second = &at_beta[1]["payload"];
    assert_eq!(second["reply_to"], pong_id);
    assert_eq!(second["body"], "thanks, beta");
    let at_alpha = message_items(&client, &alpha_id).await;
    let pong = &at_alpha[0]["payload"];
    assert_eq!(pong["from"]["name"], "beta");
    assert_eq!(pong["from"]["kind"], "agent");
    assert_eq!(pong["body"], "pong from beta");
    // Never recorded as user input of the recipient.
    for session in [&alpha_id, &beta_id] {
        let users = client
            .items()
            .list(params(
                json!({ "session_id": session, "kinds": ["user_message"] }),
            ))
            .await
            .unwrap();
        assert!(
            users.items.is_empty(),
            "{session} has user messages: {:?}",
            users.items
        );
    }
    let text = serde_json::to_string(&support::transcript(&client, &beta).await).unwrap();
    assert!(text.contains("session_message"), "{text}");

    // ---- refusals ----------------------------------------------------------
    let unknown = client
        .sessions()
        .send_message(params(json!({
            "session_id": alpha_id,
            "to": "nobody",
            "body": "hello?",
        })))
        .await
        .expect_err("no such session");
    assert!(
        format!("{unknown:?}").contains("no_such_target"),
        "{unknown:?}"
    );

    stop(&daemon).await;
}
