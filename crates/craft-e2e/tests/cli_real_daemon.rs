//! The real `craft` CLI against the real `craft-daemon` process.
//!
//! The daemon is started with `craft daemon start` (background, its own
//! process group, isolated directories) and stopped with `craft daemon stop`.
//! Every assertion is about a `craft` command's `--json` output or exit code.
//! The LLM is a scripted provider configured through the daemon's ordinary
//! `[[providers]]` configuration.
//!
//! Proves the CLI half of AC-024 (a running session's status, active turn,
//! runtime, child agents, pending approvals and recent events, inspected
//! without attaching), remote approval from a separate CLI process (AC-010),
//! and the daemon management contract (`daemon start|status|stop`).

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use craft_config::{PermissionPolicy, PermissionRuleConfig};
use craft_e2e::CraftHome;
use craft_e2e::provider::{ScriptedProvider, ToolCall, script};
use nix::sys::signal::Signal;
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(60);

fn rule(tool: &str, effect: PermissionPolicy) -> PermissionRuleConfig {
    PermissionRuleConfig {
        tool: Some(tool.to_owned()),
        effect,
        ..PermissionRuleConfig::default()
    }
}

/// A `craft` process whose stdout lines are delivered on a channel.
struct Streaming {
    child: std::process::Child,
    lines: mpsc::Receiver<String>,
    seen: Vec<Value>,
}

impl Streaming {
    fn start(home: &CraftHome, args: &[&str]) -> Self {
        let mut child = home.command(args).spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            lines,
            seen: Vec::new(),
        }
    }

    /// Reads lines until `done` accepts one (inclusive).
    fn until(&mut self, what: &str, mut done: impl FnMut(&Value) -> bool) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    let value: Value = serde_json::from_str(&line)
                        .unwrap_or_else(|e| panic!("not a JSON line ({e}): {line}"));
                    self.seen.push(value.clone());
                    if done(&value) {
                        return value;
                    }
                }
                Err(_) => panic!(
                    "timed out waiting for {what}; lines so far:\n{}",
                    self.seen
                        .iter()
                        .map(Value::to_string)
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
            }
        }
    }

    fn signal(&self, signal: Signal) {
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(i32::try_from(self.child.id()).unwrap()),
            signal,
        )
        .unwrap();
    }

    /// Waits for exit; returns the code and the remaining stdout lines.
    fn finish(mut self) -> (i32, Vec<Value>, String) {
        let mut stderr = self.child.stderr.take().unwrap();
        let deadline = Instant::now() + WAIT;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "the streaming command did not exit"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        let rest: Vec<Value> = self
            .lines
            .iter()
            .map(|line| serde_json::from_str(&line).unwrap())
            .collect();
        let mut err = String::new();
        let _ = std::io::Read::read_to_string(&mut stderr, &mut err);
        (status.code().unwrap_or(-1), rest, err)
    }
}

fn event_type(line: &Value) -> Option<&str> {
    (line["type"] == "event")
        .then(|| line["data"]["event_type"].as_str())
        .flatten()
}

fn final_text_of(events: &[Value]) -> String {
    events
        .iter()
        .filter(|l| event_type(l) == Some("item.completed"))
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_cli_manages_a_real_daemon_and_drives_a_session_end_to_end() {
    let provider = ScriptedProvider::start(
        script()
            .stream_text("Hello from the scripted model.")
            .stream_tool_calls([ToolCall::new("call_shell", "shell_run")
                .arguments(json!({ "argv": ["sh", "-c", "echo approved-and-ran > marker.txt"] }))])
            .stream_text("The command ran."),
    );
    let home = CraftHome::new();
    home.write_config(&home.provider_config(
        provider.base_url(),
        vec![
            rule("fs_read", PermissionPolicy::Allow),
            rule("shell_run", PermissionPolicy::Ask),
        ],
    ));

    // ----- no daemon yet ---------------------------------------------------------------------
    let version = home.json(&["version"]);
    assert_eq!(version["command"], "version");
    assert_eq!(version["data"]["client"]["name"], "craft");
    assert!(version["data"]["server"].is_null(), "{version:#}");

    let status = home.craft(&["--json", "daemon", "status"]);
    assert_eq!(status.code, 3, "status of a stopped daemon: {status:?}");
    assert_eq!(status.json()["data"]["state"], "stopped");

    // ----- start ------------------------------------------------------------------------------
    let started = home.start_daemon();
    assert_eq!(started["data"]["action"], "start");
    assert_eq!(started["data"]["result"], "started");
    let pid = started["data"]["pid"].as_i64().expect("a pid");
    assert_eq!(Some(pid), home.daemon_pid().map(i64::from));

    let again = home.craft(&["--json", "daemon", "start", "--", "--no-tcp"]);
    assert_eq!(again.code, 6, "a second start is a conflict: {again:?}");

    let status = home.json(&["daemon", "status"]);
    assert_eq!(status["data"]["state"], "running", "{status:#}");
    assert_eq!(status["data"]["managed"], true);
    assert_eq!(status["data"]["pid"], pid);

    let version = home.json(&["version"]);
    assert!(
        version["data"]["server"]["version"].is_string(),
        "{version:#}"
    );

    let doctor = home.craft(&["--json", "doctor"]);
    let doctor_doc = doctor.json();
    let checks = doctor_doc["data"]["checks"].as_array().unwrap();
    let check = |id: &str| {
        checks
            .iter()
            .find(|c| c["id"] == id)
            .unwrap_or_else(|| panic!("no doctor check {id}: {doctor_doc:#}"))["status"]
            .clone()
    };
    assert_eq!(check("daemon.connect"), "ok", "{doctor_doc:#}");
    assert_eq!(check("daemon.state"), "ok", "{doctor_doc:#}");
    assert_eq!(check("providers.mock"), "ok", "{doctor_doc:#}");
    let failed: Vec<&Value> = checks.iter().filter(|c| c["status"] == "fail").collect();
    assert!(failed.is_empty(), "doctor failures: {failed:#?}");
    assert_eq!(doctor.code, 0, "{}", doctor.stderr);

    // ----- a session and a turn that waits ----------------------------------------------------
    let (_, _, session) = home.scenario("cli-e2e");
    let send = home.craft(&[
        "--json",
        "session",
        "send",
        &session,
        "Say hello.",
        "--wait",
    ]);
    send.ok();
    let lines = send.ndjson();
    assert_eq!(lines[0]["type"], "started", "{lines:#?}");
    let last = lines.last().unwrap();
    assert_eq!(last["command"], "session.send");
    assert_eq!(last["data"]["completed"], true, "{last:#}");
    assert_eq!(last["data"]["turn"]["status"], "completed");
    assert!(
        final_text_of(&lines).contains("Hello from the scripted model."),
        "{lines:#?}"
    );

    // Replay of the whole history, without following: ends at `live`.
    let replay = home.craft(&["--json", "session", "attach", &session, "--after", "0"]);
    replay.ok();
    let replayed = replay.ndjson();
    assert_eq!(replayed[0]["type"], "attached", "{replayed:#?}");
    assert!(replayed.iter().any(|l| l["type"] == "live"));
    let sequences: Vec<u64> = replayed
        .iter()
        .filter(|l| l["type"] == "event")
        .filter_map(|l| l["data"]["sequence"].as_u64())
        .collect();
    assert!(sequences.windows(2).all(|w| w[0] < w[1]), "{sequences:?}");
    assert!(final_text_of(&replayed).contains("Hello from the scripted model."));
    let head = *sequences.last().unwrap();

    // ----- a follower, an approval decided by another process ---------------------------------
    let mut follower = Streaming::start(
        &home,
        &[
            "--json",
            "session",
            "attach",
            &session,
            "--follow",
            "--after",
            &head.to_string(),
        ],
    );
    follower.until("the attachment", |l| l["type"] == "attached");

    let sent = home.json(&["session", "send", &session, "Run the command."]);
    assert_eq!(sent["command"], "session.send");
    let turn_id = sent["data"]["turn"]["id"].as_str().unwrap().to_owned();
    assert!(sent["data"]["idempotency_key"].is_string());

    // The approval is durable and listed for every client. (The
    // `permission.requested` event itself is withheld from clients that do
    // not declare `interactive_approval`, as the CLI does not.)
    let approvals = wait_for_pending(&home, &session);
    let approval = &approvals[0];
    let approval_id = approval["id"].as_str().unwrap().to_owned();

    // AC-024 through the CLI: inspected while running, without attaching.
    let inspect = home.json(&["session", "inspect", &session]);
    let data = &inspect["data"];
    assert_eq!(data["session"]["id"], session.as_str());
    assert_eq!(
        data["session"]["status"], "waiting_for_approval",
        "{inspect:#}"
    );
    assert_eq!(data["current_turn"]["id"], turn_id.as_str(), "{inspect:#}");
    // A turn waiting for an approval is parked: its runtime is released
    // (and the session's runtime pointer cleared) once the supervisor has
    // settled it, so the runtime is either still shown or absent, never
    // unavailable. The turn names the runtime it ran on.
    assert!(
        data["runtime"].is_object() || data["runtime"].is_null(),
        "{inspect:#}"
    );
    assert!(
        data["current_turn"]["runtime_id"].is_string(),
        "{inspect:#}"
    );
    assert!(data["agents"].is_array(), "{inspect:#}");
    assert_eq!(data["pending_approvals"][0]["id"], approval_id.as_str());
    assert!(
        !data["recent_events"].as_array().unwrap().is_empty(),
        "{inspect:#}"
    );
    assert_eq!(
        data["unavailable"].as_array().map_or(0, Vec::len),
        0,
        "{inspect:#}"
    );

    let processes = home.json(&["process", "list", &session]);
    assert_eq!(processes["command"], "process.list");
    assert!(processes["data"]["items"].is_array(), "{processes:#}");

    let approved = home.json(&[
        "permission",
        "approve",
        &approval_id,
        "--reason",
        "e2e test",
    ]);
    assert_eq!(approved["command"], "permission.approve", "{approved:#}");

    follower.until("the turn's completion", |l| {
        event_type(l) == Some("turn.completed")
    });
    assert_eq!(
        std::fs::read_to_string(home.repo.join("marker.txt"))
            .unwrap()
            .trim(),
        "approved-and-ran"
    );
    let pending = home.json(&["permission", "list", "--session", &session]);
    assert!(
        pending["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["status"] != "pending"),
        "{pending:#}"
    );

    // Ctrl-C detaches the follower (exit 130) and never touches the session.
    follower.signal(Signal::SIGINT);
    let (code, rest, stderr) = follower.finish();
    assert_eq!(code, 130, "attach --follow after SIGINT: {stderr}");
    let detached = rest
        .iter()
        .find(|l| l["type"] == "detached")
        .unwrap_or_else(|| panic!("no `detached` line: {rest:#?}\n{stderr}"));
    assert_eq!(detached["data"]["interrupted"], true);
    let session_doc = home.json(&["session", "inspect", &session]);
    assert_eq!(
        session_doc["data"]["session"]["status"], "completed",
        "{session_doc:#}"
    );
    assert!(
        session_doc["data"]["current_turn"].is_null(),
        "{session_doc:#}"
    );

    // ----- stop --------------------------------------------------------------------------------
    let stopped = home.json(&["daemon", "stop"]);
    assert_eq!(stopped["data"]["result"], "stopped", "{stopped:#}");
    assert_eq!(stopped["data"]["stop_method"], "graceful");
    let status = home.craft(&["--json", "daemon", "status"]);
    assert_eq!(status.code, 3);
    assert_eq!(status.json()["data"]["state"], "stopped");
    assert!(!home.socket().exists());

    // The provider saw exactly the three model calls of the script.
    assert_eq!(provider.chat_requests().len(), 3);
}

fn wait_for_pending(home: &CraftHome, session: &str) -> Vec<Value> {
    let deadline = Instant::now() + WAIT;
    loop {
        let listed = home.json(&["permission", "list", "--session", session]);
        let pending: Vec<Value> = listed["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["status"] == "pending")
            .cloned()
            .collect();
        if !pending.is_empty() {
            return pending;
        }
        assert!(Instant::now() < deadline, "no pending approval: {listed:#}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn commands_without_a_daemon_say_how_to_start_one() {
    let home = CraftHome::new();
    let run = home.craft(&["--json", "session", "list"]);
    assert_eq!(run.code, 3, "{run:?}");
    let error = run.error();
    assert_eq!(error["code"], "connection");
    assert!(
        error["hint"]
            .as_str()
            .unwrap_or_default()
            .contains("craft daemon start"),
        "{error:#}"
    );
}
