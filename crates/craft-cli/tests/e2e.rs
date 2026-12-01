//! End-to-end: the real `craft` executable against an in-process fake
//! JSON-RPC server on a unix socket. Proves the CLI is a pure protocol
//! client: every assertion is about requests on the wire, output and exit
//! codes.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use craft_protocol::error::ErrorKind;
use craft_protocol::ids::CorrelationId;
use craft_protocol::jsonrpc::RpcError;
use serde_json::{Value, json};
use support::{FakeServer, GOOD_TOKEN, SESSION, approval, item, no_script, script, session, turn};
use tokio::io::{AsyncBufReadExt, BufReader};

const TURN: &str = "trn_01JTURN";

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

    fn ndjson(&self) -> Vec<Value> {
        self.stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
            .collect()
    }

    fn error(&self) -> Value {
        let line = self.stderr.lines().last().unwrap_or_default();
        serde_json::from_str::<Value>(line).unwrap_or_else(|e| {
            panic!(
                "stderr does not end in an error envelope ({e}): {}",
                self.stderr
            )
        })["error"]
            .clone()
    }
}

/// A `craft` command isolated from the developer's environment: its
/// directories live under `root`, and no `CRAFT_*` variable leaks in.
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

async fn finish(mut command: tokio::process::Command) -> Run {
    let output = tokio::time::timeout(Duration::from_secs(60), command.output())
        .await
        .expect("craft did not finish in time")
        .unwrap();
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

async fn run(server: &FakeServer, args: &[&str]) -> Run {
    let mut command = craft(server.dir.path());
    command.arg("--socket").arg(&server.socket).args(args);
    finish(command).await
}

fn not_found() -> RpcError {
    RpcError::from_kind(ErrorKind::NotFound, "no such session")
        .with_correlation_id(CorrelationId::new("cor-e2e-1").unwrap())
}

// ----- sessions -----------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn session_create_list_inspect() {
    let server = FakeServer::start(script(vec![
        (
            "session.create",
            Ok(json!({"session": session(SESSION, "created")})),
        ),
        (
            "session.list",
            Ok(json!({"items": [session(SESSION, "running")], "next_cursor": "c2"})),
        ),
        ("session.get", {
            let mut s = session(SESSION, "running");
            s["current_turn_id"] = json!(TURN);
            Ok(json!({"session": s}))
        }),
        ("turn.get", Ok(json!({"turn": turn(TURN, "running")}))),
        ("agent.list", Ok(json!({"items": []}))),
        (
            "permission.list",
            Ok(json!({"items": [approval("apr_01JAPR", "pending")]})),
        ),
        (
            "event.list",
            Ok(json!({"events": [support::event(104, "turn.started", Some(TURN), json!({}))]})),
        ),
    ]))
    .await;

    let created = run(
        &server,
        &[
            "session",
            "create",
            "--title",
            "Fix flaky test",
            "--mode",
            "background",
            "--tag",
            "ci",
            "--json",
        ],
    )
    .await;
    assert_eq!(created.code, 0, "{}", created.stderr);
    let doc = created.json();
    assert_eq!(doc["schema"], "craft.cli/v1");
    assert_eq!(doc["command"], "session.create");
    assert_eq!(doc["data"]["session"]["id"], SESSION);
    let sent = &server.state.calls_of("session.create")[0];
    assert_eq!(sent.params["title"], "Fix flaky test");
    assert_eq!(sent.params["execution_mode"], "background");
    assert_eq!(sent.params["tags"], json!(["ci"]));
    assert!(
        sent.meta["idempotency_key"].is_string(),
        "keyed methods carry an idempotency key: {:?}",
        sent.meta
    );

    let listed = run(
        &server,
        &["session", "list", "--status", "running", "--limit", "10"],
    )
    .await;
    assert_eq!(listed.code, 0, "{}", listed.stderr);
    assert!(listed.stdout.starts_with("ID "), "{}", listed.stdout);
    assert!(listed.stdout.contains(SESSION) && listed.stdout.contains("running"));
    assert!(
        listed
            .stdout
            .contains("more results: repeat with --cursor c2")
    );
    assert!(
        !listed.stdout.contains('\u{1b}'),
        "no colors when not a terminal"
    );
    let sent = &server.state.calls_of("session.list")[0];
    assert_eq!(sent.params["filter"]["status"], json!(["running"]));
    assert_eq!(sent.params["limit"], 10);

    // AC-024: status, active turn, runtime, agents, approvals and events
    // without attaching.
    let inspected = run(&server, &["session", "inspect", SESSION, "--json"]).await;
    assert_eq!(inspected.code, 0, "{}", inspected.stderr);
    let data = &inspected.json()["data"];
    assert_eq!(data["session"]["status"], "running");
    assert_eq!(data["current_turn"]["id"], TURN);
    assert_eq!(data["pending_approvals"][0]["id"], "apr_01JAPR");
    assert_eq!(data["recent_events"][0]["sequence"], 104);
    assert_eq!(data["unavailable"], json!([]));
    assert!(
        !server.state.methods().iter().any(|m| m == "session.attach"),
        "inspect must not attach"
    );

    let human = run(&server, &["session", "inspect", SESSION]).await;
    for section in [
        "active turn",
        "pending approvals",
        "recent events",
        "apr_01JAPR",
    ] {
        assert!(
            human.stdout.contains(section),
            "missing `{section}`: {}",
            human.stdout
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn session_interrupt_and_archive() {
    let server = FakeServer::start(script(vec![
        (
            "session.interrupt",
            Ok(json!({"session": session(SESSION, "interrupted"), "interrupted_turn_id": TURN})),
        ),
        (
            "session.archive",
            Ok(json!({"session": session(SESSION, "archived")})),
        ),
    ]))
    .await;

    let interrupted = run(
        &server,
        &["session", "interrupt", SESSION, "--reason", "wrong branch"],
    )
    .await;
    assert_eq!(interrupted.code, 0, "{}", interrupted.stderr);
    assert!(
        interrupted
            .stdout
            .contains(&format!("interrupted turn {TURN}"))
    );
    let sent = &server.state.calls_of("session.interrupt")[0];
    assert_eq!(
        sent.params,
        json!({"session_id": SESSION, "reason": "wrong branch"})
    );

    let archived = run(&server, &["session", "archive", SESSION, "--json"]).await;
    assert_eq!(archived.code, 0, "{}", archived.stderr);
    assert_eq!(archived.json()["data"]["session"]["status"], "archived");
}

#[tokio::test(flavor = "multi_thread")]
async fn attach_replays_history_as_ndjson_and_exits_at_the_live_marker() {
    let server = FakeServer::start(script(vec![(
        "session.attach",
        Ok(json!({
            "attachment": {
                "schema_version": 1, "id": "att_01JATT", "session_id": SESSION,
                "client_id": "cli_01JCLI", "access_level": "observer",
                "last_acknowledged_sequence": 0,
                "connected_at": "2026-12-01T10:00:00Z", "last_seen_at": "2026-12-01T10:00:00Z"
            },
            "session": session(SESSION, "running"),
            "head_sequence": 3
        })),
    )]))
    .await;
    server.state.seed_event(
        "turn.started",
        Some(TURN),
        json!({"turn": {"status": "running"}}),
    );
    server.state.seed_event(
        "item.delta",
        Some(TURN),
        json!({"delta": {"text": "hello"}}),
    );
    server
        .state
        .seed_event("turn.completed", Some(TURN), json!({}));

    let attached = run(&server, &["session", "attach", SESSION, "--json"]).await;
    assert_eq!(attached.code, 0, "{}", attached.stderr);
    let lines = attached.ndjson();
    let kinds: Vec<&str> = lines.iter().map(|l| l["type"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        ["attached", "event", "event", "event", "live", "detached"]
    );
    let sequences: Vec<u64> = lines[1..4]
        .iter()
        .map(|l| l["data"]["sequence"].as_u64().unwrap())
        .collect();
    assert_eq!(sequences, [1, 2, 3], "events arrive once and in order");
    assert_eq!(
        lines[5]["data"],
        json!({"last_sequence": 3, "interrupted": false})
    );
    assert_eq!(
        server.state.calls_of("session.subscribe")[0].params["after_sequence"],
        0
    );

    let partial = run(&server, &["session", "attach", SESSION, "--after", "2"]).await;
    assert_eq!(partial.code, 0, "{}", partial.stderr);
    assert!(partial.stdout.contains("attached to"));
    assert!(partial.stdout.contains("turn.completed"));
    assert!(!partial.stdout.contains("item.delta"), "{}", partial.stdout);
}

#[tokio::test(flavor = "multi_thread")]
async fn attach_follow_streams_live_and_ctrl_c_detaches_without_touching_the_session() {
    let server = FakeServer::start(script(vec![(
        "session.attach",
        Ok(json!({
            "attachment": {
                "schema_version": 1, "id": "att_01JATT", "session_id": SESSION,
                "client_id": "cli_01JCLI", "access_level": "observer",
                "last_acknowledged_sequence": 0,
                "connected_at": "2026-12-01T10:00:00Z", "last_seen_at": "2026-12-01T10:00:00Z"
            },
            "session": session(SESSION, "running"),
            "head_sequence": 1
        })),
    )]))
    .await;
    server
        .state
        .seed_event("turn.started", Some(TURN), json!({}));

    let mut command = craft(server.dir.path());
    command
        .arg("--socket")
        .arg(&server.socket)
        .args(["session", "attach", SESSION, "--follow", "--json"]);
    let mut child = command.spawn().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next = async || -> Value {
        let line = tokio::time::timeout(Duration::from_secs(20), lines.next_line())
            .await
            .expect("no output from attach")
            .unwrap()
            .expect("attach ended early");
        serde_json::from_str(&line).unwrap()
    };

    assert_eq!(next().await["type"], "attached");
    assert_eq!(
        next().await["type"],
        "live",
        "--follow starts at the head: no replay"
    );
    server.state.push_event(
        "item.delta",
        Some(TURN),
        json!({"delta": {"text": "streamed"}}),
    );
    let live = next().await;
    assert_eq!(live["type"], "event");
    assert_eq!(live["data"]["sequence"], 2);
    assert_eq!(live["data"]["payload"]["delta"]["text"], "streamed");

    let pid = nix::unistd::Pid::from_raw(i32::try_from(child.id().unwrap()).unwrap());
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGINT).unwrap();
    assert_eq!(next().await["type"], "detached");
    let status = tokio::time::timeout(Duration::from_secs(20), child.wait())
        .await
        .expect("attach did not exit after SIGINT")
        .unwrap();
    assert_eq!(status.code(), Some(130), "Ctrl-C exits with 130");

    let methods = server.state.methods();
    for forbidden in [
        "session.interrupt",
        "session.cancel",
        "session.terminate",
        "turn.interrupt",
        "turn.cancel",
        "system.shutdown",
    ] {
        assert!(
            !methods.iter().any(|m| m == forbidden),
            "detaching must not send {forbidden}: {methods:?}"
        );
    }
    assert!(
        methods.iter().any(|m| m == "session.unsubscribe"),
        "{methods:?}"
    );
    assert!(methods.iter().any(|m| m == "session.detach"), "{methods:?}");
}

// ----- turns ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn send_starts_a_turn_with_an_idempotency_key() {
    let server = FakeServer::start(script(vec![(
        "turn.start",
        Ok(json!({"turn": turn(TURN, "running"), "input_item": item("itm_01JUSER")})),
    )]))
    .await;

    let sent = run(
        &server,
        &["session", "send", SESSION, "please fix it", "--json"],
    )
    .await;
    assert_eq!(sent.code, 0, "{}", sent.stderr);
    let data = sent.json()["data"].clone();
    assert_eq!(data["turn"]["id"], TURN);
    assert_eq!(data["completed"], false);
    let call = &server.state.calls_of("turn.start")[0];
    assert_eq!(call.params["session_id"], SESSION);
    assert_eq!(call.params["input"]["text"], "please fix it");
    assert_eq!(
        call.meta["idempotency_key"], data["idempotency_key"],
        "the key that was sent is the key that is reported"
    );

    let keyed = run(
        &server,
        &[
            "turn",
            "start",
            SESSION,
            "again",
            "--idempotency-key",
            "my-key-1",
            "--queue",
        ],
    )
    .await;
    assert_eq!(keyed.code, 0, "{}", keyed.stderr);
    assert!(keyed.stdout.contains("my-key-1"), "{}", keyed.stdout);
    let call = &server.state.calls_of("turn.start")[1];
    assert_eq!(call.meta["idempotency_key"], "my-key-1");
    assert_eq!(call.params["queue_if_busy"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn send_wait_follows_the_turn_to_its_final_event() {
    let server = FakeServer::start(script(vec![
        (
            "turn.start",
            Ok(json!({"turn": turn(TURN, "running"), "input_item": item("itm_01JUSER")})),
        ),
        ("turn.get", Ok(json!({"turn": turn(TURN, "completed")}))),
    ]))
    .await;

    let mut command = craft(server.dir.path());
    command
        .arg("--socket")
        .arg(&server.socket)
        .args(["session", "send", SESSION, "go", "--wait", "--json"]);
    let child = tokio::spawn(finish(command));

    server.state.wait_for("turn.start", 1).await;
    let methods = server.state.methods();
    let subscribed = methods
        .iter()
        .position(|m| m == "session.subscribe")
        .unwrap();
    let started = methods.iter().position(|m| m == "turn.start").unwrap();
    assert!(
        subscribed < started,
        "subscribe before starting so no event is missed"
    );
    server
        .state
        .push_event("turn.started", Some(TURN), json!({}));
    server
        .state
        .push_event("turn.completed", Some("trn_OTHER"), json!({}));
    server
        .state
        .push_event("item.delta", Some(TURN), json!({"delta": {"text": "done"}}));
    server
        .state
        .push_event("turn.completed", Some(TURN), json!({}));

    let finished = child.await.unwrap();
    assert_eq!(finished.code, 0, "{}", finished.stderr);
    let lines = finished.ndjson();
    assert_eq!(lines[0]["type"], "started");
    let events: Vec<&str> = lines
        .iter()
        .filter(|l| l["type"] == "event")
        .map(|l| l["data"]["event_type"].as_str().unwrap())
        .collect();
    assert_eq!(
        events,
        [
            "turn.started",
            "turn.completed",
            "item.delta",
            "turn.completed"
        ],
        "another turn's final event does not end the wait"
    );
    let last = lines.last().unwrap();
    assert_eq!(last["command"], "session.send");
    assert_eq!(last["data"]["completed"], true);
    assert_eq!(last["data"]["turn"]["status"], "completed");
}

// ----- permissions, processes ------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn permission_approve_and_reject() {
    let decided = |status: &str| {
        let mut a = approval("apr_01JAPR", status);
        a["decision"] = json!({
            "decision": if status == "approved" { "approve" } else { "reject" },
            "scope": "session", "comment": "looks fine", "decided_at": "2026-12-01T10:01:00Z"
        });
        json!({"approval": a, "applied": true})
    };
    let server = FakeServer::start(script(vec![
        (
            "permission.list",
            Ok(json!({"items": [approval("apr_01JAPR", "pending")]})),
        ),
        ("permission.approve", Ok(decided("approved"))),
        ("permission.reject", Ok(decided("rejected"))),
    ]))
    .await;

    let listed = run(&server, &["permission", "list"]).await;
    assert_eq!(listed.code, 0, "{}", listed.stderr);
    assert!(listed.stdout.contains("apr_01JAPR") && listed.stdout.contains("cargo test"));
    assert_eq!(
        server.state.calls_of("permission.list")[0].params["status"],
        json!(["pending"])
    );

    let approved = run(
        &server,
        &[
            "permission",
            "approve",
            "apr_01JAPR",
            "--scope",
            "session",
            "--reason",
            "looks fine",
            "--json",
        ],
    )
    .await;
    assert_eq!(approved.code, 0, "{}", approved.stderr);
    assert_eq!(approved.json()["data"]["approval"]["status"], "approved");
    assert_eq!(
        server.state.calls_of("permission.approve")[0].params,
        json!({"approval_id": "apr_01JAPR", "scope": "session", "comment": "looks fine"})
    );

    let rejected = run(
        &server,
        &[
            "permission",
            "reject",
            "apr_01JAPR",
            "--reason",
            "too risky",
        ],
    )
    .await;
    assert_eq!(rejected.code, 0, "{}", rejected.stderr);
    assert!(rejected.stdout.contains("rejected"));
    assert_eq!(
        server.state.calls_of("permission.reject")[0].params,
        json!({"approval_id": "apr_01JAPR", "comment": "too risky"})
    );

    let bad_id = run(&server, &["permission", "approve", "ses_wrong_kind"]).await;
    assert_eq!(bad_id.code, 2, "a wrong id prefix is a usage error");
    assert_eq!(
        server.state.calls_of("permission.approve").len(),
        1,
        "nothing was sent"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn process_logs_pages_until_the_end() {
    let handler: support::Handler = std::sync::Arc::new(|method, params| {
        if method != "process.logs" {
            return None;
        }
        let page = match params["offset"].as_u64() {
            None | Some(0) => json!({
                "chunks": [{"offset": 0, "stream": "stdout", "text": "compiling\n"}],
                "next_offset": 10, "has_more": true, "status": "running"
            }),
            _ => json!({
                "chunks": [{"offset": 10, "stream": "stderr", "text": "done\n"}],
                "next_offset": 15, "has_more": false, "status": "exited"
            }),
        };
        Some(Ok(page))
    });
    let server = FakeServer::start(handler).await;

    let human = run(&server, &["process", "logs", "prc_01JPROC"]).await;
    assert_eq!(human.code, 0, "{}", human.stderr);
    assert_eq!(human.stdout, "compiling\ndone\n");
    assert_eq!(
        server.state.calls_of("process.logs")[1].params["offset"],
        10
    );

    let json_run = run(
        &server,
        &["process", "logs", "prc_01JPROC", "--follow", "--json"],
    )
    .await;
    assert_eq!(json_run.code, 0, "{}", json_run.stderr);
    let lines = json_run.ndjson();
    let kinds: Vec<&str> = lines.iter().map(|l| l["type"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        ["chunk", "chunk", "end"],
        "--follow ends when the process has exited"
    );
    assert_eq!(
        lines[2]["data"],
        json!({"next_offset": 15, "status": "exited"})
    );
}

// ----- failures and exit codes -----------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn unsupported_method_is_exit_7_with_a_clear_message() {
    let server = FakeServer::start(no_script()).await;
    let replay = run(
        &server,
        &["replay", "create", SESSION, "--execution", "exn_01JEXEC"],
    )
    .await;
    assert_eq!(replay.code, 7, "{}", replay.stderr);
    assert!(replay.stderr.contains("error:"), "{}", replay.stderr);
    assert!(replay.stderr.contains("replay.create"), "{}", replay.stderr);
    assert!(
        replay.stderr.contains("does not implement the method"),
        "{}",
        replay.stderr
    );
    assert!(replay.stdout.is_empty());

    let diagnostics = run(&server, &["diagnostics", "workers", "--json"]).await;
    assert_eq!(diagnostics.code, 7);
    let error = diagnostics.error();
    assert_eq!(error["code"], "unsupported");
    assert_eq!(error["exit_code"], 7);
    assert!(
        error["hint"]
            .as_str()
            .unwrap()
            .contains("craft doctor --local")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn server_errors_keep_their_kind_and_correlation_id() {
    let server = FakeServer::start(script(vec![
        ("session.get", Err(not_found())),
        (
            "session.resume",
            Err(RpcError::from_kind(
                ErrorKind::SessionConflict,
                "session is running",
            )),
        ),
    ]))
    .await;

    let missing = run(&server, &["session", "inspect", "ses_missing"]).await;
    assert_eq!(missing.code, 5);
    assert!(
        missing.stderr.contains("error: no such session"),
        "{}",
        missing.stderr
    );
    assert!(missing.stderr.contains("kind: not_found"));
    assert!(missing.stderr.contains("correlation id: cor-e2e-1"));
    assert!(missing.stderr.contains("hint:"));

    let missing_json = run(&server, &["session", "inspect", "ses_missing", "--json"]).await;
    assert_eq!(missing_json.code, 5);
    assert!(missing_json.stdout.is_empty(), "errors never go to stdout");
    assert_eq!(
        missing_json.error(),
        json!({
            "code": "not_found", "exit_code": 5, "message": "no such session",
            "kind": "not_found", "correlation_id": "cor-e2e-1",
            "hint": "check the id; list commands print valid ids"
        })
    );

    let conflict = run(&server, &["session", "resume", SESSION]).await;
    assert_eq!(conflict.code, 6, "{}", conflict.stderr);
    assert!(conflict.stderr.contains("kind: session_conflict"));
}

#[tokio::test(flavor = "multi_thread")]
async fn no_daemon_is_exit_3_with_the_exact_start_command() {
    let tmp = tempfile::tempdir().unwrap();
    let run_dir = support::private_dir(tmp.path(), "run");

    // No socket at all.
    let mut command = craft(tmp.path());
    command.args(["session", "list"]);
    let missing = finish(command).await;
    assert_eq!(missing.code, 3, "{}", missing.stderr);
    assert!(
        missing.stderr.contains("the daemon is not running"),
        "{}",
        missing.stderr
    );
    assert!(
        missing
            .stderr
            .contains("hint: start the daemon with: craft daemon start")
    );

    // A socket file nobody listens on: connection refused.
    let socket = run_dir.join("craft.sock");
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    let mut command = craft(tmp.path());
    command.args(["session", "list", "--json"]);
    let refused = finish(command).await;
    assert_eq!(refused.code, 3, "{}", refused.stderr);
    let error = refused.error();
    assert_eq!(error["code"], "connection");
    assert_eq!(error["hint"], "start the daemon with: craft daemon start");

    // `craft` with no command wants the TUI, and says how to get a daemon.
    let tui = finish(craft(tmp.path())).await;
    assert_eq!(tui.code, 3, "{}", tui.stderr);
    assert!(tui.stderr.contains("craft daemon start"), "{}", tui.stderr);

    // `craft version` still works: the client half needs no daemon.
    let mut command = craft(tmp.path());
    command.args(["version", "--json"]);
    let version = finish(command).await;
    assert_eq!(version.code, 0, "{}", version.stderr);
    let data = &version.json()["data"];
    assert_eq!(data["client"]["version"], env!("CARGO_PKG_VERSION"));
    assert!(data["server"].is_null());
    assert!(data["server_unreachable"].is_string());
}

#[tokio::test(flavor = "multi_thread")]
async fn version_reports_client_and_server() {
    let server = FakeServer::start(no_script()).await;
    let version = run(&server, &["version"]).await;
    assert_eq!(version.code, 0, "{}", version.stderr);
    assert!(version.stdout.contains(env!("CARGO_PKG_VERSION")));
    assert!(version.stdout.contains("9.9.9-fake"), "{}", version.stdout);
    let hello = &server.state.calls_of("client.hello")[0];
    assert_eq!(hello.params["client"]["client_type"], "cli");
    assert_eq!(hello.params["client"]["name"], "craft");
}

#[tokio::test(flavor = "multi_thread")]
async fn authentication_failures_are_exit_4_and_never_print_the_token() {
    let server = FakeServer::start(script(vec![("session.list", Ok(json!({"items": []})))])).await;

    // Local-owner authentication rejected by the server.
    server
        .state
        .reject_local_owner
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let rejected = run(&server, &["session", "list"]).await;
    assert_eq!(rejected.code, 4, "{}", rejected.stderr);
    assert!(
        rejected.stderr.contains("kind: authentication"),
        "{}",
        rejected.stderr
    );

    // A good token from a private file works, as an api_token credential.
    let token_file = server.dir.path().join("token");
    std::fs::write(&token_file, format!("{GOOD_TOKEN}\n")).unwrap();
    std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let ok = run(
        &server,
        &[
            "--token-file",
            token_file.to_str().unwrap(),
            "session",
            "list",
        ],
    )
    .await;
    assert_eq!(ok.code, 0, "{}", ok.stderr);
    let auth = server.state.calls_of("auth.authenticate");
    assert_eq!(
        auth.last().unwrap().params["credentials"]["type"],
        "api_token"
    );

    // A wrong token from the environment: exit 4, and the secret appears
    // nowhere, even at the most verbose log level and in JSON mode.
    let wrong = "wrong-token-value-1234567890";
    for extra in [&["--log-level", "trace"][..], &["--json"][..]] {
        let mut command = craft(server.dir.path());
        command
            .env("CRAFT_TOKEN", wrong)
            .arg("--socket")
            .arg(&server.socket)
            .args(extra)
            .args(["session", "list"]);
        let failed = finish(command).await;
        assert_eq!(failed.code, 4, "{}", failed.stderr);
        assert!(
            !failed.stderr.contains(wrong),
            "token leaked to stderr: {}",
            failed.stderr
        );
        assert!(!failed.stdout.contains(wrong), "token leaked to stdout");
    }

    // A token file readable by others is refused before any connection.
    std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let before = server.state.calls_of("client.hello").len();
    let refused = run(
        &server,
        &[
            "--token-file",
            token_file.to_str().unwrap(),
            "session",
            "list",
        ],
    )
    .await;
    assert_eq!(refused.code, 4);
    assert!(refused.stderr.contains("chmod 600"), "{}", refused.stderr);
    assert!(!refused.stderr.contains(GOOD_TOKEN));
    assert_eq!(
        server.state.calls_of("client.hello").len(),
        before,
        "no connection was made"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_socket_other_users_can_reach_is_refused() {
    let server = FakeServer::start(no_script()).await;
    let run_dir = server.socket.parent().unwrap();
    std::fs::set_permissions(run_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&server.socket, std::fs::Permissions::from_mode(0o666)).unwrap();
    let refused = run(&server, &["session", "list"]).await;
    assert_eq!(refused.code, 4, "{}", refused.stderr);
    assert!(
        refused.stderr.contains("untrusted socket"),
        "{}",
        refused.stderr
    );
    assert!(server.state.methods().is_empty(), "nothing was sent to it");
}

// ----- daemon status and doctor against a daemon that was not started by the CLI -----

#[tokio::test(flavor = "multi_thread")]
async fn daemon_status_and_doctor_see_an_unmanaged_daemon_through_the_protocol() {
    let server = FakeServer::start(script(vec![(
        "session.list",
        Ok(json!({"items": [session(SESSION, "running")]})),
    )]))
    .await;

    let status = run(&server, &["daemon", "status", "--json"]).await;
    assert_eq!(status.code, 0, "{}", status.stderr);
    let data = &status.json()["data"];
    assert_eq!(data["state"], "running");
    assert_eq!(data["managed"], false);
    assert!(data["pid"].is_null(), "no pid file, so no pid is claimed");
    assert_eq!(data["uptime_secs"], 42);
    assert_eq!(data["server_version"], "9.9.9-fake");
    assert_eq!(data["active_sessions"], 1);
    assert!(
        data["notes"][0]
            .as_str()
            .unwrap()
            .contains("no valid pid file identifies it")
    );

    let doctor = run(&server, &["doctor", "--json"]).await;
    let data = &doctor.json()["data"];
    let check = |id: &str| -> Value {
        data["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap_or_else(|| panic!("no check {id}: {data}"))
            .clone()
    };
    assert_eq!(check("daemon.state")["status"], "ok");
    assert_eq!(check("daemon.connect")["status"], "ok");
    assert_eq!(
        check("remote.diagnostics")["status"],
        "skip",
        "the fake has no diagnostics.run"
    );
    assert_eq!(doctor.code, i32::from(data["ok"] == false));
}
