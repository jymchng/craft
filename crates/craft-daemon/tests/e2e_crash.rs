//! End to end with the real `craft-daemon` process: crash recovery and the
//! process lifecycle (AC-007, AC-008, AC-022; PRD 01 §7.4, §7.7).
//!
//! * `kill -9` while a side-effecting tool is running: the next daemon marks
//!   the session for intervention, completes nothing and re-runs nothing;
//! * `SIGTERM`: exit code 0, pid file and socket removed, lock released;
//! * a second daemon on the same directories exits with the documented code.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use craft_config::PermissionPolicy;
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::{Value, json};
use support::{
    connect, events_until, git_repo, mock, params, rule, scenario, start_turn, subscribe,
    wait_for_status, within,
};

/// Appends one line to `marker.txt`, records its pid, then blocks.
const BLOCK_SCRIPT: &str =
    "#!/bin/sh\necho started >> marker.txt\necho $$ > tool.pid\nexec sleep 600\n";

struct DaemonProcess {
    child: Child,
    root: PathBuf,
}

impl DaemonProcess {
    fn spawn(root: &Path, config: &Path) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_craft-daemon"))
            .arg("--config")
            .arg(config)
            .arg("--no-tcp")
            .arg("--log-file")
            .arg(root.join("daemon.log"))
            .env("CRAFT_CONFIG_DIR", root.join("config"))
            .env("CRAFT_DATA_DIR", root.join("data"))
            .env("CRAFT_STATE_DIR", root.join("state"))
            .env("CRAFT_RUNTIME_DIR", root.join("run"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the daemon binary starts");
        Self {
            child,
            root: root.to_path_buf(),
        }
    }

    fn socket(&self) -> PathBuf {
        self.root.join("run").join("craft.sock")
    }

    fn pid_file(&self) -> PathBuf {
        self.root.join("run").join("craftd.pid")
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Wait until the daemon wrote its pid file (it is listening then).
    async fn ready(&mut self) {
        let pid_file = self.pid_file();
        within("the daemon to write its pid file", async {
            loop {
                if let Ok(bytes) = std::fs::read(&pid_file)
                    && let Ok(info) = serde_json::from_slice::<Value>(&bytes)
                    && info["pid"] == json!(self.child.id())
                {
                    return;
                }
                if let Some(status) = self.child.try_wait().unwrap() {
                    panic!(
                        "the daemon exited early with {status}; log:\n{}",
                        std::fs::read_to_string(self.root.join("daemon.log")).unwrap_or_default()
                    );
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
    }

    fn signal(&self, signal: &str) {
        let status = Command::new("kill")
            .arg(format!("-{signal}"))
            .arg(self.pid().to_string())
            .status()
            .expect("kill runs");
        assert!(status.success(), "kill -{signal} failed");
    }

    /// Wait for the process to exit and return its exit code (`None`: killed
    /// by a signal).
    async fn exit_code(&mut self) -> Option<i32> {
        within("the daemon to exit", async {
            loop {
                if let Some(status) = self.child.try_wait().unwrap() {
                    return status.code();
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
    }
}

impl Drop for DaemonProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Kills the blocked tool process the crashed daemon left behind.
struct OrphanGuard(PathBuf);

impl Drop for OrphanGuard {
    fn drop(&mut self) {
        if let Ok(pid) = std::fs::read_to_string(&self.0) {
            let _ = Command::new("kill").arg("-KILL").arg(pid.trim()).status();
        }
    }
}

fn marker_lines(repo: &Path) -> usize {
    std::fs::read_to_string(repo.join("marker.txt"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kill_dash_nine_during_a_side_effecting_tool_needs_intervention_and_reruns_nothing() {
    let provider = mock()
        .stream_tool_calls([ToolCall::new("call_block", "shell_run")
            .arguments(json!({ "argv": ["sh", "block.sh"] }))])
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("block.sh", BLOCK_SCRIPT)]);
    let _orphan = OrphanGuard(repo.path().join("tool.pid"));
    let config = support::write_config(
        root.path(),
        &support::config(
            root.path(),
            &provider.openai_base_url(),
            vec![rule("shell_run", PermissionPolicy::Ask)],
        ),
    );

    // ---- first daemon: start the tool, then die without warning ------------
    let mut daemon = DaemonProcess::spawn(root.path(), &config);
    daemon.ready().await;
    let client = connect(&daemon.socket()).await;
    let s = scenario(&client, repo.path(), "crash").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    let turn = start_turn(&client, &s.session_id, "Run the blocking script.").await;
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
    // The side effect happened: the script wrote its marker and is blocking.
    within("the tool to start", async {
        while marker_lines(repo.path()) == 0 || !repo.path().join("tool.pid").exists() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
    assert_eq!(marker_lines(repo.path()), 1);
    let before = events_until(&mut sub, "tool.execution.started").await;
    let last_sequence_before = before.last().unwrap().sequence;

    daemon.signal("KILL");
    assert_eq!(
        daemon.exit_code().await,
        None,
        "kill -9 is not an exit code"
    );
    drop(sub);
    drop(client);
    // The crash left the lifecycle files behind.
    assert!(daemon.pid_file().exists());
    assert!(daemon.socket().exists());

    // ---- second daemon: recovery ------------------------------------------
    let mut daemon = DaemonProcess::spawn(root.path(), &config);
    daemon.ready().await;
    let client = connect(&daemon.socket()).await;

    // AC-008: the session and its history are there.
    let session = client
        .sessions()
        .get(params(json!({ "session_id": s.session_id })))
        .await
        .expect("the session survives the crash")
        .session;
    assert_eq!(session.id, s.session_id);
    // AC-007: not completed, not silently resumed: a human must look.
    wait_for_status(&client, &s.session_id, "interrupted").await;
    let turn_after = client
        .turns()
        .get(params(json!({ "turn_id": turn.turn.id })))
        .await
        .unwrap()
        .turn;
    assert_eq!(support::wire_name(&turn_after.status), "interrupted");

    let mut sub = subscribe(&client, &s.session_id, 0).await;
    let history = events_until(&mut sub, "turn.interrupted").await;
    support::assert_ordered(&history);
    assert_eq!(history.first().unwrap().sequence, 1);
    assert!(history.last().unwrap().sequence > last_sequence_before);
    let seen = support::types(&history);
    assert!(
        !seen.contains(&"turn.completed"),
        "a crashed turn must not be completed: {seen:?}"
    );
    // Recovery left its trace in the log: the session's status change and
    // the interrupted turn were appended by the new daemon.
    assert!(
        history
            .iter()
            .any(|e| e.sequence > last_sequence_before && e.event_type == "session.status.changed"),
        "{seen:?}"
    );

    // Why it stopped, and the pending state, are inspectable without
    // attaching (AC-024): the tool record carries the recovery code.
    let tools = client
        .tool_invocations()
        .list(params(json!({ "session_id": s.session_id })))
        .await
        .expect("tool_invocation.list");
    let tools = serde_json::to_string(&tools).unwrap();
    assert!(tools.contains("shell_run"), "{tools}");
    assert!(tools.contains("recovery.requires_intervention"), "{tools}");
    client
        .diagnostics()
        .session(params(json!({ "session_id": s.session_id })))
        .await
        .expect("diagnostics.session");

    // Nothing was re-run: the marker still has exactly one line, the model was
    // asked exactly once, and that stays true.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(marker_lines(repo.path()), 1, "the side effect was repeated");
    assert_eq!(support::chat_requests(&provider).len(), 1);
    assert_eq!(
        support::session_status(&client, &s.session_id).await,
        "interrupted"
    );

    // ---- SIGTERM: the documented clean exit --------------------------------
    drop(sub);
    within("close", client.close()).await;
    daemon.signal("TERM");
    assert_eq!(daemon.exit_code().await, Some(0), "SIGTERM must exit 0");
    assert!(!daemon.pid_file().exists(), "pid file must be removed");
    assert!(!daemon.socket().exists(), "socket must be removed");

    // The lock was released: the directories are usable again.
    let mut daemon = DaemonProcess::spawn(root.path(), &config);
    daemon.ready().await;
    daemon.signal("TERM");
    assert_eq!(daemon.exit_code().await, Some(0));
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_daemon_process_exits_with_the_already_running_code() {
    let provider = mock().build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let config = support::write_config(
        root.path(),
        &support::config(root.path(), &provider.openai_base_url(), vec![]),
    );
    let mut first = DaemonProcess::spawn(root.path(), &config);
    first.ready().await;

    let second = Command::new(env!("CARGO_BIN_EXE_craft-daemon"))
        .arg("--config")
        .arg(&config)
        .arg("--no-tcp")
        .env("CRAFT_CONFIG_DIR", root.path().join("config"))
        .env("CRAFT_DATA_DIR", root.path().join("data"))
        .env("CRAFT_STATE_DIR", root.path().join("state"))
        .env("CRAFT_RUNTIME_DIR", root.path().join("run"))
        .stdin(Stdio::null())
        .output()
        .expect("the daemon binary runs");
    assert_eq!(
        second.status.code(),
        Some(craft_daemon::ExitCode::AlreadyRunning as i32)
    );
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(stderr.contains("already running"), "{stderr}");

    // The first daemon is unaffected and still serves.
    assert!(first.pid_file().exists());
    let client = connect(&first.socket()).await;
    within("close", client.close()).await;

    // A second SIGTERM-free graceful stop over the protocol: `system.shutdown`.
    let client = connect(&first.socket()).await;
    let accepted = client
        .system()
        .shutdown(params(json!({})))
        .await
        .expect("system.shutdown");
    assert!(accepted.accepted);
    assert_eq!(
        first.exit_code().await,
        Some(0),
        "system.shutdown must exit 0"
    );
    assert!(!first.pid_file().exists());
    assert!(!first.socket().exists());
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn check_validates_the_configuration_without_starting() {
    let provider = mock().build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let good = support::write_config(
        root.path(),
        &support::config(
            root.path(),
            &provider.openai_base_url(),
            vec![rule("fs_read", PermissionPolicy::Allow)],
        ),
    );
    let run = |config: &Path| {
        Command::new(env!("CARGO_BIN_EXE_craft-daemon"))
            .arg("--config")
            .arg(config)
            .arg("--check")
            .env("CRAFT_CONFIG_DIR", root.path().join("config"))
            .env("CRAFT_DATA_DIR", root.path().join("data"))
            .env("CRAFT_STATE_DIR", root.path().join("state"))
            .env("CRAFT_RUNTIME_DIR", root.path().join("run"))
            .stdin(Stdio::null())
            .output()
            .expect("the daemon binary runs")
    };
    let ok = run(&good);
    assert_eq!(
        ok.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(String::from_utf8_lossy(&ok.stdout).contains("configuration ok"));
    // `--check` starts nothing: no runtime directory, lock, socket or database.
    assert!(!root.path().join("run").exists());
    assert!(!root.path().join("data").exists());

    let bad = root.path().join("bad.toml");
    std::fs::write(
        &bad,
        "[[permissions.rules]]\ncategory = \"teleportation\"\neffect = \"allow\"\n",
    )
    .unwrap();
    let failed = run(&bad);
    assert_eq!(failed.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(stderr.contains("permissions.rules[0].category"), "{stderr}");

    let missing = run(&root.path().join("does-not-exist.toml"));
    assert_eq!(missing.status.code(), Some(1));
    provider.shutdown().await;
}
