//! End to end: custom agent definitions (`.claude/agents/<name>.md`).
//!
//! A workspace defines `reviewer` with a restricted `tools` list. The parent
//! agent delegates to it with the `delegate` tool; the child runs the
//! definition's system prompt and is offered only the mapped tools, and a
//! call to any other tool is refused without reaching the host.
//! `agent.definitions.list` shows the definition next to the built-ins.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use craft_config::PermissionPolicy;
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::json;
use support::{
    connect, events_until, git_repo, mock, params, scenario, start, start_turn, stop, subscribe,
    transcript, within,
};

const REVIEWER: &str = "---
name: reviewer
description: Reviews code without changing it
tools: Read, Grep
color: purple
---
You are the REVIEWER-PROMPT-MARKER agent. Report findings only.
";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_custom_agent_runs_with_its_restricted_tools() {
    let provider = mock()
        .stream_tool_calls(
            [ToolCall::new("call_delegate", "delegate").arguments(json!({
                "prompt": "review a.txt",
                "description": "Review",
                "subagent_type": "reviewer",
                "run_in_background": false,
            }))],
        )
        // The child tries a tool its definition does not allow.
        .stream_tool_calls([ToolCall::new("call_write", "fs_write")
            .arguments(json!({ "path": "pwned.txt", "content": "x" }))])
        .stream_text("Review report: a.txt looks fine.")
        .stream_text("The reviewer is done.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("a.txt", "a"), (".claude/agents/reviewer.md", REVIEWER)]);
    let mut config = support::config(
        root.path(),
        &provider.openai_base_url(),
        vec![
            support::rule("delegate", PermissionPolicy::Allow),
            support::rule("fs_write", PermissionPolicy::Allow),
        ],
    );
    config.agent.definitions.trust_projects = true;
    let daemon = start(root.path(), config).await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "parent").await;

    // The `/agents` view: built-ins plus the project definition.
    let listed = client
        .agents()
        .definitions(params(json!({ "session_id": s.session_id })))
        .await
        .expect("agent.definitions.list");
    let names: Vec<_> = listed.agents.iter().map(|a| a.name.as_str()).collect();
    for n in ["explore", "general-purpose", "plan", "reviewer"] {
        assert!(names.contains(&n), "{n} missing from {names:?}");
    }
    let reviewer = listed.agents.iter().find(|a| a.name == "reviewer").unwrap();
    assert!(reviewer.trusted);
    assert_eq!(
        reviewer.tools.as_deref(),
        Some(&["fs_grep".to_owned(), "fs_read".to_owned()][..])
    );
    assert_eq!(reviewer.color.as_deref(), Some("purple"));
    assert!(listed.workspace_trusted);

    let mut parent_sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "please review").await;
    events_until(&mut parent_sub, "turn.completed").await;

    let requests = support::chat_requests(&provider);
    let child_first = &requests[1];
    let mut tools = support::offered_tools(child_first);
    tools.sort();
    assert_eq!(
        tools,
        vec!["fs_grep", "fs_read"],
        "only the definition's tools"
    );
    let body = child_first.to_string();
    assert!(body.contains("REVIEWER-PROMPT-MARKER"), "{body}");
    // The refused call never reached the host.
    assert!(!repo.path().join("pwned.txt").exists());
    let after_refusal = requests[2].to_string();
    assert!(after_refusal.contains("not available"), "{after_refusal}");

    let parent_text = serde_json::to_string(&transcript(&client, &s.session_id).await).unwrap();
    assert!(parent_text.contains("Review report"), "{parent_text}");
    let agents = client
        .agents()
        .list(params(json!({ "session_id": s.session_id })))
        .await
        .expect("agent.list");
    let node = &agents.items[0];
    let assigned = node
        .delegation
        .assigned_agent_id
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    // Wire agent ids carry the `agt_` prefix over the definition name.
    assert_eq!(assigned, "agt_reviewer");
    let activity = node.activity.as_ref().unwrap();
    assert_eq!(activity.color.as_deref(), Some("purple"));
    assert_eq!(
        activity.tool_call_count,
        Some(0),
        "the refused call never started"
    );

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}
