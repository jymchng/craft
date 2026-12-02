//! The memory-tool scenario (WP12 T4), shared by the in-process e2e test
//! (`tests/e2e_memory_tool.rs`) and the process-mode test of `craft-worker`:
//! a scripted model saves a memory with the `memory` tool in session A (no
//! approval prompt), the next request of the same turn has the index line, a
//! fresh session B gets it in its first request (no body), and the model
//! views the body. The session records `memory.saved` and `memory.recalled`.

use std::path::Path;

use craft_config::{CraftConfig, PermissionPolicy, PermissionRuleConfig};
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::{Value, json};

use super::{
    assert_message, chat_requests, connect, events_until, git_repo, mock, offered_tools, params,
    scenario, start, start_turn, stop, subscribe, types,
};

/// The system text of a chat request.
pub fn system_text(body: &Value) -> String {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == json!("system"))
        .map(|m| m["content"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// The index line of the saved memory.
pub const INDEX_LINE: &str =
    "- build-command (project, project, today) — Build with make dist, never cargo build";

/// Rules of the scenario: none names the memory tool (the built-in rule
/// allows it) while the default policy would ask for anything else.
#[must_use]
pub fn rules() -> Vec<PermissionRuleConfig> {
    vec![PermissionRuleConfig {
        tool: Some("fs_read".to_owned()),
        effect: PermissionPolicy::Allow,
        ..PermissionRuleConfig::default()
    }]
}

/// Run the scenario on a daemon configured by `configure(root, base_url)`.
pub async fn save_then_view_in_a_fresh_session(
    root: &Path,
    configure: impl FnOnce(&Path, &str) -> CraftConfig,
) {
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
    let repo = git_repo(&[("README.md", "# demo\n")]);
    let daemon = start(root, configure(root, &provider.openai_base_url())).await;
    let client = connect(daemon.socket_path()).await;

    // ---- session A: the model saves a memory ----------------------------------
    let a = scenario(&client, repo.path(), "memory-a").await;
    let mut sub_a = subscribe(&client, &a.session_id, 0).await;
    start_turn(&client, &a.session_id, "Remember: we build with make dist.").await;
    let events = events_until(&mut sub_a, "turn.completed").await;
    let seen = types(&events);
    let failures: Vec<String> = events
        .iter()
        .filter(|e| e.event_type == "tool.execution.failed")
        .map(|e| serde_json::to_string(e).unwrap_or_default())
        .collect();
    assert!(
        seen.contains(&"tool.execution.completed"),
        "{seen:?}\n{failures:?}"
    );
    assert!(
        !seen.contains(&"permission.requested"),
        "memory writes must not prompt: {seen:?}"
    );
    let chats = chat_requests(&provider);
    assert!(seen.contains(&"memory.saved"), "{seen:?}\n{failures:?}");
    assert_eq!(chats.len(), 2);
    // The first request already had the (empty) index and the tool.
    assert!(system_text(&chats[0]).contains("No memories are saved for this project yet"));
    assert!(offered_tools(&chats[0]).iter().any(|t| t == "memory"));
    assert_message(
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
    let seen_b = events_until(&mut sub_b, "turn.completed").await;
    assert!(
        types(&seen_b).contains(&"memory.recalled"),
        "{:?}",
        types(&seen_b)
    );
    let chats = chat_requests(&provider);
    assert_eq!(chats.len(), 4);
    let first_b = system_text(&chats[2]);
    assert!(first_b.contains("Memory index:"), "{first_b}");
    assert!(first_b.contains(INDEX_LINE), "{first_b}");
    // Bodies are not injected; the model fetches them.
    assert!(!first_b.contains("MARKER-4471"));
    assert_message(&chats[3], "tool", "MARKER-4471");
    assert_message(
        &chats[3],
        "tool",
        "Memory `build-command` (project, project scope, revision 1",
    );
    stop(&daemon).await;
}
