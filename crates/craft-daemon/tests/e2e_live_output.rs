//! End to end: live output of tools and managed processes (ADR 0015).
//!
//! * the output a running `shell_run` prints reaches a `streaming` subscriber
//!   as `stream.notify` updates (`tool.execution.output`) **while** the tool
//!   runs, numbered from 1, and is never written to the event log; the
//!   durable `tool.execution.completed` follows;
//! * the output of a managed process (`process.start`) reaches it the same
//!   way (`process.output`).

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(unix)]

mod support;

use std::time::Duration;

use craft_client::protocol::capabilities::{CapabilitySet, names};
use craft_client::protocol::events::StreamUpdate;
use craft_client::{Auth, Client, ConnectOptions, Endpoint, SessionEvent, SessionSubscription};
use craft_config::PermissionPolicy;
use craft_provider_testing::server::emulation::{Reply, StreamOptions, ToolCall};
use futures::StreamExt;
use serde_json::json;
use support::{git_repo, mock, params, rule, scenario, start, start_turn, stop, subscribe, within};

/// Prints a numbered line, then pauses, so that the tool runtime flushes
/// several output chunks while the tool is still running.
const LINES_SCRIPT: &str =
    "#!/bin/sh\nfor i in 1 2 3 4 5 6; do echo \"live line $i\"; sleep 0.25; done\n";

async fn streaming_client(socket: &std::path::Path) -> Client {
    let base = support::capabilities();
    let mut caps: Vec<&str> = base.iter().map(|c| c.as_str()).collect();
    caps.push(names::STREAMING);
    within(
        "client connect",
        Client::connect(
            ConnectOptions::new(Endpoint::Unix(socket.to_path_buf()))
                .with_auth(Auth::LocalOwnerSocket)
                .with_capabilities(CapabilitySet::try_from_names(caps).unwrap())
                .with_request_timeout(Duration::from_secs(20)),
        ),
    )
    .await
    .expect("client connects")
}

/// What a subscriber saw, in arrival order.
#[derive(Debug)]
enum Seen {
    Event(String),
    Stream(StreamUpdate),
}

/// Read until a durable event of type `until`, keeping stream updates.
async fn collect_until(sub: &mut SessionSubscription, until: &str) -> Vec<Seen> {
    let mut seen = Vec::new();
    loop {
        let next = tokio::time::timeout(support::WAIT, sub.next())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for `{until}`: {seen:?}"));
        match next {
            Some(Ok(SessionEvent::Event(e))) => {
                let done = e.event_type == until;
                assert_ne!(
                    e.event_type, "turn.failed",
                    "the turn failed while waiting for `{until}`: {e:?}"
                );
                seen.push(Seen::Event(e.event_type));
                if done {
                    return seen;
                }
            }
            Some(Ok(SessionEvent::Stream(u))) => seen.push(Seen::Stream(u)),
            Some(Ok(_)) => {}
            Some(Err(e)) => panic!("subscription failed: {e}"),
            None => panic!("subscription ended while waiting for `{until}`"),
        }
    }
}

fn updates_of<'a>(seen: &'a [Seen], kind: &str) -> Vec<&'a StreamUpdate> {
    seen.iter()
        .filter_map(|s| match s {
            Seen::Stream(u) if u.kind == kind => Some(u),
            _ => None,
        })
        .collect()
}

fn position_of_event(seen: &[Seen], event_type: &str) -> usize {
    seen.iter()
        .position(|s| matches!(s, Seen::Event(t) if t == event_type))
        .unwrap_or_else(|| panic!("no `{event_type}` in {seen:?}"))
}

fn text_of(updates: &[&StreamUpdate]) -> String {
    updates
        .iter()
        .map(|u| {
            u.payload["chunk"]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shell_output_streams_live_and_the_durable_completion_follows() {
    let provider = mock()
        .stream_tool_calls([ToolCall::new("call_lines", "shell_run")
            .arguments(json!({ "argv": ["sh", "lines.sh"] }))])
        .stream_text("The script printed six lines.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("lines.sh", LINES_SCRIPT)]);
    let daemon = start(
        root.path(),
        support::config(
            root.path(),
            &provider.openai_base_url(),
            vec![rule("shell_run", PermissionPolicy::Allow)],
        ),
    )
    .await;
    let client = streaming_client(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "live-output").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;

    start_turn(&client, &s.session_id, "Run lines.sh.").await;
    let seen = collect_until(&mut sub, "turn.completed").await;

    let output = updates_of(&seen, "tool.execution.output");
    assert!(
        output.len() >= 2,
        "the output must arrive in several live chunks: {seen:?}"
    );
    // Numbered per tool execution from 1, contiguous, one entity.
    let seqs: Vec<u64> = output.iter().map(|u| u.stream_seq).collect();
    assert_eq!(
        seqs,
        (1..=seqs.len() as u64).collect::<Vec<_>>(),
        "{seen:?}"
    );
    let tool = output[0].tool_execution_id.clone().expect("tool id");
    assert!(
        output
            .iter()
            .all(|u| u.tool_execution_id.as_ref() == Some(&tool))
    );
    assert!(output.iter().all(|u| !u.gap), "nothing was dropped");
    let text = text_of(&output);
    for i in 1..=6 {
        assert!(text.contains(&format!("live line {i}")), "{text}");
    }
    // Live means before the tool finished; the durable truth follows.
    let first_chunk = seen
        .iter()
        .position(|s| matches!(s, Seen::Stream(u) if u.kind == "tool.execution.output"))
        .unwrap();
    let completed = position_of_event(&seen, "tool.execution.completed");
    assert!(
        first_chunk < completed,
        "output must stream before tool.execution.completed: {seen:?}"
    );

    // Never stored: the durable history has no output events.
    let history = client
        .events()
        .replay(params(
            json!({ "session_id": s.session_id, "after_sequence": 0 }),
        ))
        .await
        .expect("event.replay");
    let history = serde_json::to_string(&history).unwrap();
    assert!(!history.contains("tool.execution.output"), "{history}");
    assert!(history.contains("tool.execution.completed"));

    drop(sub);
    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn managed_process_output_streams_live() {
    // A turn that runs for a few seconds, so that the session has a runtime
    // for the process to belong to.
    let slow = "Working while a process runs in the background. ".repeat(8);
    let provider = mock()
        .stream_reply_with(
            Reply::text(&slow),
            StreamOptions::new()
                .chunk_size(4)
                .event_delay(Duration::from_millis(40)),
        )
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("lines.sh", LINES_SCRIPT)]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), vec![]),
    )
    .await;
    let client = streaming_client(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "process-output").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;

    start_turn(&client, &s.session_id, "Do something slow.").await;
    collect_until(&mut sub, "provider.first_token").await;
    let started = client
        .processes()
        .start(params(json!({
            "session_id": s.session_id,
            "command": "sh",
            "arguments": ["lines.sh"],
        })))
        .await
        .expect("process.start")
        .process;

    let seen = collect_until(&mut sub, "process.exited").await;
    let output = updates_of(&seen, "process.output");
    assert!(!output.is_empty(), "process output must stream: {seen:?}");
    assert!(
        output
            .iter()
            .all(|u| u.process_id.as_ref().map(ToString::to_string)
                == Some(started.id.to_string()))
    );
    let seqs: Vec<u64> = output.iter().map(|u| u.stream_seq).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
    let text = text_of(&output);
    assert!(text.contains("live line 1"), "{text}");

    drop(sub);
    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}
