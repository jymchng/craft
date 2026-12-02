//! The bounded-command runner shared by every backend that executes a host
//! process (local commands, the `docker` CLI, the `ssh` client).
//!
//! Guarantees:
//!
//! * the child gets a **built** environment (`env_clear` plus explicit vars);
//! * on Unix the child leads its own process group; timeout and cancellation
//!   terminate the whole group (`SIGTERM`, grace period, `SIGKILL`), and the
//!   group is swept once more after the leader exits so no descendants leak;
//! * the child is always reaped (no zombies), including when the calling
//!   future is dropped (`kill_on_drop` plus a group-kill guard);
//! * stdout and stderr are drained continuously and captured up to a cap, with
//!   exact truncation accounting; a full pipe can never stall the child;
//! * all helper tasks live in a `JoinSet` owned by this call.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::error::{ExecutionError, Result};
use crate::executor::{CommandOutput, ExecContext, OutputChunk, Signal, StreamKind, Termination};
use crate::sys;

/// How long to wait for output pipes to close after the process tree is dead.
/// A descendant that escaped the process group (for example by calling
/// `setsid`) may hold the pipes open indefinitely; after this grace the
/// readers are aborted and whatever was captured is returned.
const DRAIN_GRACE: Duration = Duration::from_secs(1);

/// A fully resolved host-process invocation.
#[derive(Debug, Clone)]
pub struct RunRequest {
    /// Executable (looked up through the child's `PATH` when relative).
    pub program: String,
    /// Arguments, passed verbatim.
    pub args: Vec<String>,
    /// The complete child environment.
    pub env: BTreeMap<String, String>,
    /// Working directory.
    pub cwd: Option<PathBuf>,
    /// Stdin bytes (`None` = closed stdin).
    pub stdin: Option<Vec<u8>>,
    /// Hard timeout.
    pub timeout: Option<Duration>,
    /// Per-stream capture cap.
    pub max_output: usize,
    /// Grace between `SIGTERM` and `SIGKILL`.
    pub kill_grace: Duration,
}

#[derive(Default)]
struct Capture {
    data: Vec<u8>,
    total: u64,
    truncated: bool,
}

type Shared = Arc<Mutex<Capture>>;

async fn pump<R>(
    mut reader: R,
    capture: Shared,
    limit: usize,
    stream: StreamKind,
    live: Option<mpsc::Sender<OutputChunk>>,
) where
    R: AsyncRead + Unpin,
{
    let mut buf = vec![0u8; 8192];
    loop {
        let n = match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let take = {
            let mut cap = capture.lock().unwrap_or_else(PoisonError::into_inner);
            cap.total = cap.total.saturating_add(n as u64);
            let room = limit.saturating_sub(cap.data.len());
            let take = n.min(room);
            cap.data.extend_from_slice(&buf[..take]);
            if take < n {
                cap.truncated = true;
            }
            take
        };
        if take > 0
            && let Some(tx) = &live
        {
            // Lossy by design: the captured output is authoritative.
            let _ = tx.try_send(OutputChunk {
                stream,
                data: buf[..take].to_vec(),
            });
        }
    }
}

/// Kills the process group when dropped while armed.
struct TreeGuard {
    pid: Option<u32>,
    armed: bool,
}

impl Drop for TreeGuard {
    fn drop(&mut self) {
        if self.armed
            && let Some(pid) = self.pid
        {
            let _ = sys::signal_group(pid, Signal::Kill);
        }
    }
}

/// Terminate a child's process tree: polite signal, wait `grace`, force kill.
/// Always reaps the leader and sweeps the group afterwards.
pub(crate) async fn terminate_tree(
    child: &mut Child,
    pid: Option<u32>,
    grace: Duration,
) -> std::io::Result<ExitStatus> {
    if let Some(pid) = pid {
        sys::signal_group(pid, Signal::Terminate)?;
    }
    let status = match tokio::time::timeout(grace, child.wait()).await {
        Ok(status) => status?,
        Err(_) => {
            if let Some(pid) = pid {
                let _ = sys::signal_group(pid, Signal::Kill);
            }
            let _ = child.start_kill();
            child.wait().await?
        }
    };
    if let Some(pid) = pid {
        // Descendants that ignored SIGTERM.
        let _ = sys::signal_group(pid, Signal::Kill);
    }
    Ok(status)
}

#[cfg(unix)]
fn signal_of(status: &ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(not(unix))]
fn signal_of(_status: &ExitStatus) -> Option<i32> {
    None
}

/// Run `request` to completion, timeout or cancellation.
///
/// # Errors
/// `Spawn` when the program cannot be started; `Io` for wait failures.
pub async fn run_command(request: RunRequest, ctx: &ExecContext) -> Result<CommandOutput> {
    let started = Instant::now();
    let mut cmd = Command::new(&request.program);
    cmd.args(&request.args)
        .env_clear()
        .envs(&request.env)
        .stdin(if request.stdin.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = &request.cwd {
        cmd.current_dir(cwd);
    }
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd.spawn().map_err(|source| ExecutionError::Spawn {
        program: request.program.clone(),
        source,
    })?;
    let pid = child.id();
    let mut guard = TreeGuard { pid, armed: true };

    let stdout_cap: Shared = Shared::default();
    let stderr_cap: Shared = Shared::default();
    let mut tasks: JoinSet<()> = JoinSet::new();
    if let (Some(mut stdin), Some(data)) = (child.stdin.take(), request.stdin.clone()) {
        tasks.spawn(async move {
            // The child may exit without reading everything; that is not an
            // error for the caller.
            let _ = stdin.write_all(&data).await;
            let _ = stdin.shutdown().await;
        });
    }
    if let Some(out) = child.stdout.take() {
        tasks.spawn(pump(
            out,
            Arc::clone(&stdout_cap),
            request.max_output,
            StreamKind::Stdout,
            ctx.output.clone(),
        ));
    }
    if let Some(err) = child.stderr.take() {
        tasks.spawn(pump(
            err,
            Arc::clone(&stderr_cap),
            request.max_output,
            StreamKind::Stderr,
            ctx.output.clone(),
        ));
    }

    let deadline = async {
        match request.timeout {
            Some(t) => tokio::time::sleep(t).await,
            None => std::future::pending().await,
        }
    };

    let (termination, status) = tokio::select! {
        biased;
        status = child.wait() => (Termination::Exited, status),
        () = ctx.cancel.cancelled() => (
            Termination::Cancelled,
            terminate_tree(&mut child, pid, request.kill_grace).await,
        ),
        () = deadline => (
            Termination::TimedOut,
            terminate_tree(&mut child, pid, request.kill_grace).await,
        ),
    };
    let status = status.map_err(|e| ExecutionError::io_bare("wait", e))?;

    // Sweep descendants that outlived the leader, then stop guarding.
    if let Some(pid) = pid {
        let _ = sys::signal_group(pid, Signal::Kill);
    }
    guard.armed = false;

    let drained = tokio::time::timeout(DRAIN_GRACE, async {
        while tasks.join_next().await.is_some() {}
    })
    .await;
    if drained.is_err() {
        tasks.abort_all();
    }

    let take = |shared: &Shared| {
        let cap = shared.lock().unwrap_or_else(PoisonError::into_inner);
        (
            String::from_utf8_lossy(&cap.data).into_owned(),
            cap.truncated,
            cap.total,
        )
    };
    let (stdout, stdout_truncated, stdout_total_bytes) = take(&stdout_cap);
    let (stderr, stderr_truncated, stderr_total_bytes) = take(&stderr_cap);

    Ok(CommandOutput {
        termination,
        exit_code: status.code(),
        signal: signal_of(&status),
        stdout,
        stderr,
        stdout_truncated,
        stderr_truncated,
        stdout_total_bytes,
        stderr_total_bytes,
        duration: started.elapsed(),
    })
}
