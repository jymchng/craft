//! End to end through the SDK: a recorded turn is replayed in deterministic
//! simulation by the real daemon (supervisor, worker host, replay-aware
//! runner), with no further provider request; the replay timeline, the
//! comparison, the execution timeline and the turn's trace are readable, and
//! the source session is untouched (PRD 04 §16.4, §20.5, §20.6).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use craft_client::protocol::capabilities::{CapabilitySet, names};
use craft_client::{Auth, Client, ConnectOptions, Endpoint};
use craft_config::PermissionPolicy;
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::{Value, json};
use support::{
    git_repo, mock, params, rule, scenario, start, start_turn, stop, wait_for_status, within,
};

async fn connect_debugger(socket: &std::path::Path) -> Client {
    within(
        "client connect",
        Client::connect(
            ConnectOptions::new(Endpoint::Unix(socket.to_path_buf()))
                .with_auth(Auth::LocalOwnerSocket)
                .with_capabilities(
                    CapabilitySet::try_from_names([
                        names::TRANSCRIPT_READ,
                        names::DEBUG_INSPECT,
                        names::RUNTIME_INSPECT,
                        names::INTERACTIVE_APPROVAL,
                        names::REPLAY_CREATE,
                        names::REPLAY_RUN,
                        names::TRACE_READ,
                        names::DIAGNOSTICS_EXPORT,
                    ])
                    .unwrap(),
                )
                .with_request_timeout(Duration::from_secs(30)),
        ),
    )
    .await
    .expect("client connects")
}

async fn head(client: &Client, session: &Value) -> u64 {
    let tl = client
        .executions()
        .timeline(params(json!({ "session_id": session, "limit": 1 })))
        .await
        .expect("execution.timeline");
    tl.head_event_sequence
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recorded_turn_is_replayed_offline_and_inspectable_through_the_sdk() {
    let provider = mock()
        .stream_tool_calls([
            ToolCall::new("call_read", "fs_read").arguments(json!({ "path": "notes.txt" }))
        ])
        .stream_text("The note says: buy milk.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("notes.txt", "buy milk\n")]);
    let daemon = start(
        root.path(),
        support::config(
            root.path(),
            &provider.openai_base_url(),
            vec![rule("fs_read", PermissionPolicy::Allow)],
        ),
    )
    .await;
    let client = connect_debugger(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "replay").await;
    let sid = serde_json::to_value(&s.session_id).unwrap();
    start_turn(&client, &s.session_id, "What does notes.txt say?").await;
    wait_for_status(&client, &s.session_id, "completed").await;
    assert_eq!(support::chat_requests(&provider).len(), 2);

    let executions = client
        .executions()
        .list(params(json!({ "session_id": sid })))
        .await
        .expect("execution.list");
    assert_eq!(executions.items.len(), 1);
    let exec = serde_json::to_value(&executions.items[0].id).unwrap();
    // The supervisor settles the finished runtime in a later commit; snapshot
    // after that so the comparison below measures the replay alone.
    support::wait_for_runtime_settled(&client, &s.session_id).await;
    let before = head(&client, &sid).await;

    // ---- create and start ---------------------------------------------------
    let created = client
        .replays()
        .create(params(json!({
            "session_id": sid,
            "mode": "deterministic_simulation",
            "source": { "execution_id": exec },
            "label": "e2e",
        })))
        .await
        .expect("replay.create")
        .replay;
    let m = serde_json::to_value(&created).unwrap();
    assert_eq!(m["status"], json!("created"));
    assert_eq!(m["provider_calls_possible"], json!(false));
    assert_eq!(m["side_effects_possible"], json!(false));
    let replay_id = m["id"].clone();
    let started = client
        .replays()
        .start(params(json!({ "replay_id": replay_id })))
        .await
        .expect("replay.start")
        .replay;
    assert!(started.replay_execution_id.is_some());

    // ---- the worker runs it; the reconciler finishes it ---------------------
    let done = within("replay completes", async {
        loop {
            let r = client
                .replays()
                .get(params(json!({ "replay_id": replay_id })))
                .await
                .expect("replay.get")
                .replay;
            let v = serde_json::to_value(&r).unwrap();
            if v["status"] == json!("completed") || v["status"] == json!("failed") {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert_eq!(done["status"], json!("completed"), "{done}");
    assert_eq!(done["divergence_count"], json!(0), "{done}");
    // Deterministic simulation made no provider request.
    assert_eq!(support::chat_requests(&provider).len(), 2);

    // ---- inspect ------------------------------------------------------------
    let cmp = client
        .replays()
        .compare(params(json!({ "replay_id": replay_id })))
        .await
        .expect("replay.compare")
        .comparison;
    let cmp = serde_json::to_value(&cmp).unwrap();
    assert!(
        cmp["outcome"] == json!("identical") || cmp["outcome"] == json!("equivalent"),
        "{cmp}"
    );
    let tl = client
        .replays()
        .timeline(params(json!({ "replay_id": replay_id, "limit": 200 })))
        .await
        .expect("replay.timeline");
    assert_eq!(tl.total_divergences, 0);
    assert!(
        tl.entries
            .iter()
            .any(|e| e.original.is_some() && e.replayed.is_some()),
        "rows are aligned"
    );

    // The source session was not written by the replay.
    assert_eq!(head(&client, &sid).await, before);

    // The execution timeline filters by type and carries trace context.
    let tools = client
        .executions()
        .timeline(params(json!({
            "session_id": sid,
            "filter": { "types": ["tool.*"] },
        })))
        .await
        .expect("execution.timeline");
    assert!(!tools.entries.is_empty());
    assert!(
        tools
            .entries
            .iter()
            .all(|e| e.event_type.starts_with("tool."))
    );
    let all = client
        .executions()
        .timeline(params(json!({ "session_id": sid, "limit": 500 })))
        .await
        .expect("execution.timeline");
    let trace = all
        .entries
        .iter()
        .find_map(|e| e.trace_id.clone())
        .expect("a traced entry");
    let t = client
        .traces()
        .get(params(json!({ "trace_id": trace })))
        .await
        .expect("trace.get");
    let names: Vec<&str> = t.spans.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"agent.turn"), "{names:?}");
    assert!(names.contains(&"provider.invocation"), "{names:?}");
    assert!(t.trace.span_count >= 2);

    stop(&daemon).await;
}
