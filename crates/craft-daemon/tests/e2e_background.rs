//! End to end (WP5): background shells, monitors, `tool.background`,
//! `process.logs` and restart recovery, through the SDK client and a scripted
//! model (`MockedProviderServer`).

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(unix)]

mod support;

use std::time::Duration;

use craft_client::Client;
use craft_client::protocol::events::EventEnvelope;
use craft_client::protocol::ids::SessionId;
use craft_config::PermissionPolicy;
use craft_provider_testing::server::emulation::{Reply, StreamOptions, ToolCall};
use serde_json::{Value, json};
use support::{
    connect, events_until, events_until_matching, git_repo, mock, params, rule, scenario, start,
    start_turn, stop, subscribe, within,
};

fn rules() -> Vec<craft_config::PermissionRuleConfig> {
    [
        "shell_run",
        "monitor",
        "process_output",
        "process_stop",
        "fs_read",
    ]
    .into_iter()
    .map(|t| rule(t, PermissionPolicy::Allow))
    .collect()
}

/// Every turn of the session with its input text.
async fn turn_inputs(client: &Client, session: &SessionId) -> Vec<String> {
    let t = support::transcript(client, session).await;
    t.iter()
        .filter(|i| i["kind"] == "user_message")
        .map(|i| i.to_string())
        .collect()
}

async fn turn_count(client: &Client, session: &SessionId) -> usize {
    let listed = client
        .turns()
        .list(params(json!({ "session_id": session })))
        .await
        .expect("turn.list");
    serde_json::to_value(&listed).unwrap()["items"]
        .as_array()
        .map_or(0, Vec::len)
}

fn payload(e: &EventEnvelope) -> Value {
    serde_json::to_value(&e.payload).unwrap()
}

/// Wait until `turn.completed` has been seen `n` times in total.
async fn completed_turns(
    sub: &mut craft_client::SessionSubscription,
    n: usize,
) -> Vec<EventEnvelope> {
    let mut seen = 0;
    events_until_matching(sub, "turn.completed", |e| {
        if e.event_type == "turn.completed" {
            seen += 1;
        }
        seen >= n
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_background_shell_outlives_its_turn_and_wakes_the_session_once() {
    let provider = mock()
        // Turn 1: start a background command and end the turn.
        .stream_tool_calls([ToolCall::new("call_bg", "shell_run").arguments(json!({
            "argv": ["sh", "job.sh"],
            "run_in_background": true,
            "description": "slow job",
        }))])
        .stream_text("Started the job; I will wait for it.")
        // Turn 2 (woken by the completion notice).
        .stream_text("The background job finished.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    // Scripts live in the workspace: `sh -c` is a nested shell, which the
    // shell risk classifier always sends to approval.
    let repo = git_repo(&[(
        "job.sh",
        "while [ ! -f go ]; do sleep 0.05; done; echo first-line; echo done-marker; exit 0\n",
    )]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), rules()),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "bg-shell").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;

    start_turn(
        &client,
        &s.session_id,
        "Run the slow job in the background.",
    )
    .await;
    let first = completed_turns(&mut sub, 1).await;
    let backgrounded = first
        .iter()
        .find(|e| e.event_type == "process.backgrounded")
        .expect("process.backgrounded in the first turn");
    let process_id = payload(backgrounded)["process_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(payload(backgrounded)["description"], "slow job");
    // The job waits for `go`: the turn ended while it still ran.
    std::fs::write(repo.path().join("go"), "").unwrap();
    assert!(
        !first.iter().any(|e| e.event_type.starts_with("process.")
            && e.event_type != "process.started"
            && e.event_type != "process.backgrounded"),
        "the process ended inside its turn: {:?}",
        first
            .iter()
            .map(|e| format!("{}:{}", e.sequence, e.event_type))
            .collect::<Vec<_>>()
    );

    // Completion: a durable process.exited, then exactly one wake turn.
    let rest = completed_turns(&mut sub, 1).await;
    let types: Vec<&str> = rest.iter().map(|e| e.event_type.as_str()).collect();
    let exited = types
        .iter()
        .position(|t| *t == "process.exited")
        .expect("process.exited");
    let created = types
        .iter()
        .position(|t| *t == "turn.created")
        .expect("wake turn");
    assert!(exited < created, "{types:?}");

    let inputs = turn_inputs(&client, &s.session_id).await;
    assert_eq!(inputs.len(), 2, "{inputs:?}");
    let wake = &inputs[1];
    assert!(wake.contains("background-notices"), "{wake}");
    assert!(wake.contains("completed (exit code 0)"), "{wake}");
    assert!(wake.contains("done-marker"), "{wake}");
    assert!(wake.contains("process_output"), "{wake}");
    // The model saw the notice.
    let chats = support::chat_requests(&provider);
    assert!(chats.last().unwrap().to_string().contains("done-marker"));

    // process.logs pages the durable log.
    let mut offset = 0u64;
    let mut text = String::new();
    loop {
        let page = client
            .processes()
            .logs(params(json!({
                "process_id": process_id,
                "offset": offset,
                "limit_bytes": 5,
            })))
            .await
            .expect("process.logs");
        for c in &page.chunks {
            text.push_str(&c.text);
        }
        assert!(page.next_offset > offset || !page.has_more);
        offset = page.next_offset;
        if !page.has_more {
            break;
        }
    }
    assert_eq!(text, "first-line\ndone-marker\n");

    // No second wake turn appears later.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(turn_count(&client, &s.session_id).await, 2);
    stop(&daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_monitor_batches_a_burst_ignores_stderr_and_reports_a_failed_exit() {
    let provider = mock()
        .stream_tool_calls([ToolCall::new("call_mon", "monitor").arguments(json!({
            "argv": ["sh", "burst.sh"],
            "description": "burst",
            "timeout_ms": 60000,
        }))])
        .stream_text("Watching.")
        .stream_text("Seen the burst and the failure.")
        .stream_text("Anything else arrives here.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[(
        "burst.sh",
        "for i in $(seq 1 300); do echo burst line $i; done; echo oops >&2; sleep 1; exit 3\n",
    )]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), rules()),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "monitor").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Monitor the burst script.").await;

    let events = events_until(&mut sub, "monitor.ended").await;
    let outputs: Vec<Value> = events
        .iter()
        .filter(|e| e.event_type == "monitor.output")
        .map(payload)
        .collect();
    assert!(!outputs.is_empty());
    let first = &outputs[0];
    assert_eq!(first["line_count"], 200, "{first}");
    assert_eq!(first["truncated_lines"], 100, "{first}");
    let all: String = outputs
        .iter()
        .map(|o| o["text"].as_str().unwrap())
        .collect();
    assert!(!all.contains("oops"), "stderr is never delivered");
    let ended = events
        .iter()
        .find(|e| e.event_type == "monitor.ended")
        .unwrap();
    let ended = payload(ended);
    assert_eq!(ended["monitor"]["status"], "failed", "{ended}");
    assert!(
        ended["message"]
            .as_str()
            .unwrap()
            .contains("script failed (exit 3)"),
        "{ended}"
    );

    // monitor.list shows it; stderr is still in process.logs.
    let monitors = client
        .monitors()
        .list(params(json!({ "session_id": s.session_id })))
        .await
        .expect("monitor.list");
    assert_eq!(monitors.items.len(), 1);
    assert_eq!(support::wire_name(&monitors.items[0].status), "failed");
    let logs = client
        .processes()
        .logs(params(json!({
            "process_id": monitors.items[0].process_id,
            "stream": "stderr",
        })))
        .await
        .expect("process.logs");
    let stderr: String = logs.chunks.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(stderr, "oops\n");

    // The notices wake the session; the wake input quotes the failure.
    within("a wake turn", async {
        loop {
            let inputs = turn_inputs(&client, &s.session_id).await;
            if inputs.iter().any(|i| i.contains("script failed (exit 3)")) {
                let wake = inputs.iter().find(|i| i.contains("script failed")).unwrap();
                assert!(wake.contains("Monitor event"), "{wake}");
                assert!(wake.contains("truncated 100 more lines"), "{wake}");
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    stop(&daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_monitor_expires_at_its_deadline() {
    let provider = mock()
        .stream_tool_calls([ToolCall::new("call_mon", "monitor").arguments(json!({
            "argv": ["sh", "tick.sh"],
            "description": "ticker",
            "timeout_ms": 1500,
        }))])
        .stream_text("Watching.")
        .stream_text("It expired.")
        .stream_text("ok")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("tick.sh", "echo tick; sleep 30\n")]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), rules()),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "expiry").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Monitor the ticker.").await;
    let events = events_until(&mut sub, "monitor.ended").await;
    let ended = payload(events.last().unwrap());
    assert_eq!(ended["monitor"]["status"], "expired", "{ended}");
    assert_eq!(
        ended["message"],
        "[Monitor expired after 1s with 1 events delivered. Re-arm it if you still need the watch.]"
    );
    stop(&daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_running_foreground_command_moves_to_the_background_once() {
    let provider = mock()
        .stream_tool_calls([
            ToolCall::new("call_read", "fs_read").arguments(json!({ "path": "notes.txt" }))
        ])
        .stream_tool_calls([ToolCall::new("call_fg", "shell_run").arguments(json!({
            "argv": ["sh", "build.sh"],
            "description": "long build",
        }))])
        .stream_text("Moved on while it runs.")
        .stream_text("The long build finished.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[
        ("notes.txt", "x\n"),
        (
            "build.sh",
            "echo started; while [ ! -f go ]; do sleep 0.05; done; echo finished\n",
        ),
    ]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), rules()),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "promote").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Read notes, then build.").await;

    // The fs_read call (completed, not backgroundable) and the running shell.
    let mut calls: Vec<(String, String)> = Vec::new();
    events_until_matching(&mut sub, "shell_run started", |e| {
        if e.event_type == "tool.execution.started" {
            let p = payload(e);
            calls.push((
                p["tool_execution_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                p["tool_name"].as_str().unwrap_or_default().to_owned(),
            ));
            return p["tool_name"] == "shell_run";
        }
        false
    })
    .await;
    let read_call = calls
        .iter()
        .find(|(_, n)| n == "fs_read")
        .unwrap()
        .0
        .clone();
    let shell_call = calls
        .iter()
        .find(|(_, n)| n == "shell_run")
        .unwrap()
        .0
        .clone();

    let refused = client
        .tools()
        .background(params(json!({
            "session_id": s.session_id,
            "tool_execution_id": read_call,
        })))
        .await;
    assert!(refused.is_err(), "fs_read cannot be backgrounded");

    // The body may not be waiting yet: retry briefly on `not_promotable`.
    let moved = within("tool.background", async {
        loop {
            match client
                .tools()
                .background(params(json!({
                    "session_id": s.session_id,
                    "tool_execution_id": shell_call,
                })))
                .await
            {
                Ok(r) => break r,
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    })
    .await;
    assert!(!moved.already_backgrounded);
    let again = client
        .tools()
        .background(params(json!({
            "session_id": s.session_id,
            "tool_execution_id": shell_call,
        })))
        .await
        .expect("idempotent");
    assert!(again.already_backgrounded);
    assert_eq!(again.process_id, moved.process_id);

    // The turn finishes (the call returned "moved to background") while the
    // process continues; its completion wakes the session.
    // Let the moved command finish.
    std::fs::write(repo.path().join("go"), "").unwrap();
    completed_turns(&mut sub, 2).await;
    let chats = support::chat_requests(&provider);
    assert!(
        chats[2].to_string().contains("moved to the background"),
        "{}",
        chats[2]
    );
    let inputs = turn_inputs(&client, &s.session_id).await;
    assert_eq!(inputs.len(), 2);
    assert!(inputs[1].contains("long build"), "{}", inputs[1]);
    assert!(inputs[1].contains("finished"), "{}", inputs[1]);
    stop(&daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_per_session_limit_refuses_a_second_background_command() {
    let provider = mock()
        .stream_tool_calls([
            ToolCall::new("call_1", "shell_run").arguments(json!({
                "argv": ["sleep", "30"], "run_in_background": true,
            })),
            ToolCall::new("call_2", "shell_run").arguments(json!({
                "argv": ["sleep", "30"], "run_in_background": true,
            })),
        ])
        .stream_text("One of them was refused.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let mut config = support::config(root.path(), &provider.openai_base_url(), rules());
    config.execution.background.max_tasks_per_session = 1;
    let daemon = start(root.path(), config).await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "limits").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Start two servers.").await;
    let events = completed_turns(&mut sub, 1).await;
    let backgrounded = events
        .iter()
        .filter(|e| e.event_type == "process.backgrounded")
        .count();
    assert_eq!(backgrounded, 1);
    let chats = support::chat_requests(&provider);
    assert!(
        chats[1].to_string().contains("background.limit_exceeded")
            || chats[1].to_string().contains("limit 1"),
        "{}",
        chats[1]
    );
    stop(&daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_marks_background_work_lost_and_notifies_the_session() {
    let provider = mock()
        .stream_tool_calls([ToolCall::new("call_bg", "shell_run").arguments(json!({
            "argv": ["sleep", "60"],
            "run_in_background": true,
            "description": "dev server",
        }))])
        .stream_text("Started.")
        .stream_reply_with(
            Reply::text("The dev server was lost; restarting it is up to you."),
            StreamOptions::new(),
        )
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let config = support::config(root.path(), &provider.openai_base_url(), rules());
    let daemon = start(root.path(), config.clone()).await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "restart").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Start the dev server.").await;
    let events = completed_turns(&mut sub, 1).await;
    let last = events.last().unwrap().sequence;
    let pid = events
        .iter()
        .find(|e| e.event_type == "process.backgrounded")
        .map(|e| payload(e)["process_id"].as_str().unwrap().to_owned())
        .expect("process.backgrounded");
    drop(sub);
    drop(client);
    stop(&daemon).await;

    // The next daemon marks it lost, durably, and wakes the session.
    let daemon = start(root.path(), config).await;
    let client = connect(daemon.socket_path()).await;
    let mut sub = subscribe(&client, &s.session_id, last).await;
    let events = completed_turns(&mut sub, 1).await;
    let failed = events
        .iter()
        .find(|e| e.event_type == "process.failed")
        .expect("a durable lost event");
    // The wire payload carries the process record (terminated by the
    // shutdown); the task itself is `lost` (checked through the notice below).
    assert_eq!(
        payload(failed)["process"]["id"],
        json!(pid),
        "{}",
        payload(failed)
    );
    assert!(!events.iter().any(|e| e.event_type == "process.exited"));
    let inputs = turn_inputs(&client, &s.session_id).await;
    assert_eq!(inputs.len(), 2, "{inputs:?}");
    assert!(inputs[1].contains("did not finish before the daemon restarted"));
    assert!(inputs[1].contains("dev server"));
    stop(&daemon).await;
}

/// The model's `process_output` and `process_stop` tools only reach
/// processes of their own session, and the durable log outlives the daemon.
/// (The process id is only known after the first daemon ran, so the second
/// daemon gets a model scripted with it.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn process_tools_read_the_durable_log_only_from_the_owning_session() {
    let first = mock()
        .stream_tool_calls([ToolCall::new("call_bg", "shell_run").arguments(json!({
            "argv": ["sh", "logger.sh"],
            "run_in_background": true,
            "description": "logger",
        }))])
        .stream_text("Started.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("logger.sh", "echo hello-log; sleep 60\n")]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &first.openai_base_url(), rules()),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let a = scenario(&client, repo.path(), "owner").await;
    let mut sub = subscribe(&client, &a.session_id, 0).await;
    start_turn(&client, &a.session_id, "Start the logger.").await;
    let events = completed_turns(&mut sub, 1).await;
    let backgrounded = events
        .iter()
        .find(|e| e.event_type == "process.backgrounded")
        .unwrap();
    let pid = payload(backgrounded)["process_id"]
        .as_str()
        .unwrap()
        .to_owned();
    // Wait until the line is in the durable log, then restart.
    within("the log line", async {
        loop {
            let page = client
                .processes()
                .logs(params(json!({ "process_id": pid })))
                .await
                .expect("process.logs");
            if page.chunks.iter().any(|c| c.text.contains("hello-log")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    let last = events.last().unwrap().sequence;
    drop(sub);
    drop(client);
    stop(&daemon).await;

    let second = mock()
        // Session A is woken by the "lost" notice.
        .stream_text("The logger was lost.")
        // Session B tries to read A's process.
        .stream_tool_calls([
            ToolCall::new("call_peek", "process_output").arguments(json!({ "process_id": pid }))
        ])
        .stream_text("I cannot see it.")
        // Session A reads its own log and stops the (already lost) task.
        .stream_tool_calls([
            ToolCall::new("call_read", "process_output").arguments(json!({ "process_id": pid })),
            ToolCall::new("call_stop", "process_stop").arguments(json!({ "process_id": pid })),
        ])
        .stream_text("Read it.")
        .build()
        .await
        .unwrap();
    let daemon = start(
        root.path(),
        support::config(root.path(), &second.openai_base_url(), rules()),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let mut sub_a = subscribe(&client, &a.session_id, last).await;
    completed_turns(&mut sub_a, 1).await; // the wake turn

    let b = scenario(&client, repo.path(), "intruder").await;
    let mut sub_b = subscribe(&client, &b.session_id, 0).await;
    start_turn(&client, &b.session_id, "Read the other session's logger.").await;
    completed_turns(&mut sub_b, 1).await;
    let chats = support::chat_requests(&second);
    let peek = chats[2].to_string();
    assert!(peek.contains("no such process in this session"), "{peek}");
    assert!(!peek.contains("hello-log"), "{peek}");

    start_turn(&client, &a.session_id, "Read your logger.").await;
    completed_turns(&mut sub_a, 1).await;
    let chats = support::chat_requests(&second);
    let read = chats[4].to_string();
    assert!(read.contains("hello-log"), "{read}");
    assert!(read.contains("lost"), "{read}");
    stop(&daemon).await;
}
