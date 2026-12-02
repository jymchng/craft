//! End to end with real `craft-worker` processes (`execution.workers.mode =
//! "process"`, ADR 0018), driven only through the public protocol.
//!
//! These tests live in this crate because it owns the `craft-worker` binary
//! (`CARGO_BIN_EXE_craft-worker`); the daemon is embedded with
//! `craft_daemon::Daemon` exactly like the daemon's own e2e tests, whose
//! harness they share.
//!
//! * a turn runs in a worker process;
//! * `kill -9` of the worker during a side-effecting tool: the session needs
//!   intervention, the side effect happened once, nothing is re-run (AC-007);
//! * `kill -9` during a provider call (safe to repeat): the turn completes on
//!   the replacement worker;
//! * a stopped (zombie) worker that wakes up after its lease was taken over is
//!   fenced: the turn completes exactly once;
//! * daemon shutdown stops every worker process within the deadline;
//! * the default (in-process) configuration starts no worker process.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../../craft-daemon/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use craft_config::{CraftConfig, CraftPaths, PermissionPolicy, PermissionRuleConfig, WorkerMode};
use craft_provider_testing::server::emulation::{Reply, StreamOptions, ToolCall};
use serde_json::json;
use support::{
    connect, events_until, git_repo, mock, params, rule, scenario, start, start_turn, stop,
    subscribe, transcript, wait_for_status, within,
};

/// The process-mode tests each start a daemon plus worker processes with
/// tight liveness settings; run them one at a time so a loaded machine does
/// not starve their heartbeats.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Appends one line to `marker.txt`, records its pid, then blocks.
const BLOCK_SCRIPT: &str =
    "#!/bin/sh\necho started >> marker.txt\necho $$ > tool.pid\nexec sleep 600\n";

/// A daemon configuration with `count` worker processes and fast liveness
/// settings (heartbeat 2 s, lease 8 s, restart after 100 ms).
fn process_config(
    root: &Path,
    base_url: &str,
    rules: Vec<PermissionRuleConfig>,
    count: u32,
) -> CraftConfig {
    let mut config = support::config(root, base_url, rules);
    config.execution.workers.mode = WorkerMode::Process;
    config.execution.workers.count = count;
    config.execution.workers.capacity = 2;
    config.execution.workers.restart_backoff_ms = 100;
    config.execution.workers.reconnect_window_seconds = 2;
    config.execution.workers.binary = Some(PathBuf::from(env!("CARGO_BIN_EXE_craft-worker")));
    config.server.background.heartbeat_interval_seconds = 2;
    config.server.background.lease_ttl_seconds = 8;
    config.server.background.missed_heartbeat_threshold = 2;
    config
}

fn paths(root: &Path) -> CraftPaths {
    CraftPaths::rooted(root)
}

/// Pids of the live `craft-worker` processes serving the daemon at `root`
/// (found by their argv, which names the daemon's worker socket).
fn worker_pids(root: &Path) -> Vec<u32> {
    let socket = paths(root).runtime_dir().join("workers.sock");
    let socket = socket.to_string_lossy().into_owned();
    let mut pids = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let args: Vec<String> = cmdline
            .split(|b| *b == 0)
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect();
        let is_worker = args.first().is_some_and(|a| a.ends_with("craft-worker"));
        if is_worker && args.contains(&socket) && !is_zombie(pid) {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids
}

fn is_zombie(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|s| {
            s.rsplit_once(')')
                .map(|(_, rest)| rest.trim_start().starts_with('Z'))
        })
        .unwrap_or(true)
}

fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists() && !is_zombie(pid)
}

/// Wait until `n` worker processes run and return their pids.
async fn wait_workers(root: &Path, n: usize) -> Vec<u32> {
    within(&format!("{n} worker processes"), async {
        loop {
            let pids = worker_pids(root);
            if pids.len() == n {
                return pids;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
}

/// The pid of the worker process registered as `worker_id`, from the
/// "worker is serving" line of the worker logs.
fn pid_of_worker(root: &Path, worker_id: &str) -> Option<u32> {
    let dir = paths(root).log_dir();
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        for line in text.lines() {
            if line.contains("worker is serving") && line.contains(worker_id) {
                let pid = line.split("pid=").nth(1)?;
                let digits: String = pid.chars().take_while(char::is_ascii_digit).collect();
                return digits.parse().ok();
            }
        }
    }
    None
}

/// Every worker log (for failure messages).
fn worker_logs(root: &Path) -> String {
    let mut out = String::new();
    if let Ok(dir) = std::fs::read_dir(paths(root).log_dir()) {
        for entry in dir.flatten() {
            out.push_str(&format!("== {}\n", entry.path().display()));
            out.push_str(&std::fs::read_to_string(entry.path()).unwrap_or_default());
        }
    }
    out
}

fn signal(pid: u32, sig: &str) {
    let status = Command::new("kill")
        .arg(format!("-{sig}"))
        .arg(pid.to_string())
        .status()
        .expect("kill runs");
    assert!(status.success(), "kill -{sig} {pid} failed");
}

/// Kills the blocked tool process a killed worker left behind.
struct OrphanGuard(PathBuf);

impl Drop for OrphanGuard {
    fn drop(&mut self) {
        if let Ok(pid) = std::fs::read_to_string(&self.0) {
            let _ = Command::new("kill").arg("-KILL").arg(pid.trim()).status();
        }
    }
}

/// Resumes a stopped process if the test fails half-way.
struct ContGuard(u32);

impl Drop for ContGuard {
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .arg("-CONT")
            .arg(self.0.to_string())
            .status();
    }
}

fn marker_lines(repo: &Path) -> usize {
    std::fs::read_to_string(repo.join("marker.txt"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

fn assistant_texts(entries: &[serde_json::Value]) -> Vec<String> {
    entries
        .iter()
        .filter(|e| e.to_string().contains("assistant"))
        .map(ToString::to_string)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_turn_runs_in_a_worker_process() {
    let _serial = SERIAL.lock().await;
    let provider = mock()
        .stream_text("Hello from a worker process.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let config = process_config(root.path(), &provider.openai_base_url(), vec![], 1);
    let daemon = start(root.path(), config).await;
    let pids = wait_workers(root.path(), 1).await;
    // Minimal environment: only allow-listed names (the secret travels on
    // stdin, never in argv or the environment).
    let environ = std::fs::read(format!("/proc/{}/environ", pids[0])).unwrap_or_default();
    const ALLOWED: &[&str] = &[
        "PATH", "HOME", "USER", "LOGNAME", "LANG", "LC_ALL", "LC_CTYPE", "TZ", "TMPDIR",
    ];
    for var in environ.split(|b| *b == 0).filter(|v| !v.is_empty()) {
        let var = String::from_utf8_lossy(var);
        let name = var.split('=').next().unwrap_or_default();
        assert!(
            ALLOWED.contains(&name),
            "unexpected variable {name} in the worker environment"
        );
    }
    let cmdline = std::fs::read_to_string(format!("/proc/{}/cmdline", pids[0])).unwrap();
    assert!(cmdline.contains("--slot"), "{cmdline}");

    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "in-a-worker").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Say hello.").await;
    let history = events_until(&mut sub, "turn.completed").await;
    support::assert_ordered(&history);
    wait_for_status(&client, &s.session_id, "completed").await;
    let entries = transcript(&client, &s.session_id).await;
    assert!(
        entries
            .iter()
            .any(|e| e.to_string().contains("Hello from a worker process.")),
        "{entries:?}"
    );
    // The turn ran in the worker process: the daemon never built an
    // in-process worker, and the worker logged its registration.
    let worker_id = history
        .iter()
        .find(|e| e.event_type == "worker.assigned")
        .and_then(|e| e.payload["worker_id"].as_str().map(str::to_owned))
        .expect("the turn was assigned to a worker");
    assert_eq!(
        pid_of_worker(root.path(), &worker_id),
        Some(pids[0]),
        "{}",
        worker_logs(root.path())
    );

    drop(sub);
    within("close", client.close()).await;
    stop(&daemon).await;
    assert!(!alive(pids[0]), "the worker process outlived the daemon");
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kill_dash_nine_of_a_worker_during_a_side_effecting_tool_needs_intervention() {
    let _serial = SERIAL.lock().await;
    let provider = mock()
        .stream_tool_calls([ToolCall::new("call_block", "shell_run")
            .arguments(json!({ "argv": ["sh", "block.sh"] }))])
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("block.sh", BLOCK_SCRIPT)]);
    let _orphan = OrphanGuard(repo.path().join("tool.pid"));
    let config = process_config(
        root.path(),
        &provider.openai_base_url(),
        vec![rule("shell_run", PermissionPolicy::Ask)],
        1,
    );
    let daemon = start(root.path(), config).await;
    let first = wait_workers(root.path(), 1).await[0];

    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "worker-crash").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    let turn = start_turn(&client, &s.session_id, "Run the blocking script.").await;
    // The approval is requested by the worker's broker over the channel and
    // decided by a client of the daemon.
    events_until(&mut sub, "permission.requested").await;
    wait_for_status(&client, &s.session_id, "waiting_for_approval").await;
    let approval = client
        .permissions()
        .list(params(
            json!({ "session_id": s.session_id, "status": ["pending"] }),
        ))
        .await
        .unwrap()
        .items
        .remove(0);
    client
        .permissions()
        .approve(params(json!({ "approval_id": approval.id })))
        .await
        .expect("permission.approve");
    let started = tokio::time::timeout(support::WAIT, async {
        while marker_lines(repo.path()) == 0 || !repo.path().join("tool.pid").exists() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
    if started.is_err() {
        let mut sub = subscribe(&client, &s.session_id, 0).await;
        let seen = tokio::time::timeout(Duration::from_secs(3), events_until(&mut sub, "never"))
            .await
            .ok();
        panic!(
            "the tool did not start; events {seen:?}; worker logs:\n{}",
            worker_logs(root.path())
        );
    }
    events_until(&mut sub, "tool.execution.started").await;

    signal(first, "KILL");

    // AC-007: not completed, not re-run: a human must decide.
    wait_for_status(&client, &s.session_id, "interrupted").await;
    let turn_after = client
        .turns()
        .get(params(json!({ "turn_id": turn.turn.id })))
        .await
        .unwrap()
        .turn;
    assert_eq!(support::wire_name(&turn_after.status), "interrupted");
    let history = events_until(&mut sub, "turn.interrupted").await;
    let seen = support::types(&history);
    assert!(seen.contains(&"worker.lost"), "{seen:?}");
    assert!(!seen.contains(&"turn.completed"), "{seen:?}");
    let tools = client
        .tool_invocations()
        .list(params(json!({ "session_id": s.session_id })))
        .await
        .unwrap();
    let tools = serde_json::to_string(&tools).unwrap();
    assert!(tools.contains("recovery.requires_intervention"), "{tools}");

    // The pool replaced the worker; the replacement re-runs nothing.
    let replacement = wait_workers(root.path(), 1).await[0];
    assert_ne!(replacement, first);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(marker_lines(repo.path()), 1, "the side effect was repeated");
    assert_eq!(support::chat_requests(&provider).len(), 1);
    assert_eq!(
        support::session_status(&client, &s.session_id).await,
        "interrupted"
    );

    drop(sub);
    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kill_dash_nine_during_a_provider_call_completes_on_the_replacement_worker() {
    let _serial = SERIAL.lock().await;
    // The first answer streams for far longer than the test lets it.
    let slow = "This answer is never finished by the first worker. ".repeat(40);
    let provider = mock()
        .stream_reply_with(
            Reply::text(&slow),
            StreamOptions::new()
                .chunk_size(4)
                .event_delay(Duration::from_millis(100)),
        )
        .stream_text("Finished by the replacement worker.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let config = process_config(root.path(), &provider.openai_base_url(), vec![], 1);
    let daemon = start(root.path(), config).await;
    let first = wait_workers(root.path(), 1).await[0];

    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "provider-crash").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    let turn = start_turn(&client, &s.session_id, "Take your time.").await;
    events_until(&mut sub, "provider.first_token").await;

    signal(first, "KILL");

    let history = events_until(&mut sub, "turn.completed").await;
    let seen = support::types(&history);
    assert!(seen.contains(&"worker.lost"), "{seen:?}");
    let turn_after = client
        .turns()
        .get(params(json!({ "turn_id": turn.turn.id })))
        .await
        .unwrap()
        .turn;
    assert_eq!(support::wire_name(&turn_after.status), "completed");
    wait_for_status(&client, &s.session_id, "completed").await;
    let entries = transcript(&client, &s.session_id).await;
    assert!(
        entries.iter().any(|e| e
            .to_string()
            .contains("Finished by the replacement worker.")),
        "{entries:?}"
    );
    assert_eq!(support::chat_requests(&provider).len(), 2);
    let replacement = wait_workers(root.path(), 1).await[0];
    assert_ne!(replacement, first);

    drop(sub);
    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_worker_that_wakes_up_after_losing_its_lease_is_fenced() {
    let _serial = SERIAL.lock().await;
    let slow = "The stalled worker never gets to write this. ".repeat(40);
    let provider = mock()
        .stream_reply_with(
            Reply::text(&slow),
            StreamOptions::new()
                .chunk_size(4)
                .event_delay(Duration::from_millis(50)),
        )
        .stream_text("Written by the healthy worker.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let config = process_config(root.path(), &provider.openai_base_url(), vec![], 2);
    let daemon = start(root.path(), config).await;
    wait_workers(root.path(), 2).await;

    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "zombie").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    let turn = start_turn(&client, &s.session_id, "Take your time.").await;
    events_until(&mut sub, "provider.first_token").await;
    let runtimes = client
        .runtimes()
        .list(params(json!({ "session_id": s.session_id })))
        .await
        .unwrap();
    let worker_id = runtimes
        .items
        .iter()
        .find_map(|r| r.worker_id.as_ref().map(ToString::to_string))
        .expect("the runtime names its worker");
    let zombie = within("the busy worker's pid", async {
        loop {
            if let Some(pid) = pid_of_worker(root.path(), &worker_id) {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;

    // Freeze it: no heartbeats, the lease expires, the other worker resumes.
    signal(zombie, "STOP");
    let _cont = ContGuard(zombie);
    let history = events_until(&mut sub, "turn.completed").await;
    let seen = support::types(&history);
    assert!(seen.contains(&"worker.lost"), "{seen:?}");

    // Wake it up: its lease and generation are gone; whatever it still tries
    // to write is refused, so the turn stays completed exactly once.
    signal(zombie, "CONT");
    tokio::time::sleep(Duration::from_secs(3)).await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    let all = events_until(&mut sub, "turn.completed").await;
    let completions = all
        .iter()
        .filter(|e| e.event_type == "turn.completed")
        .count();
    assert_eq!(completions, 1);
    let turn_after = client
        .turns()
        .get(params(json!({ "turn_id": turn.turn.id })))
        .await
        .unwrap()
        .turn;
    assert_eq!(support::wire_name(&turn_after.status), "completed");
    let entries = transcript(&client, &s.session_id).await;
    let assistant = assistant_texts(&entries);
    assert!(
        assistant
            .iter()
            .any(|t| t.contains("Written by the healthy worker.")),
        "{assistant:?}"
    );
    assert!(
        !assistant
            .iter()
            .any(|t| t.contains("The stalled worker never gets to write this. The stalled worker never gets to write this. The stalled worker never gets to write this. The stalled worker never gets to write this.")),
        "the fenced worker completed its message: {assistant:?}"
    );

    drop(sub);
    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daemon_shutdown_stops_every_worker_process_within_the_deadline() {
    let _serial = SERIAL.lock().await;
    let slow = "Still streaming when the daemon stops. ".repeat(40);
    let provider = mock()
        .stream_reply_with(
            Reply::text(&slow),
            StreamOptions::new()
                .chunk_size(4)
                .event_delay(Duration::from_millis(50)),
        )
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let config = process_config(root.path(), &provider.openai_base_url(), vec![], 2);
    let daemon = start(root.path(), config).await;
    let pids = wait_workers(root.path(), 2).await;

    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "shutdown").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Take your time.").await;
    events_until(&mut sub, "provider.first_token").await;
    drop(sub);
    within("close", client.close()).await;

    let deadline = Duration::from_secs(15);
    let report = within("shutdown", daemon.shutdown(deadline)).await;
    assert!(report.clean, "{report:?}");
    assert!(report.elapsed < deadline, "{report:?}");
    let workers = report.workers.as_ref().expect("process mode");
    assert_eq!(workers.leaked_tasks, 0, "{workers:?}");
    assert_eq!(workers.exited + workers.killed, 2, "{workers:?}");
    for pid in pids {
        assert!(!alive(pid), "worker {pid} survived the daemon");
    }
    assert!(worker_pids(root.path()).is_empty());
    let socket = paths(root.path()).runtime_dir().join("workers.sock");
    assert!(!socket.exists(), "the worker socket was not removed");
    // The interrupted turn was parked for recovery, not completed.
    let supervisor = report.supervisor.as_ref().unwrap();
    assert!(
        supervisor.runtimes_marked_for_recovery >= 1,
        "{supervisor:?}"
    );
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_default_configuration_runs_turns_in_process() {
    let provider = mock().stream_text("In process.").build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let config = support::config(root.path(), &provider.openai_base_url(), vec![]);
    assert_eq!(config.execution.workers.mode, WorkerMode::InProcess);
    let daemon = start(root.path(), config).await;
    let socket = paths(root.path()).runtime_dir().join("workers.sock");
    assert!(!socket.exists(), "no worker socket in in-process mode");
    assert!(worker_pids(root.path()).is_empty());

    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "in-process").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Hi.").await;
    events_until(&mut sub, "turn.completed").await;
    drop(sub);
    within("close", client.close()).await;
    let report = within("shutdown", daemon.shutdown(Duration::from_secs(20))).await;
    assert!(report.clean, "{report:?}");
    assert!(report.workers.is_none());
    provider.shutdown().await;
}
