//! End to end (WP12 T4), in-process worker: a scripted model saves a memory
//! with the `memory` tool in session A (no approval prompt: the built-in rule
//! allows the memory categories), a **fresh** session B of the same project
//! gets it in the memory index of its very first request, and the model views
//! its body (scenario in `support::memory`; the process-mode run is in
//! `craft-worker`'s `e2e_worker_memory.rs`). The store is the daemon's SQLite
//! database and the service is the daemon's `AgenticMemoryService` (WP12 T3).
//! Driven through the public protocol only.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use craft_config::{PermissionPolicy, PermissionRuleConfig};
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::json;
use support::memory::{rules, save_then_view_in_a_fresh_session, system_text};
use support::{connect, events_until, git_repo, mock, scenario, start_turn, subscribe};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_saved_memory_reaches_a_fresh_session_and_is_viewed() {
    let root = tempfile::tempdir().unwrap();
    save_then_view_in_a_fresh_session(root.path(), |root, url| support::config(root, url, rules()))
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deny_rule_refuses_memory_writes() {
    let provider = mock()
        .stream_tool_calls([ToolCall::new("call_save", "memory").arguments(json!({
            "command": "save",
            "name": "x-note",
            "type": "project",
            "description": "d",
            "body": "b",
        }))])
        .stream_text("Could not save.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("README.md", "# demo\n")]);
    let rules = vec![PermissionRuleConfig {
        category: Some("memory_write".to_owned()),
        effect: PermissionPolicy::Deny,
        ..PermissionRuleConfig::default()
    }];
    let daemon = support::start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), rules),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "memory-deny").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Remember x.").await;
    events_until(&mut sub, "turn.completed").await;
    let chats = support::chat_requests(&provider);
    assert_eq!(chats.len(), 2);
    assert!(system_text(&chats[1]).contains("No memories are saved for this project yet"));
    support::stop(&daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn memory_off_removes_the_tool_and_the_index() {
    let provider = mock().stream_text("Hi.").build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("README.md", "# demo\n")]);
    let mut config = support::config(root.path(), &provider.openai_base_url(), rules());
    config.memory.enabled = false;
    let daemon = support::start(root.path(), config).await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "memory-off").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Hello.").await;
    events_until(&mut sub, "turn.completed").await;
    let chats = support::chat_requests(&provider);
    assert!(!system_text(&chats[0]).contains("Memory index"));
    assert!(
        !support::offered_tools(&chats[0])
            .iter()
            .any(|t| t == "memory")
    );
    support::stop(&daemon).await;
}
