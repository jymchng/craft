//! Start, stop and inspect the daemon process (PRD 7.7).
//!
//! Who owns which file in the runtime directory:
//!
//! | File | Written by | Meaning |
//! |---|---|---|
//! | `craft.sock` | daemon | its unix socket; removed on graceful shutdown |
//! | `craftd.pid` | daemon | [`PidRecord`], written once it listens; removed on graceful shutdown |
//! | `craftd.lock` | daemon | exclusive lock held for the daemon's whole lifetime |
//! | `craftd.ctl.lock` | CLI | [`ControlLock`] held while a start/stop is in progress |
//!
//! The CLI reads and validates; it never writes the pid file. It removes a
//! pid file or socket only after proving both that the recorded process is
//! dead (or is another process that reused the pid) **and** that the daemon
//! lock is free. Nothing is assumed from the home directory or the uid: the
//! runtime directory, the socket and the pid file are each checked (owner and
//! mode) before they are believed, and a pid is only signalled after it was
//! matched against the record again.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use craft_client::{ClientError, TransportError};
use craft_protocol::methods::SystemHealthResult;

use super::lock::{self, ControlLock, DaemonLock, LockError};
use super::pidfile::{self, Liveness, PidFile, PidRecord};
use super::process::{ProcessTable, Signal, SystemProcesses, send_signal};
use super::{DaemonFiles, logs};
use crate::connect;
use crate::error::{CliError, ExitCode};
use crate::ownership;

/// Name of the daemon executable looked up by default.
pub const DAEMON_BIN_NAME: &str = "craft-daemon";
/// Environment variable naming the daemon executable.
pub const DAEMON_BIN_ENV: &str = "CRAFT_DAEMON_BIN";

/// How long a foreground daemon that was asked to stop is given to exit.
const TERMINATE_GRACE: Duration = Duration::from_secs(45);
/// How long a daemon that never became ready is given to exit after SIGTERM.
const FAILED_START_GRACE: Duration = Duration::from_secs(5);
/// How long the daemon lock may stay held after its process was seen dead
/// (the kernel releases it when the last thread is gone).
const LOCK_RELEASE_GRACE: Duration = Duration::from_secs(3);

/// What the daemon is doing, as far as the files, the process table, the
/// daemon lock and the socket can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// A daemon answers `system.health` on the socket.
    Running,
    /// A daemon process exists (it holds the daemon lock, or the recorded
    /// process is alive, or something accepts on the socket) but nothing
    /// answers `system.health`.
    Starting,
    /// No daemon and no leftovers.
    Stopped,
    /// No daemon, but files of a dead one are left.
    Stale,
}

impl State {
    /// Stable name used in output.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Starting => "starting",
            Self::Stopped => "stopped",
            Self::Stale => "stale",
        }
    }
}

/// A leftover file and why it is stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleFile {
    /// The file.
    pub path: PathBuf,
    /// Why nothing uses it any more.
    pub reason: String,
}

/// The result of [`Manager::inspect`].
#[derive(Debug, Clone)]
pub struct Inspection {
    /// The overall state.
    pub state: State,
    /// The pid file's record, when present and valid.
    pub record: Option<PidRecord>,
    /// The daemon's pid, only when the record was matched against the live
    /// process (pid alive and not started after the record was written).
    pub pid: Option<u32>,
    /// The answer to `system.health`, when the daemon answered.
    pub health: Option<SystemHealthResult>,
    /// Leftovers that may be removed (the daemon lock was free).
    pub stale: Vec<StaleFile>,
    /// Explanations for the user.
    pub notes: Vec<String>,
}

impl Inspection {
    fn live_record(&self) -> Option<&PidRecord> {
        self.record.as_ref().filter(|_| self.pid.is_some())
    }
}

/// How to launch the daemon.
#[derive(Debug, Clone)]
pub struct Launch {
    /// The daemon executable.
    pub bin: PathBuf,
    /// Its arguments (`--socket <path>`, ...).
    pub args: Vec<String>,
    /// Environment added to the daemon's (the resolved directories).
    pub env: Vec<(String, String)>,
    /// Stay attached and stream the daemon's output.
    pub foreground: bool,
    /// How long to wait for `system.health` in background mode.
    pub ready_timeout: Duration,
}

/// The result of [`Manager::start`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    /// The daemon's pid.
    pub pid: u32,
    /// Stale files removed before starting, with reasons.
    pub cleaned: Vec<String>,
    /// Foreground mode only: the daemon exited (with this code, if any).
    pub exited: Option<Option<i32>>,
}

/// The result of [`Manager::stop`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped {
    /// False when there was nothing to stop.
    pub was_running: bool,
    /// The pid that was stopped, when known.
    pub pid: Option<u32>,
    /// `graceful`, `sigterm` or `sigkill`.
    pub method: Option<&'static str>,
    /// Stale files that were removed, with reasons.
    pub cleaned: Vec<String>,
}

enum Probe {
    NoSocket,
    Healthy(SystemHealthResult),
    /// Nothing is listening: the socket file is a leftover.
    Refused,
    /// Something accepted or the attempt timed out, but no healthy answer.
    Unresponsive(String),
}

/// Starts, stops and inspects the daemon.
pub struct Manager {
    /// The files it works with.
    pub files: DaemonFiles,
    processes: Arc<dyn ProcessTable>,
    /// Deadline of one health probe.
    pub probe_timeout: Duration,
    /// Pause between polls while waiting for the daemon to start or stop.
    pub poll_interval: Duration,
}

impl std::fmt::Debug for Manager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Manager")
            .field("files", &self.files)
            .finish_non_exhaustive()
    }
}

fn lock_error(error: LockError) -> CliError {
    match &error {
        LockError::Busy(_) => CliError::new(ExitCode::Conflict, error.to_string())
            .with_hint("wait for the other command to finish, then retry"),
        LockError::Io { .. } => CliError::generic(error.to_string()),
    }
}

impl Manager {
    /// A manager over the real process table.
    #[must_use]
    pub fn new(files: DaemonFiles) -> Self {
        Self::with_processes(files, Arc::new(SystemProcesses))
    }

    /// A manager over a given process table (tests).
    #[must_use]
    pub fn with_processes(files: DaemonFiles, processes: Arc<dyn ProcessTable>) -> Self {
        Self {
            files,
            processes,
            probe_timeout: Duration::from_secs(3),
            poll_interval: Duration::from_millis(100),
        }
    }

    fn check_runtime_dir(&self) -> Result<bool, CliError> {
        let dir = &self.files.runtime_dir;
        if std::fs::symlink_metadata(dir).is_err() {
            return Ok(false);
        }
        ownership::check_private_dir(dir).map_err(|why| {
            CliError::generic(format!("refusing to use the runtime directory: {why}")).with_hint(
                format!(
                    "it must be a directory you own with mode 0700 (chmod 700 {})",
                    dir.display()
                ),
            )
        })?;
        Ok(true)
    }

    async fn probe(&self) -> Result<Probe, CliError> {
        let socket = &self.files.socket;
        if std::fs::symlink_metadata(socket).is_err() {
            return Ok(Probe::NoSocket);
        }
        ownership::check_socket(socket).map_err(|why| {
            CliError::new(
                ExitCode::Auth,
                format!("refusing to use the daemon socket: {why}"),
            )
            .with_hint("remove it if it is a leftover, or fix its owner and permissions")
        })?;
        let client = match connect::probe(socket, self.probe_timeout).await {
            Ok(client) => client,
            Err(ClientError::Transport(TransportError::Connect(_))) => return Ok(Probe::Refused),
            Err(error) => return Ok(Probe::Unresponsive(error.to_string())),
        };
        let health = client.system().health().await;
        client.close().await;
        Ok(match health {
            Ok(health) => Probe::Healthy(health),
            Err(error) => Probe::Unresponsive(error.to_string()),
        })
    }

    /// Looks at the pid file, the process table, the socket and, when no
    /// daemon answers, the daemon lock.
    ///
    /// # Errors
    /// When the runtime directory, the pid file or the socket does not belong
    /// to the current user or is open to others: such files are neither
    /// believed nor deleted.
    pub async fn inspect(&self) -> Result<Inspection, CliError> {
        let mut notes = Vec::new();
        let mut candidates = Vec::new();
        if !self.check_runtime_dir()? {
            return Ok(Inspection {
                state: State::Stopped,
                record: None,
                pid: None,
                health: None,
                stale: Vec::new(),
                notes,
            });
        }

        let pid_path = &self.files.pid_file;
        let (record, live) = match pidfile::read(pid_path) {
            PidFile::Absent => (None, None),
            PidFile::Untrusted(why) => {
                return Err(
                    CliError::generic(format!("refusing to use the pid file: {why}")).with_hint(
                        format!(
                            "inspect {} and remove it if it is a leftover",
                            pid_path.display()
                        ),
                    ),
                );
            }
            PidFile::Corrupt(why) => {
                candidates.push(StaleFile {
                    path: pid_path.clone(),
                    reason: why,
                });
                (None, None)
            }
            PidFile::Present(record) => {
                let live = pidfile::liveness(&record, self.processes.as_ref());
                (Some(record), Some(live))
            }
        };
        let live_pid = match (&record, &live) {
            (Some(record), Some(Liveness::Running)) => Some(record.pid),
            _ => None,
        };
        if let (Some(record), Some(live)) = (&record, &live)
            && let Some(reason) = live.stale_reason(record.pid)
        {
            candidates.push(StaleFile {
                path: pid_path.clone(),
                reason,
            });
        }

        let probe = self.probe().await?;
        if let Probe::Healthy(health) = &probe {
            let health = health.clone();
            if live_pid.is_none() {
                notes.push(
                    "a daemon answers on the socket but no valid pid file identifies it; its \
                     pid is unknown"
                        .to_owned(),
                );
            }
            // A stale pid file next to a healthy daemon is reported but not
            // removable: the daemon lock is held.
            for file in candidates {
                notes.push(format!(
                    "{} does not describe the running daemon: {}",
                    file.path.display(),
                    file.reason
                ));
            }
            return Ok(Inspection {
                state: State::Running,
                record,
                pid: live_pid,
                health: Some(health),
                stale: Vec::new(),
                notes,
            });
        }

        // No daemon answers. Is one alive anyway?
        let lock_free = match lock::daemon_lock(&self.files.daemon_lock) {
            DaemonLock::Free(_) => true,
            DaemonLock::Held => {
                notes.push(format!(
                    "a daemon process holds {} but does not answer system.health",
                    self.files.daemon_lock.display()
                ));
                false
            }
            DaemonLock::Unknown(why) => {
                notes.push(format!("the daemon lock could not be examined: {why}"));
                false
            }
        };
        let mut alive = !lock_free;
        if live_pid.is_some() {
            notes.push("the recorded daemon process is alive but does not answer".to_owned());
            alive = true;
        }
        match probe {
            Probe::Unresponsive(why) => {
                notes.push(format!(
                    "the socket exists but nothing answers system.health on it: {why}"
                ));
                alive = true;
            }
            Probe::Refused => candidates.push(StaleFile {
                path: self.files.socket.clone(),
                reason: "nothing is listening on it".to_owned(),
            }),
            Probe::NoSocket | Probe::Healthy(_) => {}
        }
        let (state, stale) = if alive {
            (State::Starting, Vec::new())
        } else if candidates.is_empty() {
            (State::Stopped, Vec::new())
        } else {
            (State::Stale, candidates)
        };
        Ok(Inspection {
            state,
            record,
            pid: live_pid,
            health: None,
            stale,
            notes,
        })
    }

    /// Removes the leftovers found by [`Manager::inspect`] and says why. The
    /// daemon lock is taken for the duration, so no daemon can start while
    /// its files are being removed; if a daemon holds it, nothing is removed.
    pub fn clean(&self, inspection: &Inspection) -> Vec<String> {
        if inspection.stale.is_empty() {
            return Vec::new();
        }
        let guard = lock::daemon_lock(&self.files.daemon_lock);
        if !guard.is_free() {
            return vec![format!(
                "stale files were left in place: {} is held by a daemon",
                self.files.daemon_lock.display()
            )];
        }
        let mut cleaned = Vec::new();
        for file in &inspection.stale {
            match std::fs::remove_file(&file.path) {
                Ok(()) => cleaned.push(format!(
                    "removed stale {}: {}",
                    file.path.display(),
                    file.reason
                )),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => cleaned.push(format!(
                    "could not remove stale {}: {error}",
                    file.path.display()
                )),
            }
        }
        drop(guard);
        cleaned
    }

    fn prepare_directories(&self) -> Result<(), CliError> {
        let dir = &self.files.runtime_dir;
        craft_config::paths::ensure_private_dir(dir).map_err(|e| {
            CliError::generic(format!("cannot prepare the runtime directory: {e}"))
                .with_hint(format!("chmod 700 {}", dir.display()))
        })?;
        self.check_runtime_dir()?;
        if let Some(log_dir) = self.files.log_file.parent() {
            std::fs::create_dir_all(log_dir).map_err(|e| CliError::io("create", log_dir, &e))?;
        }
        Ok(())
    }

    fn open_log(&self) -> Result<std::fs::File, CliError> {
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(&self.files.log_file)
            .map_err(|e| CliError::io("open", &self.files.log_file, &e))
    }

    fn log_hint(&self) -> String {
        let tail = logs::tail(&self.files.log_file, 5)
            .map(|(text, _)| text)
            .unwrap_or_default();
        let tail = tail.trim_end();
        if tail.is_empty() {
            "see: craft daemon logs".to_owned()
        } else {
            format!("see: craft daemon logs; last lines:\n{tail}")
        }
    }

    /// Starts the daemon. The daemon always runs in the foreground of its own
    /// process; putting it in the background is done here.
    ///
    /// Background mode: spawns it detached (own process group, stdin closed,
    /// output appended to the log file) and polls `system.health` until it
    /// answers or `ready_timeout` elapses. Foreground mode: runs it as a
    /// child with inherited output and returns when it exits; Ctrl-C /
    /// SIGTERM is forwarded as SIGTERM. In both modes the daemon writes its
    /// own pid file.
    ///
    /// # Errors
    /// `conflict` when a daemon is already running or starting, or another
    /// daemon command holds the control lock; `timeout` when it does not
    /// become ready; a generic error when it exits during startup.
    pub async fn start(
        &self,
        launch: &Launch,
        note: &mut dyn FnMut(&str),
    ) -> Result<Started, CliError> {
        self.prepare_directories()?;
        let control = ControlLock::acquire(&self.files.control_lock).map_err(lock_error)?;
        let inspection = self.inspect().await?;
        match inspection.state {
            State::Running => {
                let who = inspection
                    .pid
                    .map_or_else(|| "unknown pid".to_owned(), |pid| format!("pid {pid}"));
                return Err(CliError::new(
                    ExitCode::Conflict,
                    format!(
                        "the daemon is already running ({who}, socket {})",
                        self.files.socket.display()
                    ),
                )
                .with_hint("see `craft daemon status`; restart it with `craft daemon restart`"));
            }
            State::Starting => {
                return Err(CliError::new(
                    ExitCode::Conflict,
                    format!(
                        "a daemon is present but not answering ({})",
                        inspection.notes.join("; ")
                    ),
                )
                .with_hint("wait for it, or stop it with `craft daemon stop --force`"));
            }
            State::Stopped | State::Stale => {}
        }
        let cleaned = self.clean(&inspection);
        for line in &cleaned {
            note(line);
        }

        let mut command = tokio::process::Command::new(&launch.bin);
        command
            .args(&launch.args)
            .envs(launch.env.iter().cloned())
            .stdin(Stdio::null())
            .kill_on_drop(false);
        if !launch.foreground {
            let log = self.open_log()?;
            let log_err = log
                .try_clone()
                .map_err(|e| CliError::io("open", &self.files.log_file, &e))?;
            command.stdout(log).stderr(log_err);
            // Its own process group: a Ctrl-C in this terminal is not
            // delivered to the daemon.
            #[cfg(unix)]
            command.process_group(0);
        }
        let mut child = command.spawn().map_err(|e| {
            CliError::generic(format!("cannot run {}: {e}", launch.bin.display()))
                .with_hint(format!("check --daemon-bin / {DAEMON_BIN_ENV}"))
        })?;
        let child_pid = child
            .id()
            .ok_or_else(|| CliError::generic("the daemon exited immediately"))?;

        if launch.foreground {
            // The start is complete; other daemon commands may run now.
            drop(control);
            note(&format!(
                "daemon running in the foreground (pid {child_pid}); Ctrl-C stops it"
            ));
            let status = tokio::select! {
                status = child.wait() => status,
                () = crate::commands::interrupted() => {
                    note("stopping the daemon (SIGTERM)");
                    let _ = send_signal(child_pid, Signal::Terminate);
                    match tokio::time::timeout(TERMINATE_GRACE, child.wait()).await {
                        Ok(status) => status,
                        Err(_) => {
                            return Err(CliError::new(
                                ExitCode::Timeout,
                                format!("the daemon (pid {child_pid}) ignored SIGTERM"),
                            )
                            .with_hint("stop it with `craft daemon stop --force`"));
                        }
                    }
                }
            };
            let status = status
                .map_err(|e| CliError::generic(format!("cannot wait for the daemon: {e}")))?;
            return Ok(Started {
                pid: child_pid,
                cleaned,
                exited: Some(status.code()),
            });
        }

        let deadline = Instant::now() + launch.ready_timeout;
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(CliError::generic(format!(
                    "the daemon exited during startup ({status})"
                ))
                .with_hint(self.log_hint()));
            }
            match self.probe().await {
                Ok(Probe::Healthy(_)) => break,
                Ok(_) => {}
                Err(error) => {
                    // The child is ours and never became a daemon: stop it.
                    let _ = send_signal(child_pid, Signal::Terminate);
                    let _ = tokio::time::timeout(FAILED_START_GRACE, child.wait()).await;
                    return Err(error);
                }
            }
            if Instant::now() >= deadline {
                let _ = send_signal(child_pid, Signal::Terminate);
                let exited = tokio::time::timeout(FAILED_START_GRACE, child.wait())
                    .await
                    .is_ok();
                let mut message = format!(
                    "the daemon did not answer system.health within {}s",
                    launch.ready_timeout.as_secs()
                );
                if exited {
                    message.push_str(" and was stopped");
                } else {
                    message.push_str(&format!(
                        "; it ignored SIGTERM and is still running as pid {child_pid}"
                    ));
                }
                return Err(CliError::new(ExitCode::Timeout, message).with_hint(self.log_hint()));
            }
            tokio::time::sleep(self.poll_interval).await;
        }
        // The daemon writes its pid file once it listens; report that pid.
        let pid = match pidfile::read(&self.files.pid_file) {
            PidFile::Present(record) => record.pid,
            _ => {
                note(&format!(
                    "the daemon answers but wrote no pid file at {}; `craft daemon stop` can \
                     only ask it to shut down gracefully",
                    self.files.pid_file.display()
                ));
                child_pid
            }
        };
        drop(control);
        Ok(Started {
            pid,
            cleaned,
            exited: None,
        })
    }

    /// True once the daemon is gone: the recorded process no longer matches
    /// the record (dead, or the pid now belongs to a later process), or, when
    /// no record identifies it, nothing answers on the socket.
    async fn is_gone(&self, record: Option<&PidRecord>) -> bool {
        match record {
            Some(record) => pidfile::liveness(record, self.processes.as_ref()) != Liveness::Running,
            None => !matches!(self.probe().await, Ok(Probe::Healthy(_))),
        }
    }

    async fn wait_gone(&self, record: Option<&PidRecord>, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.is_gone(record).await {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(self.poll_interval).await;
        }
    }

    async fn request_shutdown(&self, grace: Duration) -> Result<(), CliError> {
        let client = connect::connect_local_owner(&self.files.socket, self.probe_timeout).await?;
        let params = crate::commands::params(serde_json::json!({
            "mode": "graceful",
            "grace_period_ms": u64::try_from(grace.as_millis()).unwrap_or(u64::MAX),
        }));
        let result = match params {
            Ok(params) => client
                .system()
                .shutdown(params)
                .await
                .map(|_| ())
                .map_err(CliError::from),
            Err(error) => Err(error),
        };
        client.close().await;
        result
    }

    /// Stops the daemon: `system.shutdown` over the protocol first; if it is
    /// still there after `timeout`, SIGTERM (only to a pid that still matches
    /// the pid file's record); if it is still there after another `timeout`,
    /// SIGKILL only when `force` is set. Whatever a killed daemon left behind
    /// is removed once its process is gone and its lock is free.
    ///
    /// # Errors
    /// `timeout` when the daemon outlives the allowed escalation; `conflict`
    /// when another daemon command holds the control lock.
    pub async fn stop(
        &self,
        timeout: Duration,
        force: bool,
        note: &mut dyn FnMut(&str),
    ) -> Result<Stopped, CliError> {
        if !self.check_runtime_dir()? {
            return Ok(Stopped {
                was_running: false,
                pid: None,
                method: None,
                cleaned: Vec::new(),
            });
        }
        let _control = ControlLock::acquire(&self.files.control_lock).map_err(lock_error)?;
        let inspection = self.inspect().await?;
        if matches!(inspection.state, State::Stopped | State::Stale) {
            return Ok(Stopped {
                was_running: false,
                pid: None,
                method: None,
                cleaned: self.clean(&inspection),
            });
        }
        let record = inspection.live_record();
        let pid = inspection.pid;
        let mut method = None;

        if inspection.health.is_some() {
            match self.request_shutdown(timeout).await {
                Ok(()) => {
                    note("asked the daemon to shut down gracefully (system.shutdown)");
                    if self.wait_gone(record, timeout).await {
                        method = Some("graceful");
                    } else {
                        note("the daemon is still running after the graceful period");
                    }
                }
                Err(error) => note(&format!(
                    "graceful shutdown request failed ({}); falling back to SIGTERM",
                    error.message
                )),
            }
        }

        if method.is_none() {
            let (Some(pid), Some(record)) = (pid, record) else {
                return Err(CliError::generic(
                    "the daemon did not stop on request and no valid pid file identifies its \
                     process",
                )
                .with_hint("stop it with the service manager or terminal that started it"));
            };
            // `is_gone` matches the pid against the record again, so a
            // recycled pid is never signalled.
            if !self.is_gone(Some(record)).await {
                note(&format!("sending SIGTERM to pid {pid}"));
                send_signal(pid, Signal::Terminate).map_err(CliError::generic)?;
            }
            if self.wait_gone(Some(record), timeout).await {
                method = Some("sigterm");
            } else if force {
                note(&format!("sending SIGKILL to pid {pid}"));
                if !self.is_gone(Some(record)).await {
                    send_signal(pid, Signal::Kill).map_err(CliError::generic)?;
                }
                if !self.wait_gone(Some(record), Duration::from_secs(10)).await {
                    return Err(CliError::generic(format!(
                        "pid {pid} is still present after SIGKILL"
                    )));
                }
                method = Some("sigkill");
            } else {
                return Err(CliError::new(
                    ExitCode::Timeout,
                    format!(
                        "the daemon (pid {pid}) did not stop within {}s of SIGTERM",
                        timeout.as_secs()
                    ),
                )
                .with_hint("`craft daemon stop --force` sends SIGKILL (active work is lost)"));
            }
        }

        // A daemon that shut down gracefully removed its own files. One that
        // was killed could not: its leftovers are removed once the process is
        // gone and the kernel has released its lock.
        let deadline = Instant::now() + LOCK_RELEASE_GRACE;
        let mut cleaned = Vec::new();
        loop {
            match self.inspect().await {
                Ok(after) if after.state == State::Starting && Instant::now() < deadline => {
                    tokio::time::sleep(self.poll_interval).await;
                }
                Ok(after) => {
                    cleaned = self.clean(&after);
                    break;
                }
                Err(_) => break,
            }
        }
        Ok(Stopped {
            was_running: true,
            pid,
            method,
            cleaned,
        })
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Finds the daemon executable: `--daemon-bin`, then `CRAFT_DAEMON_BIN`, then
/// `craft-daemon` next to the running `craft`, then `craft-daemon` on `PATH`.
/// An explicit choice that does not exist is an error; it is never silently
/// replaced by another executable.
pub fn resolve_daemon_bin(
    flag: Option<&Path>,
    env: Option<&str>,
    current_exe: Option<&Path>,
    path_var: Option<&str>,
) -> Result<PathBuf, CliError> {
    let explicit = flag
        .map(|p| (p.to_path_buf(), "--daemon-bin"))
        .or_else(|| env.map(|p| (PathBuf::from(p), DAEMON_BIN_ENV)));
    if let Some((path, source)) = explicit {
        return if is_executable_file(&path) {
            Ok(path)
        } else {
            Err(CliError::new(
                ExitCode::NotFound,
                format!(
                    "{source} points at {}, which is not an executable file",
                    path.display()
                ),
            ))
        };
    }
    let name = if cfg!(windows) {
        format!("{DAEMON_BIN_NAME}.exe")
    } else {
        DAEMON_BIN_NAME.to_owned()
    };
    let sibling = current_exe
        .and_then(Path::parent)
        .map(|dir| dir.join(&name));
    let on_path = path_var
        .into_iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join(&name));
    sibling
        .into_iter()
        .chain(on_path)
        .find(|candidate| is_executable_file(candidate))
        .ok_or_else(|| {
            CliError::new(
                ExitCode::NotFound,
                format!("the daemon executable `{name}` was not found next to craft or on PATH"),
            )
            .with_hint(format!(
                "build or install it, or name it with --daemon-bin <path> / {DAEMON_BIN_ENV}"
            ))
        })
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use chrono::{DateTime, TimeZone, Utc};

    use super::super::pidfile::testing::{FakeProcesses, write};
    use super::*;

    fn at(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_800_000_000 + secs, 0).unwrap()
    }

    fn files(root: &Path) -> DaemonFiles {
        let runtime_dir = root.join("run");
        std::fs::create_dir_all(&runtime_dir).unwrap();
        std::fs::set_permissions(&runtime_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        DaemonFiles {
            socket: runtime_dir.join("craft.sock"),
            pid_file: runtime_dir.join("craftd.pid"),
            control_lock: runtime_dir.join("craftd.ctl.lock"),
            daemon_lock: runtime_dir.join("craftd.lock"),
            log_file: root.join("logs").join("daemon.log"),
            runtime_dir,
        }
    }

    /// A pid file as the daemon writes it, recorded at `at(0)`.
    fn record(files: &DaemonFiles, pid: u32) -> PidRecord {
        let record = PidRecord {
            pid,
            started_at: at(0),
            exe: Some("/bin/craft-daemon".into()),
            socket: Some(files.socket.display().to_string()),
            version: Some("0.1.0".into()),
        };
        write(&files.pid_file, &record);
        record
    }

    fn manager(files: DaemonFiles, processes: &[(u32, DateTime<Utc>)]) -> Manager {
        let mut manager = Manager::with_processes(files, Arc::new(FakeProcesses::with(processes)));
        manager.probe_timeout = Duration::from_millis(500);
        manager.poll_interval = Duration::from_millis(10);
        manager
    }

    #[tokio::test]
    async fn nothing_there_is_stopped() {
        let tmp = tempfile::tempdir().unwrap();
        let m = manager(files(tmp.path()), &[]);
        let inspection = m.inspect().await.unwrap();
        assert_eq!(inspection.state, State::Stopped);
        assert!(inspection.stale.is_empty());
    }

    #[tokio::test]
    async fn dead_pid_and_dead_socket_are_stale_and_cleaned_with_reasons() {
        let tmp = tempfile::tempdir().unwrap();
        let f = files(tmp.path());
        record(&f, 4242);
        // A socket file nobody listens on: bind, then drop the listener.
        drop(std::os::unix::net::UnixListener::bind(&f.socket).unwrap());
        // The lock file of the dead daemon is there, but nobody holds it.
        std::fs::write(&f.daemon_lock, "").unwrap();
        let m = manager(f.clone(), &[]);

        let inspection = m.inspect().await.unwrap();
        assert_eq!(inspection.state, State::Stale);
        assert_eq!(inspection.pid, None);
        let cleaned = m.clean(&inspection);
        assert_eq!(cleaned.len(), 2, "{cleaned:?}");
        assert!(cleaned[0].contains("process 4242 is no longer running"));
        assert!(cleaned[1].contains("nothing is listening"));
        assert!(!f.pid_file.exists() && !f.socket.exists());
        assert!(
            f.daemon_lock.exists(),
            "the daemon's lock file is never removed"
        );
        assert_eq!(m.inspect().await.unwrap().state, State::Stopped);
    }

    #[tokio::test]
    async fn a_held_daemon_lock_means_alive_whatever_the_pid_file_says() {
        let tmp = tempfile::tempdir().unwrap();
        let f = files(tmp.path());
        record(&f, 4242);
        drop(std::os::unix::net::UnixListener::bind(&f.socket).unwrap());
        // Pid dead and socket refused, but a daemon holds the lock: nothing
        // is proven stale.
        let daemon = std::fs::File::create(&f.daemon_lock).unwrap();
        daemon.lock().unwrap();
        let m = manager(f.clone(), &[]);

        let inspection = m.inspect().await.unwrap();
        assert_eq!(inspection.state, State::Starting);
        assert!(inspection.stale.is_empty(), "nothing may be cleaned");
        assert!(inspection.notes.join("\n").contains("holds"));
        assert!(m.clean(&inspection).is_empty());
        assert!(f.pid_file.exists() && f.socket.exists());

        // A cleanup that raced with a daemon taking the lock removes nothing.
        let raced = Inspection {
            state: State::Stale,
            record: None,
            pid: None,
            health: None,
            stale: vec![StaleFile {
                path: f.pid_file.clone(),
                reason: "test".into(),
            }],
            notes: Vec::new(),
        };
        let refused = m.clean(&raced);
        assert!(refused[0].contains("left in place"), "{refused:?}");
        assert!(f.pid_file.exists());

        drop(daemon);
        assert_eq!(m.inspect().await.unwrap().state, State::Stale);
    }

    #[tokio::test]
    async fn reused_pid_is_stale_and_never_treated_as_the_daemon() {
        let tmp = tempfile::tempdir().unwrap();
        let f = files(tmp.path());
        record(&f, 4242);
        // pid 4242 exists again, but that process started a minute after the
        // pid file was written: it is not the daemon.
        let m = manager(f.clone(), &[(4242, at(60))]);

        let inspection = m.inspect().await.unwrap();
        assert_eq!(inspection.state, State::Stale);
        assert_eq!(inspection.pid, None, "a recycled pid must not be signalled");
        assert!(inspection.stale[0].reason.contains("another process"));
        // `stop` cleans up and reports that nothing was running; it sends no signal.
        let stopped = m
            .stop(Duration::from_millis(50), true, &mut |_| {})
            .await
            .unwrap();
        assert!(!stopped.was_running);
        assert_eq!(stopped.method, None);
        assert!(!f.pid_file.exists());
    }

    #[tokio::test]
    async fn live_pid_without_socket_is_starting_and_nothing_is_cleaned() {
        let tmp = tempfile::tempdir().unwrap();
        let f = files(tmp.path());
        record(&f, 4242);
        let m = manager(f.clone(), &[(4242, at(-5))]);
        let inspection = m.inspect().await.unwrap();
        assert_eq!(inspection.state, State::Starting);
        assert_eq!(inspection.pid, Some(4242));
        assert!(inspection.stale.is_empty());
        assert!(f.pid_file.exists());
    }

    #[tokio::test]
    async fn insecure_runtime_dir_is_refused_with_an_explanation() {
        let tmp = tempfile::tempdir().unwrap();
        let f = files(tmp.path());
        std::fs::set_permissions(&f.runtime_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let m = manager(f, &[]);
        let error = m.inspect().await.unwrap_err();
        assert!(error.message.contains("0755"), "{}", error.message);
        assert!(error.hint.unwrap().contains("chmod 700"));
    }

    #[tokio::test]
    async fn untrusted_pid_file_is_neither_believed_nor_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let f = files(tmp.path());
        record(&f, 4242);
        std::fs::set_permissions(&f.pid_file, std::fs::Permissions::from_mode(0o666)).unwrap();
        let m = manager(f.clone(), &[(4242, at(-5))]);
        assert!(m.inspect().await.is_err());
        assert!(f.pid_file.exists());
    }

    #[tokio::test]
    async fn control_lock_makes_concurrent_commands_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let f = files(tmp.path());
        record(&f, 4242);
        let _held = ControlLock::acquire(&f.control_lock).unwrap();
        let m = manager(f, &[(4242, at(-5))]);
        let error = m
            .stop(Duration::from_millis(50), false, &mut |_| {})
            .await
            .unwrap_err();
        assert_eq!(error.code, ExitCode::Conflict);
    }

    #[test]
    fn daemon_bin_resolution_order() {
        let tmp = tempfile::tempdir().unwrap();
        let make = |dir: &str| {
            let dir = tmp.path().join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            let bin = dir.join(DAEMON_BIN_NAME);
            std::fs::write(&bin, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            bin
        };
        let (flag, env, sibling, on_path) = (make("flag"), make("env"), make("exe"), make("path"));
        let exe = tmp.path().join("exe").join("craft");
        let path_var = tmp.path().join("path").display().to_string();
        let env_str = env.display().to_string();
        assert_eq!(
            resolve_daemon_bin(Some(&flag), Some(&env_str), Some(&exe), Some(&path_var)).unwrap(),
            flag
        );
        assert_eq!(
            resolve_daemon_bin(None, Some(&env_str), Some(&exe), Some(&path_var)).unwrap(),
            env
        );
        assert_eq!(
            resolve_daemon_bin(None, None, Some(&exe), Some(&path_var)).unwrap(),
            sibling
        );
        assert_eq!(
            resolve_daemon_bin(None, None, None, Some(&path_var)).unwrap(),
            on_path
        );

        let missing = resolve_daemon_bin(None, None, None, None).unwrap_err();
        assert_eq!(missing.code, ExitCode::NotFound);
        assert!(missing.hint.unwrap().contains("CRAFT_DAEMON_BIN"));
        // An explicit but wrong choice is an error, not a silent fallback.
        let wrong = tmp.path().join("nope");
        let error =
            resolve_daemon_bin(Some(&wrong), None, Some(&exe), Some(&path_var)).unwrap_err();
        assert_eq!(error.code, ExitCode::NotFound);
    }
}
