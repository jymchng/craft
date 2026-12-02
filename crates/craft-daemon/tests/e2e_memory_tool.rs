//! End to end (WP12 T4): a scripted model saves a memory with the `memory`
//! tool in session A (no approval prompt: the built-in rule allows the memory
//! categories), a **fresh** session B of the same project gets it in the
//! memory index of its very first request, and the model views its body.
//! The memory store is the daemon's SQLite database; the memory service is
//! the test service until WP12 T3's is composed. Driven through the public
//! protocol only.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;
use std::sync::Arc;

use craft_application::memory::BasicMemoryService;
use craft_config::{CraftConfig, CraftPaths, PermissionPolicy, PermissionRuleConfig};
use craft_daemon::{Daemon, DaemonHandle, Listen};
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::{Value, json};
use support::{
    connect, events_until, git_repo, mock, params, scenario, start_turn, subscribe, types,
};

async fn start_with_memory(root: &Path, config: CraftConfig) -> DaemonHandle {
    Daemon::builder(config, CraftPaths::rooted(root))
        .listen(Listen::Disabled)
        .memory_service(Arc::new(|repo, clock| {
            Arc::new(BasicMemoryService::new(repo, clock)) as _
        }))
        .build()
        .await
        .expect("daemon builds")
        .start()
        .await
        .expect("daemon starts")
}

fn system_text(body: &Value) -> String {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == json!("system"))
        .map(|m| m["content"].as_str().unwrap_or_default().to_owned())
        .collect()
}

const INDEX_LINE: &str =
    "- build-command (project, project, today) — Build with make dist, never cargo build";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_saved_memory_reaches_a_fresh_session_and_is_viewed() {
    let provider = mock()
        // Session A: save, then answer.
        .stream_tool_calls([ToolCall::new("call_save", "memory").arguments(json!({
            "command": "save",
            "name": "build-command",
            "type": "project",
            "description": "Build with make dist, never cargo build",
            "body": "Run `make dist`.\n**Why:** it embeds the version (MARKER-4471).\n**How to apply:** every build.",
        }))])
        .stream_text("Saved.")
        // Session B: view the memory named in the index, then answer.
        .stream_tool_calls([ToolCall::new("call_view", "memory")
            .arguments(json!({ "command": "view", "name": "build-command" }))])
        .stream_text("Run make dist.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("README.md", "# demo\n")]);
    // No rule names the memory tool: the built-in rule allows it, while the
    // default policy would ask for anything else.
    let rules: Vec<PermissionRuleConfig> = vec![PermissionRuleConfig {
        tool: Some("fs_read".to_owned()),
        effect: PermissionPolicy::Allow,
        ..PermissionRuleConfig::default()
    }];
    let daemon = start_with_memory(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), rules),
    )
    .await;
    let client = connect(daemon.socket_path()).await;

    // ---- session A: the model saves a memory ----------------------------------
    let a = scenario(&client, repo.path(), "memory-a").await;
    let mut sub_a = subscribe(&client, &a.session_id, 0).await;
    start_turn(&client, &a.session_id, "Remember: we build with make dist.").await;
    let events = events_until(&mut sub_a, "turn.completed").await;
    let seen = types(&events);
    assert!(seen.contains(&"tool.execution.completed"), "{seen:?}");
    assert!(
        !seen.contains(&"permission.requested"),
        "memory writes must not prompt: {seen:?}"
    );
    let chats = support::chat_requests(&provider);
    assert_eq!(chats.len(), 2);
    // The first request already had the (empty) index and the tool.
    assert!(system_text(&chats[0]).contains("No memories are saved for this project yet"));
    assert!(
        support::offered_tools(&chats[0])
            .iter()
            .any(|t| t == "memory")
    );
    support::assert_message(
        &chats[1],
        "tool",
        "Saved memory `build-command` (project scope, revision 1).",
    );
    // The index is fresh within the same turn: the request after the save has it.
    assert!(
        system_text(&chats[1]).contains(INDEX_LINE),
        "{}",
        system_text(&chats[1])
    );

    // ---- session B: a fresh session sees it and views it ----------------------
    let b = client
        .sessions()
        .create(params(json!({
            "project_id": a.project_id,
            "workspace_id": a.workspace_id,
            "title": "memory-b",
        })))
        .await
        .expect("session.create")
        .session;
    let mut sub_b = subscribe(&client, &b.id, 0).await;
    start_turn(&client, &b.id, "How do I build this project?").await;
    events_until(&mut sub_b, "turn.completed").await;
    let chats = support::chat_requests(&provider);
    assert_eq!(chats.len(), 4);
    let first_b = system_text(&chats[2]);
    assert!(first_b.contains("Memory index:"), "{first_b}");
    assert!(first_b.contains(INDEX_LINE), "{first_b}");
    // Bodies are not injected; the model fetches them.
    assert!(!first_b.contains("MARKER-4471"));
    support::assert_message(&chats[3], "tool", "MARKER-4471");
    support::assert_message(
        &chats[3],
        "tool",
        "Memory `build-command` (project, project scope, revision 1",
    );

    support::stop(&daemon).await;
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
    let daemon = start_with_memory(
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
