//! End to end, security: child sessions are **attenuated** against their
//! parent (`docs/architecture/orchestration.md` §4). A child never gets a tool
//! its parent session does not allow, whether the `delegate` tool spawns it or
//! `agent.spawn` asks for a wider list, and it can never drop a parent deny.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use craft_config::PermissionPolicy;
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::json;
use support::{
    connect, events_until, git_repo, mock, params, scenario, start, start_turn, stop, subscribe,
    within,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn child_tool_permissions_are_attenuated_against_the_parent() {
    let provider = mock()
        .stream_tool_calls(
            [ToolCall::new("call_delegate", "delegate").arguments(json!({
                "prompt": "look around",
                "description": "Look around",
                "subagent_type": "general-purpose",
                "run_in_background": false,
            }))],
        )
        .stream_text("Child report: looked.")
        .stream_text("Parent done.")
        .stream_text("Spawned child report.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("a.txt", "a")]);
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
    client
        .sessions()
        .update(params(json!({
            "session_id": s.session_id,
            "configuration": { "tool_permissions": {
                "allow": ["fs_read", "fs_list", "delegate", "delegation_status", "delegation_message"],
                "deny": ["shell_run"],
            }},
        })))
        .await
        .expect("session.update");
    let mut parent_sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "delegate please").await;
    events_until(&mut parent_sub, "turn.completed").await;

    // The `delegate` tool's general-purpose child (every tool of its type)
    // only sees what the parent allows.
    let requests = support::chat_requests(&provider);
    let child_tools = support::offered_tools(&requests[1]);
    assert!(
        child_tools.contains(&"fs_read".to_owned()),
        "{child_tools:?}"
    );
    for forbidden in ["shell_run", "fs_write", "fs_edit", "http_fetch"] {
        assert!(
            !child_tools.contains(&forbidden.to_owned()),
            "{forbidden} leaked into the child: {child_tools:?}"
        );
    }

    // agent.spawn asking for tools the parent lacks: refused when nothing
    // overlaps, attenuated otherwise; the parent's deny always stays.
    let refused = client
        .agents()
        .spawn(params(json!({
            "parent_session_id": s.session_id,
            "task_description": "widen",
            "configuration": { "tool_permissions": { "allow": ["shell_run", "fs_write"] } },
        })))
        .await;
    assert!(refused.is_err(), "a disjoint allow-list must be refused");
    let spawned = client
        .agents()
        .spawn(params(json!({
            "parent_session_id": s.session_id,
            "task_description": "narrow",
            "configuration": { "tool_permissions": { "allow": ["fs_read", "fs_write", "shell_run"] } },
        })))
        .await
        .expect("agent.spawn")
        .agent;
    let child = spawned.session.expect("child");
    let perms = serde_json::to_value(&child.configuration.tool_permissions).unwrap();
    assert_eq!(perms["allow"], json!(["fs_read"]), "{perms}");
    assert!(
        perms["deny"]
            .as_array()
            .unwrap()
            .contains(&json!("shell_run")),
        "{perms}"
    );

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}
