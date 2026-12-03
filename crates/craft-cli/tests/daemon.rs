//! Daemon management end to end: the real `craft` executable starts, inspects
//! and stops a fake daemon process that follows the daemon contract.
//!
//! The fake daemon is this test executable itself. `CRAFT_DAEMON_BIN` points
//! at a two-line shell wrapper that `exec`s it with `--exact
//! fake_daemon_entry` (so the pid `craft` spawned is the daemon's pid) and
//! hands over the flags it was given. Like the real daemon it:
//!
//! * accepts `--socket <path>` and serves the protocol there (the support
//!   fake server), in the foreground;
//! * holds an exclusive lock on `CraftPaths::lock_file()` for its lifetime;
//! * writes `CraftPaths::pid_file()` as one JSON object once it listens;
//! * removes the pid file and the socket on graceful shutdown
//!   (`system.shutdown` or SIGTERM).

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use craft_cli::daemon::pidfile::{self, PidFile, PidRecord};
use craft_cli::output::schema::{DaemonActionOutput, DaemonStatusOutput, Envelope};
use craft_config::CraftPaths;
use serde::de::DeserializeOwned;
use serde_json::json;

const MODE_ENV: &str = "FAKE_DAEMON_MODE";
const ARGS_ENV: &str = "FAKE_DAEMON_ARGS";

/// Not a test: the fake daemon's `main`, entered only when `FAKE_DAEMON_MODE`
/// is set (that is, when `craft daemon start` launched the wrapper).
#[test]
fn fake_daemon_entry() {
    let Ok(mode) = std::env::var(MODE_ENV) else {
        return;
    };
    let args = std::env::var(ARGS_ENV).unwrap_or_default();
    println!("fake daemon starting in mode {mode} with args: {args}");
    if mode == "exit" {
        println!("fatal: cannot open database");
        std::process::exit(3);
    }
    let words: Vec<&str> = args.split_whitespace().collect();
    let socket = words
        .iter()
        .position(|w| *w == "--socket")
        .and_then(|i| words.get(i + 1))
        .map(PathBuf::from)
        .expect("the CLI passes --socket");
    let paths = CraftPaths::detect().unwrap();

    // Single instance: the lock is held until the process ends. Like the
    // real daemon, its files are private whatever the umask.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(paths.lock_file())
        .unwrap();
    if lock.try_lock().is_err() {
        println!("fatal: another daemon holds the lock");
        std::process::exit(4);
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async move {
        use tokio::signal::unix::{SignalKind, signal};
        // Held until the process exits.
        let _lock = lock;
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
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
        let pid_file = paths.pid_file();
        write_private(
            &pid_file,
            &json!({
                "pid": std::process::id(),
                "started_at": chrono::Utc::now().to_rfc3339(),
                "exe": std::env::current_exe().unwrap(),
                "socket": socket,
                "version": "9.9.9-fake",
            })
            .to_string(),
        );
        println!("fake daemon ready");
        let graceful_exit = |why: &str| -> ! {
            println!("fake daemon: {why}");
            let _ = std::fs::remove_file(&pid_file);
            let _ = std::fs::remove_file(&socket);
            std::process::exit(0);
        };
        loop {
            tokio::select! {
                () = state.shutdown.notified() => {
                    // Let the response reach the client first.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    graceful_exit("graceful shutdown");
                }
                _ = term.recv() => {
                    if mode == "ignore_all" {
                        println!("fake daemon: ignoring SIGTERM");
                        continue;
                    }
                    graceful_exit("SIGTERM");
                }
            }
        }
    });
}

/// Writes a file the way the daemon writes its pid file: mode `0600`,
/// whatever the umask of the test process.
fn write_private(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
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
        let install = Self {
            dir: tempfile::tempdir().unwrap(),
            mode,
        };
        let wrapper = install.daemon_bin();
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\n{ARGS_ENV}=\"$*\" exec '{}' --exact fake_daemon_entry --nocapture\n",
                std::env::current_exe().unwrap().display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        install
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn daemon_bin(&self) -> PathBuf {
        self.root().join("craft-daemon")
    }

    fn paths(&self) -> CraftPaths {
        CraftPaths::rooted(self.root())
    }

    fn pid_file(&self) -> PathBuf {
        self.paths().pid_file()
    }

    fn socket(&self) -> PathBuf {
        self.paths().socket_path()
    }

    fn log_file(&self) -> PathBuf {
        self.paths().log_dir().join("daemon.log")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_craft"));
        for (key, _) in std::env::vars() {
            if key.starts_with("CRAFT_") || key == "NO_COLOR" {
                command.env_remove(key);
            }
        }
        let paths = self.paths();
        command
            .env("CRAFT_CONFIG_DIR", paths.config_dir())
            .env("CRAFT_DATA_DIR", paths.data_dir())
            .env("CRAFT_STATE_DIR", paths.state_dir())
            .env("CRAFT_RUNTIME_DIR", paths.runtime_dir())
            .env("CRAFT_DAEMON_BIN", self.daemon_bin())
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

    fn start(&self, extra: &[&str]) -> Run {
        let mut args = vec!["daemon", "start", "--json"];
        args.extend_from_slice(extra);
        self.craft(&args)
    }

    fn record(&self) -> PidRecord {
        match pidfile::read(&self.pid_file()) {
            PidFile::Present(record) => record,
            other => panic!("expected a pid file, found {other:?}"),
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.log_file()).unwrap_or_default()
    }
}

impl Drop for Install {
    fn drop(&mut self) {
        // Never leave a fake daemon behind, whatever the test did.
        if let PidFile::Present(record) = pidfile::read(&self.pid_file())
            && record.pid != std::process::id()
        {
            kill(record.pid, nix::sys::signal::Signal::SIGKILL);
        }
    }
}

fn kill(pid: u32, signal: nix::sys::signal::Signal) {
    let _ = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap()),
        signal,
    );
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

    // Start: detached, and only reported once system.health answers.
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
    assert_eq!(
        std::fs::metadata(install.root().join("run"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    // The pid file is the daemon's, not the CLI's: it carries what only the
    // daemon knows, and the reported pid comes from it.
    let record = install.record();
    assert_eq!(record.pid, pid);
    assert_eq!(record.version.as_deref(), Some("9.9.9-fake"));
    assert_eq!(
        record.socket.as_deref(),
        Some(install.socket().to_str().unwrap())
    );

    // The daemon was launched with the contract's flags, in the foreground of
    // its own process, with its output in the log file.
    let log = install.log();
    assert!(
        log.contains(&format!("args: --socket {}", install.socket().display())),
        "{log}"
    );
    assert!(log.contains("fake daemon ready"), "{log}");
    assert_eq!(
        std::fs::metadata(install.log_file())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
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

    // Logs.
    let logs = install.craft(&["daemon", "logs", "--lines", "50"]);
    assert_eq!(logs.code, 0, "{}", logs.stderr);
    assert!(logs.stdout.contains("fake daemon ready"), "{}", logs.stdout);
    let last = install.craft(&["daemon", "logs", "-n", "1"]);
    assert_eq!(last.stdout.lines().count(), 1);

    // Restart: a new process, the old one gone; extra arguments after `--`
    // and `--config` reach the daemon.
    let config = install.root().join("alt.toml");
    std::fs::write(&config, "config_version = 1\n").unwrap();
    let restarted = install.craft(&[
        "--config",
        config.to_str().unwrap(),
        "daemon",
        "restart",
        "--json",
        "--",
        "--log-level",
        "debug",
    ]);
    assert_eq!(restarted.code, 0, "{}", restarted.stderr);
    let new_pid = restarted.data::<DaemonActionOutput>().pid.unwrap();
    assert_ne!(new_pid, pid);
    wait_until("the old daemon to exit", || !alive(pid));
    assert!(alive(new_pid));
    let log = install.log();
    assert!(
        log.contains(&format!(
            "--socket {} --config {} --log-level debug",
            install.socket().display(),
            config.display()
        )),
        "{log}"
    );

    // Stop: graceful, over the protocol; the daemon removes its own files.
    let stop = install.craft(&["daemon", "stop", "--json"]);
    assert_eq!(stop.code, 0, "{}", stop.stderr);
    let action: DaemonActionOutput = stop.data();
    assert_eq!(action.result, "stopped");
    assert_eq!(action.stop_method.as_deref(), Some("graceful"));
    assert_eq!(action.pid, Some(new_pid));
    assert!(action.cleaned.is_empty(), "{:?}", action.cleaned);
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
    assert!(install.log().contains("fake daemon: SIGTERM"));
}

#[test]
fn sigkill_is_sent_only_with_force_and_the_leftovers_are_cleaned() {
    let install = Install::new("ignore_all");
    let started = install.start(&[]);
    assert_eq!(started.code, 0, "{}", started.stderr);
    let pid = started.data::<DaemonActionOutput>().pid.unwrap();

    let polite = install.craft(&["daemon", "stop", "--stop-timeout", "1"]);
    assert_eq!(polite.code, 8, "{}", polite.stderr);
    assert!(polite.stderr.contains("--force"), "{}", polite.stderr);
    assert!(alive(pid), "without --force the daemon is never killed");
    assert!(install.pid_file().exists(), "its files are left alone");

    let forced = install.craft(&["daemon", "stop", "--stop-timeout", "1", "--force", "--json"]);
    assert_eq!(forced.code, 0, "{}", forced.stderr);
    let action: DaemonActionOutput = forced.data();
    assert_eq!(action.stop_method.as_deref(), Some("sigkill"));
    assert!(!alive(pid));
    // A killed daemon cannot clean up; the CLI does, once the process is
    // dead and its lock is free.
    assert_eq!(action.cleaned.len(), 2, "{:?}", action.cleaned);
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
    assert!(!install.pid_file().exists());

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
    assert!(
        !install.pid_file().exists(),
        "the CLI never writes a pid file"
    );
}

#[test]
fn stale_files_of_a_dead_daemon_are_explained_and_cleaned_on_start() {
    let install = Install::new("ok");
    let started = install.start(&[]);
    assert_eq!(started.code, 0, "{}", started.stderr);
    let pid = started.data::<DaemonActionOutput>().pid.unwrap();

    // The daemon dies without cleaning up.
    kill(pid, nix::sys::signal::Signal::SIGKILL);
    wait_until("the daemon to die", || !alive(pid));
    assert!(install.pid_file().exists() && install.socket().exists());

    wait_until("the kernel to release the daemon lock", || {
        install
            .craft(&["daemon", "status", "--json"])
            .data::<DaemonStatusOutput>()
            .state
            == "stale"
    });
    let status = install.craft(&["daemon", "status", "--json"]);
    assert_eq!(status.code, 3);
    let status: DaemonStatusOutput = status.data();
    assert_eq!(status.pid, None);
    let notes = status.notes.join("\n");
    assert!(
        notes.contains(&format!("process {pid} is no longer running")),
        "{notes}"
    );
    assert!(notes.contains("nothing is listening"), "{notes}");
    assert!(
        install.pid_file().exists(),
        "status is read-only: it cleans nothing"
    );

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
    // A pid file written long ago that names a live process (this test):
    // the process started after the record, so the pid was reused.
    let me = std::process::id();
    write_private(
        &run_dir.join("craftd.pid"),
        &json!({
            "pid": me, "started_at": "2001-01-01T00:00:00Z",
            "exe": "/usr/bin/craft-daemon", "socket": install.socket(), "version": "0.0.1"
        })
        .to_string(),
    );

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
fn a_held_daemon_lock_protects_the_files_from_cleanup() {
    let install = Install::new("ok");
    let run_dir = support::private_dir(install.root(), "run");
    // Everything looks dead (stale pid file, dead socket), but a daemon
    // process holds the lock: it may be starting or shutting down.
    write_private(
        &run_dir.join("craftd.pid"),
        &json!({"pid": 4_000_000, "started_at": "2001-01-01T00:00:00Z"}).to_string(),
    );
    drop(std::os::unix::net::UnixListener::bind(install.socket()).unwrap());
    let daemon = std::fs::File::create(install.paths().lock_file()).unwrap();
    daemon.lock().unwrap();

    let status = install.craft(&["daemon", "status", "--json"]);
    assert_eq!(status.code, 3);
    let status: DaemonStatusOutput = status.data();
    assert_eq!(status.state, "starting");
    assert!(
        status.notes.join("\n").contains("holds"),
        "{:?}",
        status.notes
    );

    let start = install.start(&[]);
    assert_eq!(start.code, 6, "{}", start.stderr);
    assert!(start.stderr.contains("not answering"), "{}", start.stderr);
    assert!(
        install.pid_file().exists() && install.socket().exists(),
        "nothing is removed while the lock is held"
    );

    // Once the lock is free the same files are provably stale.
    drop(daemon);
    let stop = install.craft(&["daemon", "stop", "--json"]);
    assert_eq!(stop.code, 0, "{}", stop.stderr);
    assert_eq!(stop.data::<DaemonActionOutput>().cleaned.len(), 2);
    assert!(!install.pid_file().exists() && !install.socket().exists());
}

#[test]
fn foreground_mode_supervises_and_forwards_termination() {
    let install = Install::new("ok");
    let child = install
        .command(&["daemon", "start", "--foreground"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_until("the foreground daemon to answer", || {
        install.craft(&["daemon", "status"]).code == 0
    });
    let daemon_pid = install.record().pid;
    assert!(
        !install.log_file().exists(),
        "a foreground daemon logs to its terminal"
    );

    // What systemd does on stop: SIGTERM to `craft`, which forwards it.
    kill(child.id(), nix::sys::signal::Signal::SIGTERM);
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("fake daemon ready"),
        "output is streamed: {stdout}"
    );
    assert!(stdout.contains("fake daemon: SIGTERM"), "{stdout}");
    wait_until("the daemon to exit", || !alive(daemon_pid));
    assert!(
        !install.pid_file().exists(),
        "the daemon removed its pid file"
    );
}

#[test]
fn missing_daemon_executable_and_unsafe_runtime_dir_are_explained() {
    let install = Install::new("ok");
    // An explicit choice that does not exist is an error, never replaced by
    // another executable. (The lookup order itself is unit-tested: whether a
    // real `craft-daemon` sits next to `craft` depends on the build.)
    let wrong = install.craft(&["daemon", "start", "--daemon-bin", "/nonexistent/daemon"]);
    assert_eq!(wrong.code, 5, "{}", wrong.stderr);
    assert!(wrong.stderr.contains("--daemon-bin"), "{}", wrong.stderr);
    let mut command = install.command(&["daemon", "start"]);
    command.env("CRAFT_DAEMON_BIN", "/nonexistent/daemon");
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(5));
    assert!(String::from_utf8_lossy(&output.stderr).contains("CRAFT_DAEMON_BIN"));

    let run_dir = support::private_dir(install.root(), "run");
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

/// The reported failure: `XDG_RUNTIME_DIR` belongs to another user (here the
/// system temporary directory, which root owns; it is only looked at). The
/// CLI warns with the remedy, starts the daemon in `<TMPDIR>/craft-<uid>`,
/// and every later command finds it there.
#[test]
fn a_foreign_xdg_runtime_dir_falls_back_with_a_warning_and_clients_agree() {
    use std::os::unix::fs::MetadataExt;
    let foreign = std::env::temp_dir();
    let install = Install::new("ok");
    let probe = install.root().join("uid-probe");
    std::fs::write(&probe, "").unwrap();
    let uid = std::fs::metadata(&probe).unwrap().uid();
    let foreign_uid = std::fs::metadata(&foreign).unwrap().uid();
    if foreign_uid == uid {
        eprintln!("skipped: running as the owner of {}", foreign.display());
        return;
    }
    let tmp = install.root().join("tmp");
    std::fs::create_dir(&tmp).unwrap();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o1777)).unwrap();
    let run = tmp.join(format!("craft-{uid}"));
    let craft = |args: &[&str]| {
        let mut command = install.command(args);
        command
            .env_remove("CRAFT_RUNTIME_DIR")
            .env("XDG_RUNTIME_DIR", &foreign)
            .env("TMPDIR", &tmp);
        let output = command.output().unwrap();
        Run {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    };

    let started = craft(&["daemon", "start", "--json"]);
    assert_eq!(started.code, 0, "{}", started.stderr);
    let warning = started
        .stderr
        .lines()
        .find(|l| l.starts_with("warning: runtime directory"))
        .unwrap_or_else(|| panic!("no warning: {}", started.stderr));
    for part in [
        "(from XDG_RUNTIME_DIR) refused:",
        &format!("is owned by another user (owner {foreign_uid}:"),
        "CRAFT_RUNTIME_DIR",
        &format!("using '{}'", run.display()),
    ] {
        assert!(warning.contains(part), "missing {part:?} in {warning}");
    }
    let action: DaemonActionOutput = started.data();
    assert_eq!(action.socket, run.join("craft.sock").display().to_string());
    let mode = std::fs::metadata(&run).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode, 0o700);
    let record = match pidfile::read(&run.join("craftd.pid")) {
        PidFile::Present(record) => record,
        other => panic!("the daemon did not write its pid file there: {other:?}"),
    };

    // A client resolves the same directory without being told.
    let status = craft(&["daemon", "status", "--json"]);
    assert_eq!(status.code, 0, "{}", status.stderr);
    let status: DaemonStatusOutput = status.data();
    assert_eq!(status.state, "running");
    assert_eq!(status.pid, Some(record.pid));
    assert_eq!(status.runtime_dir, run.display().to_string());
    assert_eq!(status.runtime_dir_source, "temp-dir");
    assert!(
        status.notes.iter().any(|n| n.contains("refused")),
        "{:?}",
        status.notes
    );

    let stopped = craft(&["daemon", "stop", "--json"]);
    assert_eq!(stopped.code, 0, "{}", stopped.stderr);
    wait_until("the daemon to exit", || !alive(record.pid));
    assert!(!run.join("craftd.pid").exists() && !run.join("craft.sock").exists());
}

#[test]
fn install_dry_run_prints_the_unit_and_writes_nothing() {
    let install = Install::new("ok");
    let home = install.root().join("home");
    let service = |args: &[&str]| {
        let mut command = install.command(args);
        command.env("HOME", &home).env_remove("XDG_CONFIG_HOME");
        command.output().unwrap()
    };
    let output = service(&["daemon", "install", "--dry-run"]);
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
        assert_eq!(service(&["daemon", "install"]).status.code(), Some(0));
        assert!(
            std::fs::read_to_string(&unit)
                .unwrap()
                .contains("ExecStart=")
        );
        assert!(
            !install.pid_file().exists() && !install.socket().exists(),
            "install never starts anything"
        );

        // Idempotent, and never overwrites a definition that differs.
        let again = service(&["daemon", "install"]);
        assert_eq!(again.status.code(), Some(0));
        assert!(String::from_utf8_lossy(&again.stdout).contains("already up to date"));
        std::fs::write(&unit, "# edited by hand\n").unwrap();
        assert_eq!(service(&["daemon", "install"]).status.code(), Some(6));
        assert_eq!(
            std::fs::read_to_string(&unit).unwrap(),
            "# edited by hand\n"
        );

        assert_eq!(service(&["daemon", "uninstall"]).status.code(), Some(0));
        assert!(!unit.exists());
    }
}
