//! `craft -p` and the launch flags end to end: the real `craft` executable
//! against the in-process fake daemon (`support`), which plays a scripted
//! turn through the public protocol (events, stream updates, approvals).
//!
//! The CLI's dependency rule forbids the real daemon here (even as a
//! dev-dependency), so the daemon side is scripted: every assertion is about
//! requests on the wire, output and exit codes. Every run is bounded by the
//! 60 s guard of `finish`, so a hang fails the test instead of blocking it.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use craft_protocol::error::ErrorKind;
use craft_protocol::jsonrpc::RpcError;
use serde_json::{Value, json};
use support::{FakeServer, SESSION, ServerState, approval, item, session, turn};
use tokio::io::AsyncWriteExt;

const TURN: &str = "trn_01JTURN";
const WORKSPACE: &str = "wks_01JWORK";
const PROJECT: &str = "prj_01JPROJ";
const APPROVAL: &str = "apr_01JAPPROVE";
const TOOL_EXECUTION: &str = "tex_01JTOOL";
const ANSWER: &str = "Hello from the fake model.";

/// What the fake daemon does once a turn starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Script {
    /// One model call, one answer, completed.
    Answer,
    /// Like `Answer`, with live text deltas before the final message.
    AnswerWithDeltas,
    /// A shell tool call that needs approval; approve completes the turn,
    /// reject only records the rejection (the CLI must cancel).
    NeedsApproval,
    /// Like `NeedsApproval`, but a rejection lets the model finish.
    NeedsApprovalThenFinish,
    /// A tool round, then a second model call (for `--max-turns 1`).
    ToolLoop,
    /// Starts and never finishes on its own.
    Hang,
    /// Fails with a provider error.
    Fails,
}

struct Shared {
    state: OnceLock<Arc<ServerState>>,
    script: Mutex<Script>,
    has_workspace: AtomicBool,
    has_session: AtomicBool,
    status: Mutex<String>,
}

impl Shared {
    fn state(&self) -> Arc<ServerState> {
        Arc::clone(self.state.get().expect("state is set after start"))
    }

    fn set_status(&self, status: &str) {
        *self.status.lock().unwrap() = status.to_owned();
    }
}

fn workspace_dto(dir: &Path) -> Value {
    json!({
        "schema_version": 1, "id": WORKSPACE, "project_id": PROJECT, "name": "demo",
        "kind": "local_directory", "working_directory": dir.to_str().unwrap(),
        "revision": 1, "created_at": "2026-12-01T09:00:00Z", "updated_at": "2026-12-01T09:00:00Z"
    })
}

fn project_dto() -> Value {
    json!({
        "schema_version": 1, "id": PROJECT, "name": "demo", "owner_id": "usr_local",
        "revision": 1, "created_at": "2026-12-01T09:00:00Z", "updated_at": "2026-12-01T09:00:00Z"
    })
}

fn session_dto() -> Value {
    let mut s = session(SESSION, "idle");
    s["project_id"] = json!(PROJECT);
    s["workspace_id"] = json!(WORKSPACE);
    s
}

fn item_dto(id: &str, kind: &str, payload: Value) -> Value {
    let mut i = item(id);
    i["kind"] = json!(kind);
    i["turn_id"] = json!(TURN);
    i["payload"] = payload;
    i
}

fn turn_with(status: &str) -> Value {
    let mut t = turn(TURN, status);
    if status == "failed" {
        t["error"] = json!({"kind": "provider_failure", "message": "the provider is down"});
    }
    t
}

fn invocation() -> Value {
    json!({"invocation": {"id": "pvi_01JCALL", "turn_id": TURN}})
}

fn approval_dto(status: &str) -> Value {
    let mut a = approval(APPROVAL, status);
    a["turn_id"] = json!(TURN);
    a["tool_execution_id"] = json!(TOOL_EXECUTION);
    a
}

fn push(state: &ServerState, event_type: &str, payload: Value) {
    state.push_event(event_type, Some(TURN), payload);
}

fn answer(shared: &Shared) {
    let state = shared.state();
    push(&state, "provider.invocation.started", invocation());
    push(&state, "provider.invocation.completed", invocation());
    push(
        &state,
        "item.completed",
        json!({"item": item_dto("itm_01JANSWER", "assistant_message", json!({"text": ANSWER, "model": "mock-model"}))}),
    );
    shared.set_status("completed");
    push(
        &state,
        "turn.completed",
        json!({"turn": turn_with("completed")}),
    );
}

fn tool_call(state: &ServerState) {
    push(
        state,
        "item.completed",
        json!({"item": item_dto("itm_01JCALL", "tool_call", json!({
            "tool_call_id": "call_1", "tool_name": "shell_run",
            "arguments": {"command": "ls"}, "tool_execution_id": TOOL_EXECUTION
        }))}),
    );
}

fn tool_result(state: &ServerState) {
    push(
        state,
        "item.completed",
        json!({"item": item_dto("itm_01JRESULT", "tool_result", json!({
            "tool_call_id": "call_1", "is_error": false, "output": "README.md\n", "truncated": false
        }))}),
    );
}

/// Plays the script after `turn.start` answered.
async fn play(shared: Arc<Shared>) {
    tokio::time::sleep(Duration::from_millis(50)).await;
    let state = shared.state();
    let script = *shared.script.lock().unwrap();
    push(
        &state,
        "turn.started",
        json!({"turn": turn_with("running")}),
    );
    match script {
        Script::Answer => answer(&shared),
        Script::AnswerWithDeltas => {
            push(&state, "provider.invocation.started", invocation());
            for (seq, (offset, delta)) in [(0, "Hello from "), (11, "the fake model.")]
                .into_iter()
                .enumerate()
            {
                tokio::time::sleep(Duration::from_millis(30)).await;
                state.push_stream(json!({
                    "kind": "item.delta", "turn_id": TURN, "item_id": "itm_01JANSWER",
                    "stream_seq": seq + 1, "base_sequence": 2,
                    "occurred_at": "2026-12-01T10:00:00Z",
                    "payload": {"item_id": "itm_01JANSWER", "field": "text", "offset": offset, "delta": delta}
                }));
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
            push(&state, "provider.invocation.completed", invocation());
            push(
                &state,
                "item.completed",
                json!({"item": item_dto("itm_01JANSWER", "assistant_message", json!({"text": ANSWER}))}),
            );
            shared.set_status("completed");
            push(
                &state,
                "turn.completed",
                json!({"turn": turn_with("completed")}),
            );
        }
        Script::NeedsApproval | Script::NeedsApprovalThenFinish => {
            push(&state, "provider.invocation.started", invocation());
            push(&state, "provider.invocation.completed", invocation());
            tool_call(&state);
            push(
                &state,
                "permission.requested",
                json!({"approval": approval_dto("pending")}),
            );
        }
        Script::ToolLoop => {
            push(&state, "provider.invocation.started", invocation());
            push(&state, "provider.invocation.completed", invocation());
            tool_call(&state);
            tool_result(&state);
            push(&state, "provider.invocation.started", invocation());
        }
        Script::Hang => {}
        Script::Fails => {
            push(&state, "provider.invocation.started", invocation());
            shared.set_status("failed");
            push(&state, "turn.failed", json!({"turn": turn_with("failed")}));
        }
    }
}

fn handler(shared: Arc<Shared>, dir: std::path::PathBuf) -> support::Handler {
    Arc::new(move |method, params| {
        let shared = Arc::clone(&shared);
        let reply = match method {
            "workspace.list" => {
                let items = if shared.has_workspace.load(Ordering::SeqCst) {
                    vec![workspace_dto(&dir)]
                } else {
                    vec![]
                };
                Ok(json!({"items": items}))
            }
            "workspace.get" => Ok(json!({"workspace": workspace_dto(&dir)})),
            "project.create" => Ok(json!({"project": project_dto()})),
            "workspace.create" => {
                shared.has_workspace.store(true, Ordering::SeqCst);
                Ok(json!({"workspace": workspace_dto(&dir)}))
            }
            "session.create" => {
                shared.has_session.store(true, Ordering::SeqCst);
                Ok(json!({"session": session_dto()}))
            }
            "session.list" => {
                let items = if shared.has_session.load(Ordering::SeqCst) {
                    vec![session_dto()]
                } else {
                    vec![]
                };
                Ok(json!({"items": items}))
            }
            "session.get" => {
                if params["session_id"] == SESSION {
                    Ok(json!({"session": session_dto()}))
                } else {
                    Err(RpcError::from_kind(
                        ErrorKind::NotFound,
                        "session not found",
                    ))
                }
            }
            "session.set_permission_mode" => {
                let mut s = session_dto();
                s["permission_mode"] = params["permission_mode"].clone();
                Ok(json!({"session": s}))
            }
            "session.update" => {
                let mut s = session_dto();
                s["configuration"] = params["configuration"].clone();
                s["revision"] = json!(8);
                Ok(json!({"session": s}))
            }
            "turn.start" => {
                shared.set_status("running");
                tokio::spawn(play(Arc::clone(&shared)));
                Ok(json!({"turn": turn_with("pending"), "input_item": item("itm_01JINPUT")}))
            }
            "turn.get" => {
                let mut t = turn_with(&shared.status.lock().unwrap());
                t["token_usage"] = json!({"input_tokens": 12, "output_tokens": 7});
                t["cost_usage"] = json!({"currency": "USD", "micros": 1500});
                Ok(json!({"turn": t}))
            }
            "turn.interrupt" | "turn.cancel" => {
                let status = if method == "turn.cancel" {
                    "cancelled"
                } else {
                    "interrupted"
                };
                shared.set_status(status);
                let state = shared.state();
                tokio::spawn(async move {
                    push(
                        &state,
                        &format!("turn.{status}"),
                        json!({"turn": turn_with(status)}),
                    );
                });
                Ok(json!({"turn": turn_with(status)}))
            }
            "permission.approve" | "permission.reject" => {
                let approved = method == "permission.approve";
                let decided = approval_dto(if approved { "approved" } else { "rejected" });
                let state = shared.state();
                let finish =
                    approved || *shared.script.lock().unwrap() == Script::NeedsApprovalThenFinish;
                let shared_task = Arc::clone(&shared);
                tokio::spawn(async move {
                    let kind = if approved {
                        "permission.approved"
                    } else {
                        "permission.rejected"
                    };
                    push(
                        &state,
                        kind,
                        json!({"approval": approval_dto(if approved { "approved" } else { "rejected" })}),
                    );
                    if finish {
                        if approved {
                            tool_result(&state);
                        }
                        answer(&shared_task);
                    }
                });
                Ok(json!({"approval": decided, "applied": true}))
            }
            _ => return None,
        };
        Some(reply)
    })
}

struct Daemon {
    server: FakeServer,
}

impl Daemon {
    async fn start(script: Script, has_workspace: bool, has_session: bool) -> Self {
        let shared = Arc::new(Shared {
            state: OnceLock::new(),
            script: Mutex::new(script),
            has_workspace: AtomicBool::new(has_workspace),
            has_session: AtomicBool::new(has_session),
            status: Mutex::new("pending".to_owned()),
        });
        // The CLI runs in the server's temp dir; the workspace records its
        // canonical path, like `craft -p` does.
        let inner: Arc<Mutex<Option<support::Handler>>> = Arc::new(Mutex::new(None));
        let forward = Arc::clone(&inner);
        let server = FakeServer::start(Arc::new(move |method, params| {
            let handler = forward.lock().unwrap().clone();
            handler.and_then(|h| h(method, params))
        }))
        .await;
        let dir = std::fs::canonicalize(server.dir.path()).unwrap();
        *inner.lock().unwrap() = Some(handler(Arc::clone(&shared), dir));
        let _ = shared.state.set(Arc::clone(&server.state));
        Self { server }
    }

    fn dir(&self) -> &Path {
        self.server.dir.path()
    }

    fn calls(&self, method: &str) -> Vec<support::Call> {
        self.server.state.calls_of(method)
    }
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("stdout is not one JSON document ({e}): {}", self.stdout))
    }

    fn lines(&self) -> Vec<Value> {
        self.stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
            .collect()
    }
}

fn craft(root: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_craft"));
    for (key, _) in std::env::vars() {
        if key.starts_with("CRAFT_") || key == "NO_COLOR" {
            command.env_remove(key);
        }
    }
    command
        .env("CRAFT_CONFIG_DIR", root.join("config"))
        .env("CRAFT_DATA_DIR", root.join("data"))
        .env("CRAFT_STATE_DIR", root.join("state"))
        .env("CRAFT_RUNTIME_DIR", root.join("run"))
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn finish(command: tokio::process::Command) -> Run {
    let mut command = command;
    let output = tokio::time::timeout(Duration::from_secs(60), command.output())
        .await
        .expect("craft did not finish in time (hang)")
        .unwrap();
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

async fn run(daemon: &Daemon, args: &[&str]) -> Run {
    let mut command = craft(daemon.dir());
    command
        .arg("--socket")
        .arg(&daemon.server.socket)
        .args(args);
    finish(command).await
}

async fn run_with_stdin(daemon: &Daemon, args: &[&str], stdin: &str) -> Run {
    let mut command = craft(daemon.dir());
    command
        .arg("--socket")
        .arg(&daemon.server.socket)
        .args(args)
        .stdin(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(stdin.as_bytes()).await.unwrap();
    drop(input);
    let output = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
        .await
        .expect("craft did not finish in time (hang)")
        .unwrap();
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// Replaces the values that differ between runs (timing, paths, version).
fn normalize(mut value: Value, dir: &Path) -> Value {
    if let Value::Object(map) = &mut value {
        if map.contains_key("duration_ms") {
            map.insert("duration_ms".into(), json!(0));
        }
        if map.contains_key("craft_version") {
            map.insert("craft_version".into(), json!("<version>"));
        }
        if let Some(Value::String(cwd)) = map.get("cwd")
            && Path::new(cwd) == std::fs::canonicalize(dir).unwrap()
        {
            map.insert("cwd".into(), json!("<cwd>"));
        }
    }
    value
}

// ----- output formats --------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn text_output_registers_the_directory_and_prints_only_the_answer() {
    let daemon = Daemon::start(Script::Answer, false, false).await;
    let out = run(&daemon, &["-p", "Say hello."]).await;
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout, format!("{ANSWER}\n"));
    assert!(out.stderr.contains("registered"), "{}", out.stderr);

    // The cwd became a workspace of its own project, then a session in it.
    let workspace = &daemon.calls("workspace.create")[0].params;
    let dir = std::fs::canonicalize(daemon.dir()).unwrap();
    assert_eq!(workspace["working_directory"], json!(dir.to_str().unwrap()));
    assert_eq!(workspace["project_id"], json!(PROJECT));
    assert_eq!(workspace["kind"], json!("local_directory"));
    let create = &daemon.calls("session.create")[0].params;
    assert_eq!(create["workspace_id"], json!(WORKSPACE));
    assert_eq!(create["project_id"], json!(PROJECT));
    assert_eq!(create["tags"], json!(["headless"]));

    // Subscribed before starting; the start carries an idempotency key.
    let methods = daemon.server.state.methods();
    let subscribe = methods
        .iter()
        .position(|m| m == "session.subscribe")
        .unwrap();
    let start = methods.iter().position(|m| m == "turn.start").unwrap();
    assert!(subscribe < start, "{methods:?}");
    let start = &daemon.calls("turn.start")[0];
    assert_eq!(start.params["input"]["text"], json!("Say hello."));
    assert!(
        start.meta["idempotency_key"].is_string(),
        "{:?}",
        start.meta
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn json_output_is_one_result_object() {
    let daemon = Daemon::start(Script::Answer, true, false).await;
    let out = run(&daemon, &["-p", "Say hello.", "--output-format", "json"]).await;
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(daemon.calls("workspace.create").is_empty());
    let golden = json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "schema_version": 1,
        "session_id": SESSION,
        "turn_id": TURN,
        "status": "completed",
        "result": ANSWER,
        "num_turns": 1,
        "duration_ms": 0,
        "usage": {"input_tokens": 12, "output_tokens": 7},
        "total_cost_usd": 0.0015,
        "cost": {"currency": "USD", "micros": 1500},
        "permission_denials": []
    });
    assert_eq!(normalize(out.json(), daemon.dir()), golden);
    assert_eq!(
        out.stdout.lines().count(),
        1,
        "one document: {}",
        out.stdout
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stream_json_is_a_stable_ndjson_event_stream() {
    let daemon = Daemon::start(Script::AnswerWithDeltas, true, false).await;
    let out = run(
        &daemon,
        &[
            "-p",
            "Say hello.",
            "--output-format",
            "stream-json",
            "--include-partial-messages",
        ],
    )
    .await;
    assert_eq!(out.code, 0, "{}", out.stderr);
    let lines: Vec<Value> = out
        .lines()
        .into_iter()
        .map(|l| normalize(l, daemon.dir()))
        .collect();
    let golden = vec![
        json!({"type": "system", "subtype": "init", "schema_version": 1,
               "craft_version": "<version>", "session_id": SESSION, "resumed": false,
               "workspace_id": WORKSPACE, "project_id": PROJECT, "cwd": "<cwd>",
               "model": "claude-sonnet", "provider": "anthropic",
               "permission_mode": "default", "allowed_tools": []}),
        json!({"type": "user", "session_id": SESSION, "turn_id": TURN,
               "item_id": "itm_01JINPUT", "text": "Say hello."}),
        json!({"type": "system", "subtype": "status", "session_id": SESSION, "turn_id": TURN,
               "status": "running", "event_sequence": 1}),
        json!({"type": "stream_event", "event": "text_delta", "session_id": SESSION,
               "turn_id": TURN, "item_id": "itm_01JANSWER", "offset": 0, "text": "Hello from "}),
        json!({"type": "stream_event", "event": "text_delta", "session_id": SESSION,
               "turn_id": TURN, "item_id": "itm_01JANSWER", "offset": 11,
               "text": "the fake model."}),
        json!({"type": "assistant", "session_id": SESSION, "turn_id": TURN,
               "item_id": "itm_01JANSWER", "text": ANSWER, "event_sequence": 4}),
        json!({"type": "result", "subtype": "success", "is_error": false, "schema_version": 1,
               "session_id": SESSION, "turn_id": TURN, "status": "completed", "result": ANSWER,
               "num_turns": 1, "duration_ms": 0,
               "usage": {"input_tokens": 12, "output_tokens": 7},
               "total_cost_usd": 0.0015, "cost": {"currency": "USD", "micros": 1500},
               "permission_denials": []}),
    ];
    assert_eq!(lines, golden, "{}", out.stdout);
}

#[tokio::test(flavor = "multi_thread")]
async fn piped_stdin_is_the_prompt_or_precedes_it() {
    let daemon = Daemon::start(Script::Answer, true, false).await;
    let out = run_with_stdin(&daemon, &["-p"], "from stdin\n").await;
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout, format!("{ANSWER}\n"));
    let out = run_with_stdin(&daemon, &["-p", "explain"], "file contents\n").await;
    assert_eq!(out.code, 0, "{}", out.stderr);
    let starts = daemon.calls("turn.start");
    assert_eq!(starts[0].params["input"]["text"], json!("from stdin\n"));
    assert_eq!(
        starts[1].params["input"]["text"],
        json!("file contents\n\nexplain")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stream_json_input_runs_one_turn_per_message() {
    let daemon = Daemon::start(Script::Answer, true, false).await;
    let input = concat!(
        r#"{"type":"user","message":{"role":"user","content":"first"}}"#,
        "\n\n",
        r#"{"type":"user","message":{"content":[{"type":"text","text":"second"}]}}"#,
        "\n"
    );
    let out = run_with_stdin(
        &daemon,
        &[
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
        ],
        input,
    )
    .await;
    assert_eq!(out.code, 0, "{}", out.stderr);
    let texts: Vec<Value> = daemon
        .calls("turn.start")
        .iter()
        .map(|c| c.params["input"]["text"].clone())
        .collect();
    assert_eq!(texts, vec![json!("first"), json!("second")]);
    let results = out
        .lines()
        .into_iter()
        .filter(|l| l["type"] == "result")
        .count();
    assert_eq!(results, 2, "{}", out.stdout);
    assert_eq!(
        daemon.calls("session.create").len(),
        1,
        "one session for the run"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn usage_errors_happen_before_anything_is_created() {
    let daemon = Daemon::start(Script::Answer, true, false).await;
    for args in [
        &["-p"][..],
        &["-p", "x", "--include-partial-messages"],
        &["-p", "x", "--max-turns", "0"],
        &["-p", "--input-format", "stream-json"],
        &["-p", "x", "--allowedTools", "Bash(git:*)"],
        &["-p", "x", "--resume"],
        &["--output-format", "json"],
        &["--model", "m"],
        &["just a prompt"],
        &["-p", "x", "session", "list"],
    ] {
        let out = run(&daemon, args).await;
        assert_eq!(out.code, 2, "{args:?}: {}", out.stderr);
    }
    assert!(daemon.calls("session.create").is_empty());
    assert!(daemon.calls("turn.start").is_empty());
}

/// `--permission-mode plan` is enforced by the daemon: the session's mode is
/// set to `plan` before the turn and restored afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn plan_mode_is_set_on_the_session_for_the_run() {
    let daemon = Daemon::start(Script::Answer, true, false).await;
    let out = run(&daemon, &["-p", "x", "--permission-mode", "plan"]).await;
    assert_eq!(out.code, 0, "{}", out.stderr);
    let modes = daemon.calls("session.set_permission_mode");
    assert_eq!(modes.len(), 2, "set, then restore");
    assert_eq!(modes[0].params["permission_mode"], json!("plan"));
    assert_eq!(modes[0].params["session_id"], json!(SESSION));
    assert_eq!(modes[1].params["permission_mode"], json!("default"));
    assert_eq!(daemon.calls("turn.start").len(), 1);
}

// ----- sessions --------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn continue_picks_the_latest_session_of_the_workspace() {
    let daemon = Daemon::start(Script::Answer, true, true).await;
    let out = run(&daemon, &["-p", "-c", "and again"]).await;
    assert_eq!(out.code, 0, "{}", out.stderr);
    let list = &daemon.calls("session.list")[0].params;
    assert_eq!(list["filter"]["workspace_id"], json!(WORKSPACE));
    assert_eq!(list["filter"]["roots_only"], json!(true));
    assert_eq!(
        list["sort"],
        json!({"field": "last_activity", "direction": "desc"})
    );
    assert_eq!(list["limit"], json!(1));
    assert!(daemon.calls("session.create").is_empty());
    assert_eq!(
        daemon.calls("turn.start")[0].params["session_id"],
        json!(SESSION)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn continue_without_a_session_or_workspace_is_not_found() {
    let daemon = Daemon::start(Script::Answer, true, false).await;
    let out = run(&daemon, &["-p", "--continue", "x"]).await;
    assert_eq!(out.code, 5, "{}", out.stderr);
    assert!(
        out.stderr.contains("no session to continue"),
        "{}",
        out.stderr
    );
    let daemon = Daemon::start(Script::Answer, false, false).await;
    let out = run(&daemon, &["-p", "--continue", "x"]).await;
    assert_eq!(out.code, 5, "{}", out.stderr);
    assert!(
        out.stderr.contains("not a craft workspace"),
        "{}",
        out.stderr
    );
    assert!(
        daemon.calls("workspace.create").is_empty(),
        "--continue never creates"
    );
    // The TUI path resolves the same way before opening anything.
    let out = run(&daemon, &["--continue"]).await;
    assert_eq!(out.code, 5, "{}", out.stderr);
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_by_id_switches_the_model_and_runs_there() {
    let daemon = Daemon::start(Script::Answer, true, true).await;
    let out = run(
        &daemon,
        &[
            "-p",
            "--resume",
            SESSION,
            "--model",
            "other-model",
            "--disallowedTools",
            "Bash",
            "next step",
        ],
    )
    .await;
    assert_eq!(out.code, 0, "{}", out.stderr);
    let update = &daemon.calls("session.update")[0].params;
    assert_eq!(update["session_id"], json!(SESSION));
    assert_eq!(update["expected_revision"], json!(7));
    assert_eq!(update["configuration"]["model"], json!("other-model"));
    assert_eq!(update["configuration"]["provider"], json!("anthropic"));
    assert_eq!(
        update["configuration"]["tool_permissions"]["deny"],
        json!([
            "shell_run",
            "shell_bg_start",
            "shell_bg_logs",
            "shell_bg_stop"
        ])
    );
    assert!(daemon.calls("session.create").is_empty());
    assert_eq!(
        daemon.calls("turn.start")[0].params["session_id"],
        json!(SESSION)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_of_an_unknown_session_is_a_clear_not_found() {
    let daemon = Daemon::start(Script::Answer, true, true).await;
    let out = run(&daemon, &["-p", "-r", "ses_01JNOPE", "x"]).await;
    assert_eq!(out.code, 5, "{}", out.stderr);
    assert!(
        out.stderr.contains("no session ses_01JNOPE"),
        "{}",
        out.stderr
    );
    let out = run(&daemon, &["-p", "-r", "prj_1", "x"]).await;
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("not a session id"), "{}", out.stderr);
    // Without -p the TUI is never started for an unknown session.
    let out = run(&daemon, &["--resume", "ses_01JNOPE"]).await;
    assert_eq!(out.code, 5, "{}", out.stderr);
    assert!(daemon.calls("turn.start").is_empty());
}

// ----- approvals -------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_nobody_can_give_fails_fast_with_exit_11() {
    let daemon = Daemon::start(Script::NeedsApproval, true, false).await;
    let out = run(&daemon, &["-p", "list files", "--output-format", "json"]).await;
    assert_eq!(out.code, 11, "{}", out.stderr);
    let reject = &daemon.calls("permission.reject")[0].params;
    assert_eq!(reject["approval_id"], json!(APPROVAL));
    assert!(reject["comment"].as_str().unwrap().contains("headless"));
    assert!(daemon.calls("permission.approve").is_empty());
    let cancel = &daemon.calls("turn.cancel")[0].params;
    assert_eq!(cancel["turn_id"], json!(TURN));
    let result = out.json();
    assert_eq!(result["subtype"], json!("error_approval_required"));
    assert_eq!(result["is_error"], json!(true));
    assert_eq!(result["status"], json!("cancelled"));
    assert_eq!(
        result["permission_denials"],
        json!([{"approval_id": APPROVAL, "tool_name": "shell_run", "action": "run `cargo test`"}])
    );
    assert_eq!(result["error"]["kind"], json!("approval_required"));
}

#[tokio::test(flavor = "multi_thread")]
async fn allowed_tools_and_bypass_approve_through_the_protocol() {
    for args in [
        &["-p", "list files", "--allowedTools", "Bash,Read"][..],
        &["-p", "list files", "--permission-mode", "bypassPermissions"],
    ] {
        let daemon = Daemon::start(Script::NeedsApproval, true, false).await;
        let out = run(&daemon, args).await;
        assert_eq!(out.code, 0, "{args:?}: {}", out.stderr);
        assert_eq!(out.stdout, format!("{ANSWER}\n"));
        let approve = &daemon.calls("permission.approve")[0].params;
        assert_eq!(approve["approval_id"], json!(APPROVAL));
        assert_eq!(approve["scope"], json!("once"));
        assert!(approve["comment"].as_str().unwrap().starts_with("craft -p"));
        assert!(daemon.calls("turn.cancel").is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn dont_ask_declines_and_lets_the_turn_finish() {
    let daemon = Daemon::start(Script::NeedsApprovalThenFinish, true, false).await;
    let out = run(
        &daemon,
        &[
            "-p",
            "list files",
            "--permission-mode",
            "dontAsk",
            "--output-format",
            "stream-json",
        ],
    )
    .await;
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(daemon.calls("permission.reject").len(), 1);
    assert!(daemon.calls("turn.cancel").is_empty());
    let lines = out.lines();
    let decided = lines
        .iter()
        .find(|l| l["type"] == "permission" && l["subtype"] == "rejected")
        .expect("a rejected permission line");
    assert_eq!(decided["decided_by"], json!("craft -p"));
    assert_eq!(decided["tool_name"], json!("shell_run"));
    let result = lines.last().unwrap();
    assert_eq!(result["subtype"], json!("success"));
    assert_eq!(
        result["permission_denials"][0]["approval_id"],
        json!(APPROVAL)
    );
}

// ----- ending a turn ---------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn max_turns_interrupts_the_next_model_call() {
    let daemon = Daemon::start(Script::ToolLoop, true, false).await;
    let out = run(
        &daemon,
        &["-p", "loop", "--max-turns", "1", "--output-format", "json"],
    )
    .await;
    assert_eq!(out.code, 12, "{}", out.stderr);
    let interrupt = &daemon.calls("turn.interrupt")[0].params;
    assert!(
        interrupt["reason"]
            .as_str()
            .unwrap()
            .contains("--max-turns 1"),
        "{interrupt}"
    );
    let result = out.json();
    assert_eq!(result["subtype"], json!("error_max_turns"));
    assert_eq!(result["num_turns"], json!(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_turn_exits_10_with_the_daemon_error() {
    let daemon = Daemon::start(Script::Fails, true, false).await;
    let out = run(&daemon, &["-p", "x", "--output-format", "json"]).await;
    assert_eq!(out.code, 10, "{}", out.stderr);
    let result = out.json();
    assert_eq!(result["subtype"], json!("error_during_execution"));
    assert_eq!(
        result["error"],
        json!({"kind": "provider_failure", "message": "the provider is down"})
    );
    let out = run(&daemon, &["-p", "x"]).await;
    assert_eq!(out.code, 10);
    assert!(
        out.stdout.is_empty(),
        "text mode prints no answer on failure"
    );
    assert!(
        out.stderr.contains("the provider is down"),
        "{}",
        out.stderr
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_interrupts_the_turn_through_the_protocol() {
    let daemon = Daemon::start(Script::Hang, true, false).await;
    let mut command = craft(daemon.dir());
    command.arg("--socket").arg(&daemon.server.socket).args([
        "-p",
        "wait forever",
        "--output-format",
        "json",
    ]);
    let child = command.spawn().unwrap();
    daemon.server.state.wait_for("turn.start", 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let pid = nix::unistd::Pid::from_raw(i32::try_from(child.id().unwrap()).unwrap());
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGINT).unwrap();
    let output = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
        .await
        .expect("craft -p did not exit after SIGINT")
        .unwrap();
    assert_eq!(output.status.code(), Some(130));
    let interrupt = &daemon.calls("turn.interrupt")[0].params;
    assert_eq!(interrupt["turn_id"], json!(TURN));
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["subtype"], json!("interrupted"));
    assert_eq!(result["status"], json!("interrupted"));
}

// ----- daemon autostart ------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn without_a_daemon_print_mode_tries_to_start_one() {
    let root = tempfile::tempdir().unwrap();
    let mut command = craft(root.path());
    command
        .env("CRAFT_DAEMON_BIN", root.path().join("no-such-daemon"))
        .args(["-p", "hello"]);
    let out = finish(command).await;
    assert_ne!(out.code, 0);
    assert!(
        out.stderr.contains("starting the craft daemon"),
        "{}",
        out.stderr
    );

    let mut command = craft(root.path());
    command.args(["-p", "hello", "--no-autostart"]);
    let out = finish(command).await;
    assert_eq!(out.code, 3, "{}", out.stderr);
    assert!(!out.stderr.contains("starting the craft daemon"));
}

// ----- live endpoint ---------------------------------------------------------

/// A real daemon and a real model: `CRAFT_E2E_DAEMON_BIN` names a built
/// `craft-daemon` and `CRAFT_LIVE_OPENAI_BASE_URL` an OpenAI-compatible
/// endpoint (key in `CRAFT_LIVE_OPENAI_API_KEY`, model in
/// `CRAFT_LIVE_OPENAI_MODEL`). Run with `--ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a built craft-daemon and a live OpenAI-compatible endpoint"]
async fn live_print_mode_against_a_real_daemon() {
    let (Ok(daemon_bin), Ok(base_url)) = (
        std::env::var("CRAFT_E2E_DAEMON_BIN"),
        std::env::var("CRAFT_LIVE_OPENAI_BASE_URL"),
    ) else {
        eprintln!("skipped: set CRAFT_E2E_DAEMON_BIN and CRAFT_LIVE_OPENAI_BASE_URL");
        return;
    };
    let model = std::env::var("CRAFT_LIVE_OPENAI_MODEL").unwrap_or_else(|_| "gpt-4o-mini".into());
    let root = tempfile::tempdir().unwrap();
    let config_dir = root.path().join("config");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("config.toml"),
        format!(
            "[agent]\ndefault_provider = \"live\"\ndefault_model = \"{model}\"\n\n\
             [providers.live]\nkind = \"openai_compatible\"\nbase_url = \"{base_url}\"\n\
             api_key = {{ env = \"CRAFT_LIVE_OPENAI_API_KEY\" }}\n"
        ),
    )
    .unwrap();
    let mut command = craft(root.path());
    command
        .env("CRAFT_DAEMON_BIN", daemon_bin)
        .env(
            "CRAFT_LIVE_OPENAI_API_KEY",
            std::env::var("CRAFT_LIVE_OPENAI_API_KEY").unwrap_or_default(),
        )
        .args([
            "-p",
            "Reply with the single word: pong",
            "--output-format",
            "json",
        ]);
    let out = finish(command).await;
    let mut stop = craft(root.path());
    stop.args(["daemon", "stop"]);
    let _ = finish(stop).await;
    assert_eq!(out.code, 0, "{}\n{}", out.stdout, out.stderr);
    let result = out.json();
    assert_eq!(result["subtype"], json!("success"));
    assert!(
        result["result"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("pong"),
        "{result}"
    );
}
