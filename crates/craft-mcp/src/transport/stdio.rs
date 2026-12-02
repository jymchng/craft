//! The stdio transport: a child process speaking newline-delimited JSON-RPC.
//!
//! * **Spawn**: argv only (`tokio::process`, never a shell), a cleared
//!   environment rebuilt from an allow-list plus explicitly configured
//!   variables, an optional working directory, its own process group (Unix).
//! * **stdout**: read line by line with a hard per-line bound. A line over
//!   [`McpLimits::max_message_bytes`] or nested deeper than
//!   [`McpLimits::max_json_depth`] is a protocol violation and closes the
//!   connection; other non-protocol lines are skipped (and logged) up to
//!   [`McpLimits::max_garbage_lines`].
//! * **stderr**: captured line by line into the server's [`LogRing`]
//!   (redacted, bounded).
//! * **Close**: stdin is closed; after a grace period the whole process group
//!   gets `SIGTERM`, after another grace period `SIGKILL`. Dropping the
//!   transport kills the group immediately.

use std::fmt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::{Inbound, NamedValue, Outgoing, Transport};
use crate::error::McpError;
use crate::jsonrpc::parse_message;
use crate::limits::McpLimits;
use crate::log::LogRing;

/// Environment variables passed from the daemon to every stdio server unless
/// the configuration says otherwise. Everything else is withheld.
pub const DEFAULT_ENV_PASSTHROUGH: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "TMPDIR",
    "TZ",
    "SYSTEMROOT",
];

/// How to start a stdio server.
#[derive(Clone)]
pub struct StdioSpec {
    /// Program (looked up on the child's `PATH` when not a path).
    pub program: String,
    /// Arguments.
    pub args: Vec<String>,
    /// Working directory (`None`: the daemon's).
    pub cwd: Option<PathBuf>,
    /// The **complete** environment of the child.
    pub env: Vec<NamedValue>,
}

impl fmt::Debug for StdioSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StdioSpec")
            .field("program", &self.program)
            .field("args", &self.args.len())
            .field("cwd", &self.cwd)
            .field(
                "env",
                &self.env.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl StdioSpec {
    /// Build the child environment: the allow-listed variables present in
    /// `parent` (`DEFAULT_ENV_PASSTHROUGH` plus `extra_passthrough`), then
    /// `explicit` (configured plain and secret values), later entries
    /// overriding earlier ones.
    #[must_use]
    pub fn environment(
        parent: impl IntoIterator<Item = (String, String)>,
        extra_passthrough: &[String],
        explicit: Vec<NamedValue>,
    ) -> Vec<NamedValue> {
        let allowed = |k: &str| {
            DEFAULT_ENV_PASSTHROUGH.contains(&k) || extra_passthrough.iter().any(|e| e == k)
        };
        let mut env: Vec<NamedValue> = parent
            .into_iter()
            .filter(|(k, _)| allowed(k))
            .map(|(k, v)| NamedValue::plain(k, v))
            .collect();
        for value in explicit {
            env.retain(|v| v.name != value.name);
            env.push(value);
        }
        env.sort_by(|a, b| a.name.cmp(&b.name));
        env
    }
}

#[derive(Debug)]
pub(crate) struct StdioTransport {
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
    pid: Option<u32>,
    tasks: StdMutex<JoinSet<()>>,
    stop: CancellationToken,
    write_timeout: Duration,
    /// The process group was killed after the leader was reaped: nothing is
    /// left to kill (and the group id must not be signalled again).
    group_done: AtomicBool,
}

enum Line {
    Complete,
    TooLong,
    Eof,
}

/// Read one `\n`-terminated line into `buf` (without the terminator),
/// never buffering more than `max` bytes. On `TooLong` the rest of the line
/// is *not* consumed; the caller stops reading.
async fn read_line_bounded<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max: usize,
) -> std::io::Result<Line> {
    buf.clear();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(if buf.is_empty() {
                Line::Eof
            } else {
                Line::Complete
            });
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if buf.len() + pos > max {
                return Ok(Line::TooLong);
            }
            buf.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(Line::Complete);
        }
        let n = available.len();
        if buf.len() + n > max {
            return Ok(Line::TooLong);
        }
        buf.extend_from_slice(available);
        reader.consume(n);
    }
}

/// Like [`read_line_bounded`] but an overlong line is cut and the rest of it
/// skipped (for logs).
async fn read_log_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max: usize,
) -> std::io::Result<bool> {
    buf.clear();
    let mut cut = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(!buf.is_empty());
        }
        let (take, done) = match available.iter().position(|&b| b == b'\n') {
            Some(pos) => (pos, true),
            None => (available.len(), false),
        };
        if !cut {
            let room = max.saturating_sub(buf.len());
            buf.extend_from_slice(&available[..take.min(room)]);
            cut = take > room;
        }
        reader.consume(if done { take + 1 } else { take });
        if done {
            return Ok(true);
        }
    }
}

async fn read_stdout(
    stdout: tokio::process::ChildStdout,
    inbound: mpsc::Sender<Inbound>,
    limits: McpLimits,
    logs: Arc<LogRing>,
) {
    let mut reader = BufReader::with_capacity(64 * 1024, stdout);
    let mut line = Vec::new();
    let mut garbage = 0usize;
    let reason = loop {
        match read_line_bounded(&mut reader, &mut line, limits.max_message_bytes).await {
            Err(e) => break format!("reading the server's stdout failed: {e}"),
            Ok(Line::Eof) => break "the server closed its stdout (process exited)".to_owned(),
            Ok(Line::TooLong) => {
                break format!(
                    "protocol violation: the server sent a message larger than {} bytes",
                    limits.max_message_bytes
                );
            }
            Ok(Line::Complete) => {}
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match parse_message(&line, limits.max_message_bytes, limits.max_json_depth) {
            Ok(message) => {
                if inbound.send(Inbound::Message(message)).await.is_err() {
                    return;
                }
            }
            Err(e) if e.is_violation() => break format!("protocol violation: {e}"),
            Err(e) => {
                garbage += 1;
                logs.push(
                    "stdout",
                    &format!(
                        "ignored non-protocol output ({e}): {}",
                        String::from_utf8_lossy(&line[..line.len().min(256)])
                    ),
                );
                if garbage > limits.max_garbage_lines {
                    break "protocol violation: too much non-protocol output on stdout".to_owned();
                }
            }
        }
    };
    let _ = inbound.send(Inbound::Closed(reason)).await;
}

async fn read_stderr(stderr: tokio::process::ChildStderr, logs: Arc<LogRing>, line_bytes: usize) {
    let mut reader = BufReader::with_capacity(16 * 1024, stderr);
    let mut line = Vec::new();
    while let Ok(true) = read_log_line(&mut reader, &mut line, line_bytes).await {
        logs.push("stderr", &String::from_utf8_lossy(&line));
        // Only the redacted, sanitized copy is ever logged.
        if let Some(stored) = logs.last() {
            tracing::debug!(target: "craft_mcp::server_stderr", line = %stored, "MCP server stderr");
        }
    }
}

#[cfg(unix)]
fn signal_group(pid: u32, signal: nix::sys::signal::Signal) {
    let Ok(raw) = i32::try_from(pid) else {
        return;
    };
    // The child was started as the leader of its own process group, so its
    // pid is the group id. ESRCH (already gone) is the expected outcome.
    let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(raw), signal);
}

impl StdioTransport {
    /// Spawn the server.
    pub(crate) fn spawn(
        spec: &StdioSpec,
        inbound: mpsc::Sender<Inbound>,
        logs: Arc<LogRing>,
        limits: &McpLimits,
        write_timeout: Duration,
    ) -> Result<Self, McpError> {
        if spec.program.trim().is_empty() {
            return Err(McpError::Config("the command is empty".to_owned()));
        }
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .env_clear()
            .envs(spec.env.iter().map(|v| (&v.name, v.value.expose())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = &spec.cwd {
            cmd.current_dir(cwd);
        }
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd
            .spawn()
            .map_err(|e| McpError::Connect(format!("could not start `{}`: {e}", spec.program)))?;
        let pid = child.id();
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(McpError::Connect("the child has no stdio pipes".to_owned()));
        };
        let stop = CancellationToken::new();
        let mut tasks = JoinSet::new();
        {
            let stop = stop.clone();
            let limits = limits.clone();
            let logs = Arc::clone(&logs);
            tasks.spawn(async move {
                tokio::select! {
                    () = stop.cancelled() => {}
                    () = read_stdout(stdout, inbound, limits, logs) => {}
                }
            });
        }
        {
            let stop = stop.clone();
            let line_bytes = limits.log_line_bytes;
            tasks.spawn(async move {
                tokio::select! {
                    () = stop.cancelled() => {}
                    () = read_stderr(stderr, logs, line_bytes) => {}
                }
            });
        }
        Ok(Self {
            stdin: Mutex::new(Some(stdin)),
            child: Mutex::new(Some(child)),
            pid,
            tasks: StdMutex::new(tasks),
            stop,
            write_timeout,
            group_done: AtomicBool::new(false),
        })
    }

    async fn reap(child: &mut Child, grace: Duration) -> bool {
        tokio::time::timeout(grace, child.wait()).await.is_ok()
    }
}

#[async_trait]
impl Transport for StdioTransport {
    async fn send(&self, message: Outgoing) -> Result<(), McpError> {
        let mut guard = self.stdin.lock().await;
        let Some(stdin) = guard.as_mut() else {
            return Err(McpError::Closed("stdin is closed".to_owned()));
        };
        let mut line = message.body;
        line.push(b'\n');
        let write = async {
            stdin.write_all(&line).await?;
            stdin.flush().await
        };
        match tokio::time::timeout(self.write_timeout, write).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => {
                *guard = None;
                Err(McpError::Closed(format!(
                    "writing to the server failed: {e}"
                )))
            }
            Err(_) => {
                // A partial line may have been written: never write after it.
                *guard = None;
                Err(McpError::Closed(
                    "the server does not read its stdin".to_owned(),
                ))
            }
        }
    }

    async fn close(&self, grace: Duration) {
        // 1. Close stdin: a well-behaved server exits. A writer blocked on a
        // full pipe may hold the lock; do not wait for it beyond the grace.
        if let Ok(mut stdin) = tokio::time::timeout(grace, self.stdin.lock()).await {
            drop(stdin.take());
        }
        // The child stays in its slot until it is reaped, so an abort of this
        // future still leaves `kill`/`Drop` something to kill.
        let mut slot = self.child.lock().await;
        if let Some(child) = slot.as_mut() {
            let exited = Self::reap(child, grace).await;
            #[cfg(unix)]
            if let Some(pid) = self.pid {
                if !exited {
                    // 2. SIGTERM the group, 3. SIGKILL it.
                    signal_group(pid, nix::sys::signal::Signal::SIGTERM);
                    if !Self::reap(child, grace).await {
                        signal_group(pid, nix::sys::signal::Signal::SIGKILL);
                        let _ = Self::reap(child, Duration::from_secs(2)).await;
                    }
                }
                // Whatever the leader left behind in its group goes too.
                signal_group(pid, nix::sys::signal::Signal::SIGKILL);
            }
            #[cfg(not(unix))]
            if !exited {
                let _ = child.kill().await;
            }
            self.group_done.store(true, Ordering::SeqCst);
        }
        *slot = None;
        drop(slot);
        self.stop.cancel();
        let mut tasks =
            std::mem::take(&mut *self.tasks.lock().unwrap_or_else(PoisonError::into_inner));
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
    }

    fn kill(&self) {
        self.stop.cancel();
        // Independent of the child slot (a close in progress holds it): kill
        // the group unless a completed close already did.
        #[cfg(unix)]
        if let Some(pid) = self.pid
            && !self.group_done.swap(true, Ordering::SeqCst)
        {
            signal_group(pid, nix::sys::signal::Signal::SIGKILL);
        }
    }

    fn pid(&self) -> Option<u32> {
        self.pid
    }
}

impl Drop for StdioTransport {
    fn drop(&mut self) {
        // Not closed gracefully (aborted, or the connection was dropped):
        // kill the whole group now. `kill_on_drop` only reaches the leader.
        self.kill();
    }
}
