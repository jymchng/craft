//! End to end: an MCP tool through the daemon (PRD 13.4, 34.5).
//!
//! The daemon is configured with a stdio MCP server; the scripted model calls
//! its tool; the call waits for an approval (MCP tools need one by default),
//! a client approves it, the server executes it exactly once and the result
//! reaches the model and the transcript. Shutdown stops the server process.
//!
//! This test has its own `main` (`harness = false`): the MCP server is this
//! same executable, re-executed with the fake server's script in its
//! environment, so no extra binary has to be built for the test.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;
use std::time::Duration;

use craft_config::{McpServerConfig, McpTransport};
use craft_mcp::testing::{Behavior, FakeScript, FakeTool, SCRIPT_ENV};
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::{Value, json};
use support::{
    assert_ordered, connect, events_until, git_repo, mock, params, scenario, start, start_turn,
    stop, subscribe, types, wait_for_status, within,
};

fn main() {
    // Re-executed as the MCP server.
    if std::env::var_os(SCRIPT_ENV).is_some() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let code = rt.block_on(craft_mcp::testing::run_from_env()).unwrap_or(0);
        std::process::exit(code);
    }
    // `cargo test -- --list` and similar: nothing to enumerate by name.
    if std::env::args().any(|a| a == "--list") {
        println!("an_mcp_tool_call_is_approved_and_its_result_reaches_the_transcript: test");
        return;
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(an_mcp_tool_call_is_approved_and_its_result_reaches_the_transcript());
    println!("test an_mcp_tool_call_is_approved_and_its_result_reaches_the_transcript ... ok");
}

fn lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .map(|s| s.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        !matches!(
            stat.rsplit_once(") ").and_then(|(_, r)| r.chars().next()),
            Some('Z' | 'X')
        )
    })
}

async fn an_mcp_tool_call_is_approved_and_its_result_reaches_the_transcript() {
    let provider = mock()
        .stream_tool_calls([ToolCall::new("call_mcp", "mcp__notes__remember")
            .arguments(json!({ "text": "buy milk" }))])
        .stream_text("I wrote it down.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("README.md", "hello\n")]);
    let marker = root.path().join("mcp-calls.txt");
    let listed = root.path().join("mcp-listed.txt");
    let script = FakeScript {
        list_marker: Some(listed.to_string_lossy().into_owned()),
        ..FakeScript::with_tools(vec![FakeTool::new(
            "remember",
            Behavior::Append {
                path: marker.to_string_lossy().into_owned(),
            },
        )])
    };
    let mut config = support::config(root.path(), &provider.openai_base_url(), Vec::new());
    let mut server = McpServerConfig {
        name: "notes".into(),
        transport: McpTransport::Stdio,
        command: Some(
            std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ),
        startup_timeout_seconds: 20,
        ..McpServerConfig::default()
    };
    server.env.insert(SCRIPT_ENV.into(), script.to_env());
    config.mcp.servers.push(server);

    let daemon = start(root.path(), config).await;
    // The server connects in the background; wait until it was listed.
    within("MCP discovery", async {
        while lines(&listed).is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    // Registration follows the listing immediately.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let pid: u32 = lines(&listed)[0].parse().unwrap();
    assert!(alive(pid));

    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "mcp").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Remember to buy milk.").await;

    // MCP tools need approval by default: nothing runs before it.
    let events = events_until(&mut sub, "permission.requested").await;
    assert_ordered(&events);
    wait_for_status(&client, &s.session_id, "waiting_for_approval").await;
    assert!(
        lines(&marker).is_empty(),
        "the MCP tool ran before approval"
    );
    let pending = client
        .permissions()
        .list(params(
            json!({ "session_id": s.session_id, "status": ["pending"] }),
        ))
        .await
        .expect("permission.list");
    assert_eq!(pending.items.len(), 1);
    let approval = serde_json::to_value(&pending.items[0]).unwrap();
    assert_eq!(
        approval["action_description"],
        json!("Call MCP tool `remember` on server `notes` (mcp__notes__remember)"),
        "{approval}"
    );
    assert_eq!(
        approval["requested_permissions"],
        json!(["shell_execution"])
    );

    // A second client approves.
    let approver = connect(daemon.socket_path()).await;
    let decision = approver
        .permissions()
        .approve(params(json!({ "approval_id": approval["id"] })))
        .await
        .expect("permission.approve");
    assert!(decision.applied);

    let events = events_until(&mut sub, "turn.completed").await;
    let seen = types(&events);
    for expected in [
        "permission.approved",
        "tool.execution.started",
        "tool.execution.completed",
    ] {
        assert!(seen.contains(&expected), "missing `{expected}` in {seen:?}");
    }
    assert_eq!(
        lines(&marker),
        ["called"],
        "the MCP tool must run exactly once"
    );

    // The model was offered the tool and got its result.
    let chats = support::chat_requests(&provider);
    assert_eq!(chats.len(), 2);
    let offered = support::offered_tools(&chats[0]);
    assert!(
        offered.iter().any(|t| t == "mcp__notes__remember"),
        "{offered:?}"
    );
    support::assert_message(&chats[1], "tool", "appended");

    // The result is in the durable transcript.
    wait_for_status(&client, &s.session_id, "completed").await;
    let transcript = support::transcript(&client, &s.session_id).await;
    let text = Value::Array(transcript).to_string();
    assert!(text.contains("appended"), "{text}");
    assert!(text.contains("I wrote it down."), "{text}");

    within("close", approver.close()).await;
    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;

    // Shutdown stopped the MCP server process.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while alive(pid) && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!alive(pid), "the MCP server outlived the daemon");
}
