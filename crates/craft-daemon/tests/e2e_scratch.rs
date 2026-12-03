//! End to end: the session scratch directory (ADR 0030).
//!
//! One scenario, driven only through the public protocol, on a workspace that
//! is a plain directory and **not** a git repository (craft outside any
//! project):
//!
//! 1. `session.get` reports `scratch_dir` under `<state>/scratch`; nothing is
//!    created before a turn runs;
//! 2. after a daemon restart the model is told the same path, writes a script
//!    there, runs it and reads its output **without one approval prompt**,
//!    each decision recorded with the policy source `scratch`;
//! 3. a write to the project in the same turn still asks;
//! 4. another session's scratch directory is not pre-approved;
//! 5. the directory survives another restart and is removed by
//!    `session.delete`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::{Path, PathBuf};

use craft_client::Client;
use craft_client::SessionSubscription;
use craft_client::protocol::events::EventEnvelope;
use craft_client::protocol::ids::SessionId;
use craft_config::CraftPaths;
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::{Value, json};
use support::{
    chat_requests, connect, events_until, events_until_matching, mock, params, scenario, start,
    start_turn, stop, subscribe, types, wait_for_status,
};

const SCRIPT: &str = "#!/bin/sh\necho scratch-ran > result.txt\n";

async fn scratch_dir(client: &Client, session: &SessionId) -> Option<String> {
    let got = client
        .sessions()
        .get(params(json!({ "session_id": session })))
        .await
        .expect("session.get");
    got.session.scratch_dir
}

async fn pending(client: &Client, session: &SessionId) -> Vec<Value> {
    client
        .permissions()
        .list(params(
            json!({ "session_id": session, "status": ["pending"] }),
        ))
        .await
        .expect("permission.list")
        .items
        .iter()
        .map(|a| serde_json::to_value(a).unwrap())
        .collect()
}

fn payloads<'a>(events: &'a [EventEnvelope], event_type: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|e| e.event_type == event_type)
        .map(|e| &e.payload)
        .collect()
}

/// Events up to the next parked tool call: through `permission.requested`
/// and on to the call's own `permission.evaluated`. The approval broker
/// commits `permission.requested` (with the approval row) before the tool
/// flow commits the `permission.evaluated` of a call that waits for approval
/// (`requires_approval: true`), so that event comes **after** the request.
async fn events_until_parked(sub: &mut SessionSubscription) -> Vec<EventEnvelope> {
    let mut events = events_until(sub, "permission.requested").await;
    events.extend(
        events_until_matching(sub, "the parked call's permission.evaluated", |e| {
            e.event_type == "permission.evaluated" && e.payload["requires_approval"] == true
        })
        .await,
    );
    events
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scratch_is_usable_without_prompts_and_the_project_still_asks() {
    let root = tempfile::tempdir().unwrap();
    // A plain directory: no git repository, no project files.
    let plain = tempfile::tempdir().unwrap();
    assert!(!plain.path().join(".git").exists());
    let scratch_root = CraftPaths::rooted(root.path()).scratch_root();

    // ---- 1. the path is known before anything exists ------------------------
    let idle_provider = mock().build().await.unwrap();
    let config = support::config(root.path(), &idle_provider.openai_base_url(), Vec::new());
    let daemon = start(root.path(), config).await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, plain.path(), "scratch").await;
    let other = scenario(&client, plain.path(), "neighbour").await;

    let dir = PathBuf::from(
        scratch_dir(&client, &s.session_id)
            .await
            .expect("the daemon reports a scratch directory"),
    );
    assert_eq!(dir, scratch_root.join(s.session_id.to_string()));
    assert!(dir.is_absolute());
    let other_dir = PathBuf::from(scratch_dir(&client, &other.session_id).await.unwrap());
    assert_ne!(dir, other_dir, "every session has its own directory");
    assert!(scratch_root.is_dir(), "the root is created at start");
    assert!(!dir.exists(), "session directories are created lazily");
    drop(client);
    stop(&daemon).await;

    // ---- 2. a restarted daemon runs the turn --------------------------------
    let script_path = dir.join("hello.sh");
    let result_path = dir.join("result.txt");
    let foreign = other_dir.join("theirs.txt");
    let provider = mock()
        .stream_tool_calls([ToolCall::new("call_write", "fs_write").arguments(json!({
            "path": script_path.to_str().unwrap(),
            "content": SCRIPT,
        }))])
        .stream_tool_calls([ToolCall::new("call_run", "shell_run").arguments(json!({
            "argv": ["sh", "hello.sh"],
            "cwd": dir.to_str().unwrap(),
        }))])
        .stream_tool_calls([ToolCall::new("call_read", "fs_read")
            .arguments(json!({ "path": result_path.to_str().unwrap() }))])
        .stream_tool_calls([ToolCall::new("call_project", "fs_write")
            .arguments(json!({ "path": "project.txt", "content": "from the agent\n" }))])
        .stream_tool_calls([ToolCall::new("call_foreign", "fs_write").arguments(json!({
            "path": foreign.to_str().unwrap(),
            "content": "not mine\n",
        }))])
        .stream_text("Done.")
        .build()
        .await
        .unwrap();
    let config = support::config(root.path(), &provider.openai_base_url(), Vec::new());
    let daemon = start(root.path(), config.clone()).await;
    let client = connect(daemon.socket_path()).await;
    assert_eq!(
        scratch_dir(&client, &s.session_id).await.as_deref(),
        dir.to_str(),
        "the path is stable across restarts"
    );

    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Write and run a helper script.").await;

    // Everything up to the project write happens without a prompt.
    let events = events_until_parked(&mut sub).await;
    let seen = types(&events);
    assert_eq!(
        seen.iter()
            .filter(|t| **t == "permission.requested")
            .count(),
        1,
        "{seen:?}"
    );
    assert_eq!(
        seen.iter()
            .filter(|t| **t == "tool.execution.completed")
            .count(),
        3,
        "write, run and read completed before any prompt: {seen:?}"
    );
    // The three scratch decisions are recorded with their policy source.
    let evaluated = payloads(&events, "permission.evaluated");
    let by_scratch: Vec<_> = evaluated
        .iter()
        .filter(|p| p["decision"]["reason"] == "Scratch")
        .collect();
    assert_eq!(by_scratch.len(), 3, "{evaluated:?}");
    for p in by_scratch {
        assert_eq!(p["decision"]["outcome"], "allowed", "{p}");
        assert_eq!(p["requires_approval"], false, "{p}");
    }
    // The project write was evaluated like any other: it asks.
    let last = evaluated.last().unwrap();
    assert_eq!(last["decision"]["outcome"], "approval_required", "{last}");
    assert_ne!(last["decision"]["reason"], "Scratch", "{last}");
    assert_eq!(last["requires_approval"], true, "{last}");

    // The script was written and really ran, in the scratch directory.
    assert_eq!(std::fs::read_to_string(&script_path).unwrap(), SCRIPT);
    assert_eq!(
        std::fs::read_to_string(&result_path).unwrap().trim(),
        "scratch-ran"
    );
    #[cfg(unix)]
    {
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&scratch_root), 0o700);
    }
    // Nothing leaked into the project.
    assert!(!plain.path().join("result.txt").exists());
    assert!(!plain.path().join("hello.sh").exists());

    // The model was told where the directory is and what it is for.
    let chats = chat_requests(&provider);
    let system = chats[0]["messages"][0].to_string();
    assert!(system.contains("Scratch directory"), "{system}");
    assert!(system.contains(dir.to_str().unwrap()), "{system}");
    assert!(system.contains("may be cleared"), "{system}");
    // ... and saw the script's output through the pre-approved read.
    support::assert_message(&chats[3], "tool", "scratch-ran");

    // ---- 3. the project write follows the normal rules ----------------------
    wait_for_status(&client, &s.session_id, "waiting_for_approval").await;
    assert!(!plain.path().join("project.txt").exists());
    let waiting = pending(&client, &s.session_id).await;
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert!(
        waiting[0].to_string().contains("project.txt"),
        "{waiting:?}"
    );
    client
        .permissions()
        .approve(params(json!({ "approval_id": waiting[0]["id"] })))
        .await
        .expect("permission.approve");

    // ---- 4. another session's scratch directory is not pre-approved ---------
    let events = events_until_parked(&mut sub).await;
    assert!(types(&events).contains(&"permission.approved"));
    assert_eq!(
        std::fs::read_to_string(plain.path().join("project.txt")).unwrap(),
        "from the agent\n"
    );
    let evaluated = payloads(&events, "permission.evaluated");
    let last = evaluated.last().expect("the foreign write was evaluated");
    assert_eq!(last["decision"]["outcome"], "approval_required", "{last}");
    assert_ne!(last["decision"]["reason"], "Scratch", "{last}");
    wait_for_status(&client, &s.session_id, "waiting_for_approval").await;
    let waiting = pending(&client, &s.session_id).await;
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    client
        .permissions()
        .reject(params(json!({ "approval_id": waiting[0]["id"] })))
        .await
        .expect("permission.reject");
    events_until(&mut sub, "turn.completed").await;
    assert!(!foreign.exists());
    assert!(
        !other_dir.exists(),
        "a session that never ran a turn has no directory"
    );
    wait_for_status(&client, &s.session_id, "completed").await;
    drop(sub);
    drop(client);
    stop(&daemon).await;

    // ---- 5. durable across a restart, removed with the session --------------
    let daemon = start(root.path(), config).await;
    let client = connect(daemon.socket_path()).await;
    assert_eq!(
        std::fs::read_to_string(&result_path).unwrap().trim(),
        "scratch-ran",
        "a restart must not lose the scratch directory"
    );
    assert_eq!(
        scratch_dir(&client, &s.session_id).await.as_deref(),
        dir.to_str()
    );

    client
        .sessions()
        .delete(params(
            json!({ "session_id": s.session_id, "confirm": true }),
        ))
        .await
        .expect("session.delete");
    assert!(!dir.exists(), "deleting the session removes its scratch");
    assert!(scratch_root.is_dir(), "the root stays");
    assert!(plain.path().join("project.txt").exists());
    drop(client);
    stop(&daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_disabled_scratch_reports_no_directory_and_creates_nothing() {
    let provider = mock().stream_text("Hello.").build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let plain = tempfile::tempdir().unwrap();
    let mut config = support::config(root.path(), &provider.openai_base_url(), Vec::new());
    config.scratch.enabled = false;
    let daemon = start(root.path(), config).await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, plain.path(), "no scratch").await;
    assert_eq!(scratch_dir(&client, &s.session_id).await, None);

    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Say hello.").await;
    events_until(&mut sub, "turn.completed").await;
    let system = chat_requests(&provider)[0]["messages"][0].to_string();
    assert!(!system.contains("Scratch directory"), "{system}");
    assert!(!CraftPaths::rooted(root.path()).scratch_root().exists());
    drop(sub);
    drop(client);
    stop(&daemon).await;
}
