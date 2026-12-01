//! Daemon management end to end: the real `craft` executable starts, inspects
//! and stops a fake daemon process.
//!
//! The fake daemon is this test executable itself, re-executed with
//! `--exact fake_daemon_entry` (passed after `--` to `craft daemon start`) and
//! `FAKE_DAEMON_MODE` set: it serves the support fake server on the socket
//! named by `CRAFT_SERVER__UNIX_SOCKET`, like the launch contract says.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use craft_cli::daemon::pidfile::{self, PidFile, PidRecord};
use craft_cli::output::schema::{DaemonActionOutput, DaemonStatusOutput, Envelope};
use serde::de::DeserializeOwned;

const MODE_ENV: &str = "FAKE_DAEMON_MODE";

/// Not a test: the fake daemon's `main`, entered only when `FAKE_DAEMON_MODE`
/// is set (that is, when `craft daemon start` launched this executable).
#[test]
fn fake_daemon_entry() {
    let Ok(mode) = std::env::var(MODE_ENV) else {
        return;
    };
    println!("fake daemon starting in mode {mode}");
    if mode == "exit" {
        println!("fatal: cannot open database");
        std::process::exit(3);
    }
    let socket = PathBuf::from(std::env::var("CRAFT_SERVER__UNIX_SOCKET").unwrap());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async move {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).unwrap();
        if mode == "never_ready" {
            term.recv().await;
            std::process::exit(0);
        }
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let state = support::ServerState::new(support::no_script());
        let ignore = mode == "ignore_shutdown" || mode == "ignore_all";
        state.ignore_shutdown.store(ignore, Ordering::SeqCst);
        tokio::spawn(support::serve(listener, std::sync::Arc::clone(&state)));
        println!("fake daemon ready");
        loop {
            tokio::select! {
                () = state.shutdown.notified() => {
                    println!("fake daemon: graceful shutdown");
                    // Let the response reach the client first.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let _ = std::fs::remove_file(&socket);
                    std::process::exit(0);
                }
                _ = term.recv() => {
                    if mode == "ignore_all" {
                        println!("fake daemon: ignoring SIGTERM");
                        continue;
                    }
                    println!("fake daemon: SIGTERM");
                    let _ = std::fs::remove_file(&socket);
                    std::process::exit(0);
                }
            }
        }
    });
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn data<T: DeserializeOwned>(&self) -> T {
        let envelope: Envelope<T> = serde_json::from_str(&self.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout does not match the schema ({e}): {} / {}",
                self.stdout, self.stderr
            )
        });
        envelope.data
    }
}

/// One isolated installation with a fake daemon behaviour.
struct Install {
    dir: tempfile::TempDir,
    mode: &'static str,
}

impl Install {
    fn new(mode: &'static str) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            mode,
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn pid_file(&self) -> PathBuf {
        self.root().join("run").join("craftd.pid")
    }

    fn socket(&self) -> PathBuf {
        self.root().join("run").join("craft.sock")
    }

    fn log_file(&self) -> PathBuf {
        self.root().join("state").join("logs").join("daemon.log")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_craft"));
        for (key, _) in std::env::vars() {
            if key.starts_with("CRAFT_") || key == "NO_COLOR" {
                command.env_remove(key);
            }
        }
        command
            .env("CRAFT_CONFIG_DIR", self.root().join("config"))
            .env("CRAFT_DATA_DIR", self.root().join("data"))
            .env("CRAFT_STATE_DIR", self.root().join("state"))
            .env("CRAFT_RUNTIME_DIR", self.root().join("run"))
            .env("CRAFT_DAEMON_BIN", std::env::current_exe().unwrap())
            .env(MODE_ENV, self.mode)
            .current_dir(self.root())
            .args(args)
            .stdin(Stdio::null());
        command
    }

    fn craft(&self, args: &[&str]) -> Run {
        let output = self.command(args).output().unwrap();
        Run {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    /// `craft daemon start` with the arguments that make this executable
    /// behave as the daemon.
    fn start(&self, extra: &[&str]) -> Run {
        let mut args = vec!["daemon", "start", "--json"];
        args.extend_from_slice(extra);
        args.extend_from_slice(&["--", "--exact", "fake_daemon_entry", "--nocapture"]);
        self.craft(&args)
    }

    fn record(&self) -> PidRecord {
        match pidfile::read(&self.pid_file()) {
            PidFile::Present(record) => record,
            other => panic!("expected a pid file, found {other:?}"),
        }
    }
}

impl Drop for Install {
    fn drop(&mut self) {
        // Never leave a fake daemon behind, whatever the test did.
        if let PidFile::Present(record) = pidfile::read(&self.pid_file())
            && let Ok(pid) = i32::try_from(record.pid)
        {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    }
}

fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit(')')
            .next()
            .and_then(|rest| rest.split_whitespace().next())
            .is_some_and(|state| state != "Z" && state != "X")
    })
}

fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn start_status_logs_restart_stop_lifecycle() {
    let install = Install::new("ok");

    let stopped = install.craft(&["daemon", "status", "--json"]);
    assert_eq!(stopped.code, 3, "status of a stopped daemon exits 3");
    assert_eq!(stopped.data::<DaemonStatusOutput>().state, "stopped");
    assert!(stopped.stderr.contains("craft daemon start"));

    // Start: detached, recorded, and only reported once system.health answers.
    let started = install.start(&[]);
    assert_eq!(started.code, 0, "{}", started.stderr);
    let action: DaemonActionOutput = started.data();
    assert_eq!(
        (action.action.as_str(), action.result.as_str()),
        ("start", "started")
    );
    let pid = action.pid.unwrap();
    assert!(alive(pid));
    assert!(install.socket().exists(), "ready means the socket answers");

    let record = install.record();
    assert_eq!(record.pid, pid);
    assert!(
        record.start_token.is_some(),
        "the start token defeats pid reuse"
    );
    assert_eq!(
        record.exe,
        std::env::current_exe().unwrap().display().to_string()
    );
    assert!(!record.foreground);
    assert_eq!(
        std::fs::metadata(install.pid_file())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(install.root().join("run"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    // Status: through the protocol.
    let status = install.craft(&["daemon", "status", "--json"]);
    assert_eq!(status.code, 0, "{}", status.stderr);
    let status: DaemonStatusOutput = status.data();
    assert_eq!(status.state, "running");
    assert!(status.managed);
    assert_eq!(status.pid, Some(pid));
    assert_eq!(status.uptime_secs, Some(42));
    assert_eq!(status.server_version.as_deref(), Some("9.9.9-fake"));
    assert_eq!(status.active_sessions, Some(0));
    assert_eq!(status.health.as_deref(), Some("ok"));

    // Double start is refused and changes nothing.
    let again = install.start(&[]);
    assert_eq!(again.code, 6, "{}", again.stderr);
    assert!(again.stderr.contains("already running"), "{}", again.stderr);
    assert_eq!(install.record().pid, pid);
    assert!(alive(pid));

    // Logs: the daemon's output went to the log file.
    let logs = install.craft(&["daemon", "logs", "--lines", "50"]);
    assert_eq!(logs.code, 0, "{}", logs.stderr);
    assert!(logs.stdout.contains("fake daemon ready"), "{}", logs.stdout);
    let last = install.craft(&["daemon", "logs", "-n", "1"]);
    assert_eq!(last.stdout.lines().count(), 1);
    assert_eq!(
        std::fs::metadata(install.log_file())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    // Restart: a new process, the old one gone.
    let mut args = vec!["daemon", "restart", "--json"];
    args.extend_from_slice(&["--", "--exact", "fake_daemon_entry", "--nocapture"]);
    let restarted = install.craft(&args);
    assert_eq!(restarted.code, 0, "{}", restarted.stderr);
    let new_pid = restarted.data::<DaemonActionOutput>().pid.unwrap();
    assert_ne!(new_pid, pid);
    wait_until("the old daemon to exit", || !alive(pid));
    assert!(alive(new_pid));

    // Stop: graceful, over the protocol.
    let stop = install.craft(&["daemon", "stop", "--json"]);
    assert_eq!(stop.code, 0, "{}", stop.stderr);
    let action: DaemonActionOutput = stop.data();
    assert_eq!(action.result, "stopped");
    assert_eq!(action.stop_method.as_deref(), Some("graceful"));
    assert_eq!(action.pid, Some(new_pid));
    assert!(!alive(new_pid));
    assert!(!install.pid_file().exists() && !install.socket().exists());

    // Stopping again is not an error.
    let again = install.craft(&["daemon", "stop", "--json"]);
    assert_eq!(again.code, 0, "{}", again.stderr);
    assert_eq!(again.data::<DaemonActionOutput>().result, "not_running");
}

#[test]
fn stop_falls_back_to_sigterm_when_the_daemon_ignores_the_request() {
    let install = Install::new("ignore_shutdown");
    let started = install.start(&[]);
    assert_eq!(started.code, 0, "{}", started.stderr);
    let pid = started.data::<DaemonActionOutput>().pid.unwrap();

    let stop = install.craft(&["daemon", "stop", "--stop-timeout", "1", "--json"]);
    assert_eq!(stop.code, 0, "{}", stop.stderr);
    assert_eq!(
        stop.data::<DaemonActionOutput>().stop_method.as_deref(),
        Some("sigterm")
    );
    assert!(stop.stderr.contains("sending SIGTERM"), "{}", stop.stderr);
    assert!(!alive(pid));
    assert!(!install.pid_file().exists());
}

#[test]
fn sigkill_is_sent_only_with_force() {
    let install = Install::new("ignore_all");
    let started = install.start(&[]);
    assert_eq!(started.code, 0, "{}", started.stderr);
    let pid = started.data::<DaemonActionOutput>().pid.unwrap();

    let polite = install.craft(&["daemon", "stop", "--stop-timeout", "1"]);
    assert_eq!(polite.code, 8, "{}", polite.stderr);
    assert!(polite.stderr.contains("--force"), "{}", polite.stderr);
    assert!(alive(pid), "without --force the daemon is never killed");
    assert!(
        install.pid_file().exists(),
        "it is still the recorded daemon"
    );

    let forced = install.craft(&["daemon", "stop", "--stop-timeout", "1", "--force", "--json"]);
    assert_eq!(forced.code, 0, "{}", forced.stderr);
    assert_eq!(
        forced.data::<DaemonActionOutput>().stop_method.as_deref(),
        Some("sigkill")
    );
    assert!(!alive(pid));
    // A killed daemon cannot clean up: its socket is removed as stale.
    assert!(!install.socket().exists() && !install.pid_file().exists());
}

#[test]
fn start_reports_a_daemon_that_exits_or_never_becomes_ready() {
    let install = Install::new("exit");
    let failed = install.start(&[]);
    assert_eq!(failed.code, 1, "{}", failed.stderr);
    assert!(
        failed.stderr.contains("exited during startup"),
        "{}",
        failed.stderr
    );
    assert!(
        failed.stderr.contains("fatal: cannot open database"),
        "the log tail explains why: {}",
        failed.stderr
    );
    assert!(
        !install.pid_file().exists(),
        "a failed start leaves no pid file"
    );

    let install = Install::new("never_ready");
    let timed_out = install.start(&["--wait-timeout", "1"]);
    assert_eq!(timed_out.code, 8, "{}", timed_out.stderr);
    assert!(
        timed_out.stderr.contains("did not answer system.health"),
        "{}",
        timed_out.stderr
    );
    assert!(
        timed_out.stderr.contains("was stopped"),
        "{}",
        timed_out.stderr
    );
    assert!(!install.pid_file().exists());
}

#[test]
fn stale_files_of_a_dead_daemon_are_explained_and_cleaned_on_start() {
    let install = Install::new("ok");
    let started = install.start(&[]);
    assert_eq!(started.code, 0, "{}", started.stderr);
    let pid = started.data::<DaemonActionOutput>().pid.unwrap();

    // The daemon dies without cleaning up.
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap()),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    wait_until("the daemon to die", || !alive(pid));
    assert!(install.pid_file().exists() && install.socket().exists());

    let status = install.craft(&["daemon", "status", "--json"]);
    assert_eq!(status.code, 3);
    let status: DaemonStatusOutput = status.data();
    assert_eq!(status.state, "stale");
    assert_eq!(status.pid, None);
    let notes = status.notes.join("\n");
    assert!(
        notes.contains(&format!("process {pid} is no longer running")),
        "{notes}"
    );
    assert!(notes.contains("nothing is listening"), "{notes}");

    let restarted = install.start(&[]);
    assert_eq!(restarted.code, 0, "{}", restarted.stderr);
    let action: DaemonActionOutput = restarted.data();
    assert_eq!(action.cleaned.len(), 2, "{:?}", action.cleaned);
    assert!(action.cleaned[0].contains("removed stale"));
    assert_ne!(action.pid, Some(pid));
    assert_eq!(install.craft(&["daemon", "stop"]).code, 0);
}

#[test]
fn a_recycled_pid_is_never_mistaken_for_the_daemon() {
    let install = Install::new("ok");
    let run_dir = support::private_dir(install.root(), "run");
    // A pid file naming a live process (this test) with another start time:
    // exactly what pid reuse looks like.
    let me = std::process::id();
    let record = PidRecord {
        pid: me,
        start_token: Some("0".to_owned()),
        exe: "/usr/bin/craft-daemon".to_owned(),
        started_at: chrono::Utc::now(),
        socket: install.socket().display().to_string(),
        log_file: None,
        foreground: false,
    };
    pidfile::write_new(&run_dir.join("craftd.pid"), &record).unwrap();

    let status = install.craft(&["daemon", "status", "--json"]);
    let status: DaemonStatusOutput = status.data();
    assert_eq!(status.state, "stale");
    assert_eq!(status.pid, None);
    assert!(status.notes.join("\n").contains("another process"));

    // `stop --force` must not signal us; it only removes the stale record.
    let stop = install.craft(&["daemon", "stop", "--force", "--json"]);
    assert_eq!(stop.code, 0, "{}", stop.stderr);
    let action: DaemonActionOutput = stop.data();
    assert_eq!(action.result, "not_running");
    assert!(
        action.cleaned[0].contains("another process"),
        "{:?}",
        action.cleaned
    );
    assert!(alive(me), "the unrelated process was left alone");
    assert!(!install.pid_file().exists());
}

#[test]
fn foreground_mode_supervises_and_forwards_termination() {
    let install = Install::new("ok");
    let child = install
        .command(&[
            "daemon",
            "start",
            "--foreground",
            "--",
            "--exact",
            "fake_daemon_entry",
            "--nocapture",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_until("the foreground daemon to answer", || {
        install.craft(&["daemon", "status"]).code == 0
    });
    let record = install.record();
    assert!(record.foreground);
    assert!(
        record.log_file.is_none(),
        "a foreground daemon logs to its terminal"
    );
    let daemon_pid = record.pid;

    // What systemd does on stop: SIGTERM to `craft`, which forwards it.
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(i32::try_from(child.id()).unwrap()),
        nix::sys::signal::Signal::SIGTERM,
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("fake daemon ready"),
        "output is streamed: {stdout}"
    );
    assert!(stdout.contains("fake daemon: SIGTERM"), "{stdout}");
    wait_until("the daemon to exit", || !alive(daemon_pid));
    assert!(
        !install.pid_file().exists(),
        "the supervisor removes its pid file"
    );
}

#[test]
fn missing_daemon_executable_and_unsafe_runtime_dir_are_explained() {
    let install = Install::new("ok");
    let mut command = install.command(&["daemon", "start"]);
    command
        .env_remove("CRAFT_DAEMON_BIN")
        .env("PATH", install.root());
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(5));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("craft-daemon"), "{stderr}");
    assert!(stderr.contains("CRAFT_DAEMON_BIN"), "{stderr}");

    let wrong = install.craft(&["daemon", "start", "--daemon-bin", "/nonexistent/daemon"]);
    assert_eq!(wrong.code, 5, "{}", wrong.stderr);

    let run_dir = install.root().join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    std::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o777)).unwrap();
    let refused = install.start(&[]);
    assert_eq!(refused.code, 1, "{}", refused.stderr);
    assert!(
        refused.stderr.contains("runtime directory"),
        "{}",
        refused.stderr
    );
    assert!(refused.stderr.contains("chmod 700"), "{}", refused.stderr);
    assert!(!install.pid_file().exists(), "nothing was started");
}

#[test]
fn install_dry_run_prints_the_unit_and_writes_nothing() {
    let install = Install::new("ok");
    let home = install.root().join("home");
    let mut command = install.command(&["daemon", "install", "--dry-run"]);
    command.env("HOME", &home).env_remove("XDG_CONFIG_HOME");
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    if cfg!(target_os = "linux") {
        assert_eq!(output.status.code(), Some(0), "{stdout}");
        assert!(stdout.contains("[Service]"), "{stdout}");
        assert!(
            stdout.contains("\"daemon\" \"start\" \"--foreground\""),
            "{stdout}"
        );
        assert!(stdout.contains("dry run: nothing written"), "{stdout}");
        assert!(
            stdout.contains("systemctl --user enable --now craft.service"),
            "{stdout}"
        );
        assert!(!stdout.contains("sudo"));
    }
    assert!(!home.exists(), "--dry-run writes nothing");

    if cfg!(target_os = "linux") {
        let unit = home.join(".config/systemd/user/craft.service");
        let mut command = install.command(&["daemon", "install"]);
        command.env("HOME", &home).env_remove("XDG_CONFIG_HOME");
        assert_eq!(command.output().unwrap().status.code(), Some(0));
        assert!(
            std::fs::read_to_string(&unit)
                .unwrap()
                .contains("ExecStart=")
        );
        assert!(
            !install.pid_file().exists(),
            "install never starts anything"
        );

        // Idempotent, and never overwrites a definition that differs.
        let mut command = install.command(&["daemon", "install"]);
        command.env("HOME", &home).env_remove("XDG_CONFIG_HOME");
        let again = command.output().unwrap();
        assert_eq!(again.status.code(), Some(0));
        assert!(String::from_utf8_lossy(&again.stdout).contains("already up to date"));
        std::fs::write(&unit, "# edited by hand\n").unwrap();
        let mut command = install.command(&["daemon", "install"]);
        command.env("HOME", &home).env_remove("XDG_CONFIG_HOME");
        assert_eq!(command.output().unwrap().status.code(), Some(6));
        assert_eq!(
            std::fs::read_to_string(&unit).unwrap(),
            "# edited by hand\n"
        );

        let mut command = install.command(&["daemon", "uninstall"]);
        command.env("HOME", &home).env_remove("XDG_CONFIG_HOME");
        assert_eq!(command.output().unwrap().status.code(), Some(0));
        assert!(!unit.exists());
    }
}
