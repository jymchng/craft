//! The process manager: ownership and supervision of long-running processes.
//!
//! # Ownership
//!
//! The manager owns, for every process: the [`ProcessHandle`] (inside a
//! supervisor task), the bounded log buffer, the live-output broadcast and the
//! lifecycle record. Supervisor tasks live in a `JoinSet` owned by the manager
//! and are governed by one `CancellationToken`. **No client reference exists
//! anywhere in this module**, so a client disconnecting can never stop a
//! process; only an explicit `stop`, `restart`, `signal`, `shutdown` or the
//! manager being dropped can.
//!
//! # Lifecycle
//!
//! `Starting -> Running -> (Stopping) -> Exited | Terminated | Failed`, using
//! the transition table of [`craft_domain::state::ProcessStatus`]. A restart
//! creates a **new** record. After a daemon restart the previous manager's
//! live records are reconciled to `Lost` with [`ProcessManager::reconcile`].
//!
//! # Output
//!
//! Each stream is read line-wise (partial lines are flushed after
//! [`ManagerConfig::flush_idle`]), redacted, appended to the ring buffer
//! ([`LogBuffer`]), broadcast live and delivered to the event sink. The live
//! broadcast has bounded capacity: a subscriber that falls behind receives
//! `RecvError::Lagged(n)` and should resynchronise from
//! [`ProcessManager::logs_since`], which reports evicted bytes explicitly.
//! Nothing ever blocks the process on a slow consumer.
//!
//! # Shutdown
//!
//! [`ProcessManager::shutdown`] stops accepting new processes, cancels the
//! supervisors, which then terminate (`SIGTERM`, grace, `SIGKILL`) or detach
//! each process according to its [`OnShutdown`] policy, bounded by a deadline.
//! Detaching a local process closes its output pipes, so a detached process
//! that writes to stdout may receive `SIGPIPE`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use craft_config::ProcessShutdownPolicy;
use craft_domain::clock::{Clock, SystemClock};
use craft_domain::entities::{ErrorInfo, ProcessRecord};
use craft_domain::ids::{ProcessId, RuntimeId, SessionId};
use craft_domain::state::ProcessStatus;
use craft_observability::Redactor;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::event::{ProcessEvent, ProcessEventSink};
use super::log::{LineAssembler, LogBuffer, LogChunk, LogSlice};
use crate::error::{Capability, ExecutionError, Result};
use crate::executor::{
    ExecContext, Executor, Invocation, OutputReader, PidIdentity, ProcessExit, ProcessHandle,
    ProcessLiveness, ProcessSpec, Signal, StreamKind,
};
use crate::policy::{Actor, ExecutionPolicy};

/// What happens to a process when the manager shuts down (or is dropped).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnShutdown {
    /// Terminate the process tree.
    #[default]
    Terminate,
    /// Abandon supervision and leave the process running. It is reconciled to
    /// `Lost` on the next start because local processes cannot be re-adopted.
    Detach,
}

impl From<ProcessShutdownPolicy> for OnShutdown {
    fn from(policy: ProcessShutdownPolicy) -> Self {
        match policy {
            ProcessShutdownPolicy::Terminate => Self::Terminate,
            ProcessShutdownPolicy::Detach => Self::Detach,
        }
    }
}

/// Manager configuration.
#[derive(Debug, Clone)]
pub struct ManagerConfig {
    /// Bytes of output retained per process.
    pub log_capacity_bytes: usize,
    /// Capacity (in chunks) of the live-output broadcast per process.
    pub broadcast_capacity: usize,
    /// Maximum simultaneously live processes.
    pub max_live_processes: usize,
    /// Finished processes kept for inspection; the oldest are evicted beyond
    /// this.
    pub max_finished_retained: usize,
    /// Grace between `SIGTERM` and `SIGKILL` unless a stop overrides it.
    pub default_stop_grace: Duration,
    /// A partial line idle for this long is published anyway.
    pub flush_idle: Duration,
    /// Time to let output pipes drain after a process ends.
    pub drain_grace: Duration,
    /// When set, every output chunk is also appended to
    /// `<dir>/<process-id>.log` (mode `0600` on Unix).
    pub spill_dir: Option<PathBuf>,
    /// Redactor applied to all published output.
    pub redactor: Arc<Redactor>,
    /// Time source for record timestamps.
    pub clock: Arc<dyn Clock>,
}

impl ManagerConfig {
    /// Defaults with a fresh redactor.
    ///
    /// # Errors
    /// `InvalidInput` if the redactor cannot be built.
    pub fn new() -> Result<Self> {
        let redactor =
            Redactor::new().map_err(|e| ExecutionError::InvalidInput(format!("redactor: {e}")))?;
        Ok(Self::with_redactor(Arc::new(redactor)))
    }

    /// Defaults sharing `redactor`.
    #[must_use]
    pub fn with_redactor(redactor: Arc<Redactor>) -> Self {
        Self {
            log_capacity_bytes: 256 * 1024,
            broadcast_capacity: 256,
            max_live_processes: 32,
            max_finished_retained: 64,
            default_stop_grace: Duration::from_secs(5),
            flush_idle: Duration::from_millis(50),
            drain_grace: Duration::from_millis(500),
            spill_dir: None,
            redactor,
            clock: Arc::new(SystemClock),
        }
    }

    /// Defaults sharing the redactor, clock and kill grace of `policy`.
    #[must_use]
    pub fn for_policy(policy: &ExecutionPolicy) -> Self {
        let mut config = Self::with_redactor(Arc::clone(policy.redactor()));
        config.clock = Arc::clone(policy.clock());
        config.default_stop_grace = policy.limits().kill_grace;
        config
    }
}

/// A request to start a managed process.
#[derive(Debug, Clone)]
pub struct StartRequest {
    /// Runtime starting it.
    pub runtime_id: RuntimeId,
    /// Owning session.
    pub session_id: SessionId,
    /// What to run.
    pub spec: ProcessSpec,
    /// Behaviour at manager shutdown.
    pub on_shutdown: OnShutdown,
    /// Stop grace override.
    pub stop_grace: Option<Duration>,
    /// Attribution for audit records.
    pub actor: Actor,
}

impl StartRequest {
    /// A request with default shutdown behaviour (terminate).
    #[must_use]
    pub fn new(runtime_id: RuntimeId, session_id: SessionId, spec: ProcessSpec) -> Self {
        Self {
            runtime_id,
            session_id,
            spec,
            on_shutdown: OnShutdown::Terminate,
            stop_grace: None,
            actor: Actor::anonymous().in_session(session_id, runtime_id),
        }
    }

    /// Set the shutdown behaviour.
    #[must_use]
    pub const fn on_shutdown(mut self, policy: OnShutdown) -> Self {
        self.on_shutdown = policy;
        self
    }

    /// Override the stop grace.
    #[must_use]
    pub const fn stop_grace(mut self, grace: Duration) -> Self {
        self.stop_grace = Some(grace);
        self
    }
}

/// Outcome of [`ProcessManager::shutdown`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShutdownReport {
    /// Live processes that ended during shutdown.
    pub terminated: Vec<ProcessId>,
    /// Processes left running by policy ([`OnShutdown::Detach`]).
    pub detached: Vec<ProcessId>,
    /// Processes whose supervision did not finish before the deadline; their
    /// state is unknown.
    pub unfinished: Vec<ProcessId>,
}

/// Result of reconciling one persisted record.
#[derive(Debug, Clone, PartialEq)]
pub struct Reconciled {
    /// The record after reconciliation.
    pub record: ProcessRecord,
    /// Whether the record changed (and a `Failed` event was emitted).
    pub changed: bool,
    /// What the OS said about the recorded pid.
    pub liveness: ProcessLiveness,
    /// The recorded process may still be running as an orphan (pid alive and
    /// identity verified, or alive but unverifiable). It is **not** adopted.
    pub orphan_possibly_alive: bool,
}

enum Control {
    Signal {
        signal: Signal,
        reply: oneshot::Sender<Result<()>>,
    },
    Stop {
        grace: Option<Duration>,
    },
}

struct Entry {
    record: ProcessRecord,
    request: StartRequest,
    log: Arc<LogBuffer>,
    live: broadcast::Sender<LogChunk>,
    control: mpsc::Sender<Control>,
    done: watch::Receiver<bool>,
    detached: bool,
    spill_path: Option<PathBuf>,
}

#[derive(Default)]
struct State {
    entries: HashMap<ProcessId, Entry>,
    rejecting: bool,
}

struct Inner {
    executor: Arc<dyn Executor>,
    config: ManagerConfig,
    sink: Arc<dyn ProcessEventSink>,
    cancel: CancellationToken,
    state: Mutex<State>,
    tasks: Mutex<JoinSet<()>>,
    shutdown_deadline: Mutex<Option<Instant>>,
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn redact(&self, text: &str) -> String {
        self.config.redactor.redact_str(text).into_owned()
    }
}

/// Owns and supervises long-running processes. See the module documentation.
pub struct ProcessManager {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for ProcessManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let st = self.inner.state();
        f.debug_struct("ProcessManager")
            .field("executor", self.inner.executor.id())
            .field("processes", &st.entries.len())
            .finish_non_exhaustive()
    }
}

impl Drop for ProcessManager {
    fn drop(&mut self) {
        // Dropping the manager without `shutdown` still honours each
        // process's `OnShutdown` policy: supervisors observe the cancellation.
        self.inner.cancel.cancel();
    }
}

impl ProcessManager {
    /// Create a manager over `executor`.
    ///
    /// # Errors
    /// [`ExecutionError::Unsupported`] when the executor has no process
    /// backend.
    pub fn new(
        executor: Arc<dyn Executor>,
        sink: Arc<dyn ProcessEventSink>,
        config: ManagerConfig,
    ) -> Result<Self> {
        if executor.processes().is_none() {
            return Err(ExecutionError::unsupported(Capability::Processes));
        }
        if let Some(dir) = &config.spill_dir {
            std::fs::create_dir_all(dir)
                .map_err(|e| ExecutionError::io("create_dir", dir.display().to_string(), e))?;
        }
        Ok(Self {
            inner: Arc::new(Inner {
                executor,
                config,
                sink,
                cancel: CancellationToken::new(),
                state: Mutex::new(State::default()),
                tasks: Mutex::new(JoinSet::new()),
                shutdown_deadline: Mutex::new(None),
            }),
        })
    }

    /// Start a process.
    ///
    /// Returns the `Running` record; a `Started` event has been emitted. On a
    /// spawn failure the record is `Failed`, a `Failed` event is emitted and
    /// the error is returned.
    ///
    /// # Errors
    /// `InvalidState` when shutting down, `LimitExceeded` at the live-process
    /// limit, plus anything the backend reports.
    pub async fn start(&self, request: StartRequest) -> Result<ProcessRecord> {
        let inner = &self.inner;
        let now = inner.config.clock.now();
        let (command, arguments) = match &request.spec.invocation {
            Invocation::Argv { argv } => (
                argv.first().cloned().unwrap_or_default(),
                argv.iter().skip(1).cloned().collect(),
            ),
            Invocation::Shell { script } => (
                request.spec.invocation.program().to_owned(),
                vec!["-c".to_owned(), script.clone()],
            ),
        };
        let cwd = request
            .spec
            .cwd
            .as_ref()
            .map_or_else(|| ".".to_owned(), |p| p.display().to_string());
        // Command lines may carry secrets; the record stores the redacted form.
        let record = ProcessRecord::new(
            request.runtime_id,
            request.session_id,
            inner.redact(&command),
            arguments.iter().map(|a| inner.redact(a)).collect(),
            cwd,
            Some(*inner.executor.id()),
            now,
        )?;
        let id = record.id;
        let log = Arc::new(LogBuffer::new(inner.config.log_capacity_bytes));
        let (live, _) = broadcast::channel(inner.config.broadcast_capacity.max(1));
        let (control_tx, control_rx) = mpsc::channel(8);
        let (done_tx, done_rx) = watch::channel(false);
        let spill_path = inner
            .config
            .spill_dir
            .as_ref()
            .map(|d| d.join(format!("{id}.log")));

        {
            let mut st = inner.state();
            if st.rejecting || inner.cancel.is_cancelled() {
                return Err(ExecutionError::InvalidState(
                    "process manager is shutting down".to_owned(),
                ));
            }
            let live_count = st
                .entries
                .values()
                .filter(|e| e.record.status.is_live() && !e.detached)
                .count();
            if live_count >= inner.config.max_live_processes {
                return Err(ExecutionError::LimitExceeded {
                    limit: "max_live_processes",
                    max: inner.config.max_live_processes as u64,
                });
            }
            st.entries.insert(
                id,
                Entry {
                    record: record.clone(),
                    request: request.clone(),
                    log: Arc::clone(&log),
                    live: live.clone(),
                    control: control_tx,
                    done: done_rx,
                    detached: false,
                    spill_path: spill_path.clone(),
                },
            );
            Self::evict_finished(&mut st, inner.config.max_finished_retained);
        }

        let ctx = ExecContext::new().with_actor(request.actor.clone());
        let backend = inner
            .executor
            .processes()
            .ok_or(ExecutionError::unsupported(Capability::Processes))?;
        let handle = match backend.start_process(request.spec.clone(), &ctx).await {
            Ok(handle) => handle,
            Err(error) => {
                let failed = self.fail_start(id, &error);
                let _ = done_tx.send(true);
                if let Some(record) = failed {
                    inner.sink.emit(ProcessEvent::Failed {
                        record,
                        reason: inner.redact(&error.to_string()),
                    });
                }
                return Err(error);
            }
        };

        let pid = handle.pid();
        let running = {
            let mut st = inner.state();
            let Some(entry) = st.entries.get_mut(&id) else {
                return Err(ExecutionError::ProcessNotFound(id.to_string()));
            };
            entry
                .record
                .mark_running(pid.unwrap_or(0), inner.config.clock.now())?;
            if pid.is_none() {
                entry.record.pid = None;
            }
            entry.record.clone()
        };
        inner.sink.emit(ProcessEvent::Started {
            record: running.clone(),
        });

        let spill = open_spill(spill_path.as_deref()).await;
        let sup = Supervisor {
            inner: Arc::clone(inner),
            id,
            log,
            live,
            spill,
            on_shutdown: request.on_shutdown,
            stop_grace: request
                .stop_grace
                .unwrap_or(inner.config.default_stop_grace),
            done_tx,
        };
        inner
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .spawn(sup.run(handle, control_rx));
        Ok(running)
    }

    fn fail_start(&self, id: ProcessId, error: &ExecutionError) -> Option<ProcessRecord> {
        let inner = &self.inner;
        let mut st = inner.state();
        let entry = st.entries.get_mut(&id)?;
        let info = ErrorInfo::new("process.start_failed", inner.redact(&error.to_string()));
        entry
            .record
            .mark_failed(info, inner.config.clock.now())
            .ok()?;
        Some(entry.record.clone())
    }

    fn evict_finished(st: &mut State, keep: usize) {
        let mut finished: Vec<(ProcessId, chrono::DateTime<chrono::Utc>)> = st
            .entries
            .iter()
            .filter(|(_, e)| !e.record.status.is_live())
            .map(|(id, e)| (*id, e.record.created_at))
            .collect();
        if finished.len() <= keep {
            return;
        }
        finished.sort_by_key(|(_, at)| *at);
        let excess = finished.len() - keep;
        for (id, _) in finished.into_iter().take(excess) {
            st.entries.remove(&id);
        }
    }

    fn entry_parts(
        &self,
        id: ProcessId,
    ) -> Result<(
        mpsc::Sender<Control>,
        watch::Receiver<bool>,
        ProcessRecord,
        bool,
    )> {
        let st = self.inner.state();
        let entry = st
            .entries
            .get(&id)
            .ok_or_else(|| ExecutionError::ProcessNotFound(id.to_string()))?;
        Ok((
            entry.control.clone(),
            entry.done.clone(),
            entry.record.clone(),
            entry.detached,
        ))
    }

    /// Stop a process: `SIGTERM` to its tree, wait up to `grace` (default from
    /// the request or the manager), then `SIGKILL`. Returns the final record.
    /// Stopping a finished process returns its record unchanged.
    ///
    /// # Errors
    /// `ProcessNotFound`, or `InvalidState` for a detached process.
    pub async fn stop(&self, id: ProcessId, grace: Option<Duration>) -> Result<ProcessRecord> {
        let (control, mut done, record, detached) = self.entry_parts(id)?;
        if detached {
            return Err(ExecutionError::InvalidState(
                "process was detached and is no longer supervised".to_owned(),
            ));
        }
        if !record.status.is_live() {
            return Ok(record);
        }
        // If the supervisor already finished the send fails; waiting on
        // `done` below still yields the final record.
        let _ = control.send(Control::Stop { grace }).await;
        let _ = done.wait_for(|finished| *finished).await;
        self.inspect(id)
    }

    /// Restart: stop the process (if live) and start a **new** process from
    /// the same request. The old record stays `Terminated`/`Exited`.
    ///
    /// # Errors
    /// As [`ProcessManager::stop`] and [`ProcessManager::start`].
    pub async fn restart(&self, id: ProcessId) -> Result<ProcessRecord> {
        let request = {
            let st = self.inner.state();
            st.entries
                .get(&id)
                .ok_or_else(|| ExecutionError::ProcessNotFound(id.to_string()))?
                .request
                .clone()
        };
        self.stop(id, None).await?;
        self.start(request).await
    }

    /// Deliver a signal to a live process's tree.
    ///
    /// # Errors
    /// `ProcessNotFound`, `InvalidState` when it is not live, backend errors.
    pub async fn signal(&self, id: ProcessId, signal: Signal) -> Result<()> {
        let (control, _done, record, detached) = self.entry_parts(id)?;
        if detached || !record.status.is_live() {
            return Err(ExecutionError::InvalidState(format!(
                "process is {} and cannot be signalled",
                record.status.as_str()
            )));
        }
        let (reply, rx) = oneshot::channel();
        control
            .send(Control::Signal { signal, reply })
            .await
            .map_err(|_| ExecutionError::InvalidState("process already finished".to_owned()))?;
        rx.await
            .map_err(|_| ExecutionError::InvalidState("process already finished".to_owned()))?
    }

    /// Current record of a process.
    ///
    /// # Errors
    /// `ProcessNotFound`.
    pub fn inspect(&self, id: ProcessId) -> Result<ProcessRecord> {
        self.entry_parts(id).map(|(_, _, record, _)| record)
    }

    /// All known records (live and retained finished), oldest first.
    #[must_use]
    pub fn list(&self) -> Vec<ProcessRecord> {
        let st = self.inner.state();
        let mut records: Vec<ProcessRecord> =
            st.entries.values().map(|e| e.record.clone()).collect();
        records.sort_by_key(|r| (r.created_at, r.id));
        records
    }

    /// Wait until the process is no longer supervised (exited, terminated,
    /// failed or detached) and return its record.
    ///
    /// # Errors
    /// `ProcessNotFound`.
    pub async fn wait(&self, id: ProcessId) -> Result<ProcessRecord> {
        let (_, mut done, _, _) = self.entry_parts(id)?;
        let _ = done.wait_for(|finished| *finished).await;
        self.inspect(id)
    }

    /// Output at or after `offset` (at most `max_bytes`).
    ///
    /// # Errors
    /// `ProcessNotFound`.
    pub fn logs_since(&self, id: ProcessId, offset: u64, max_bytes: usize) -> Result<LogSlice> {
        let st = self.inner.state();
        st.entries
            .get(&id)
            .map(|e| e.log.since(offset, max_bytes))
            .ok_or_else(|| ExecutionError::ProcessNotFound(id.to_string()))
    }

    /// The last `max_bytes` of output.
    ///
    /// # Errors
    /// `ProcessNotFound`.
    pub fn logs_tail(&self, id: ProcessId, max_bytes: usize) -> Result<LogSlice> {
        let st = self.inner.state();
        st.entries
            .get(&id)
            .map(|e| e.log.tail(max_bytes))
            .ok_or_else(|| ExecutionError::ProcessNotFound(id.to_string()))
    }

    /// Subscribe to live output. See the module documentation for the lag
    /// policy.
    ///
    /// # Errors
    /// `ProcessNotFound`.
    pub fn subscribe(&self, id: ProcessId) -> Result<broadcast::Receiver<LogChunk>> {
        let st = self.inner.state();
        st.entries
            .get(&id)
            .map(|e| e.live.subscribe())
            .ok_or_else(|| ExecutionError::ProcessNotFound(id.to_string()))
    }

    /// Path of the spill file, when spilling is configured.
    ///
    /// # Errors
    /// `ProcessNotFound`.
    pub fn spill_path(&self, id: ProcessId) -> Result<Option<PathBuf>> {
        let st = self.inner.state();
        st.entries
            .get(&id)
            .map(|e| e.spill_path.clone())
            .ok_or_else(|| ExecutionError::ProcessNotFound(id.to_string()))
    }

    /// Forget a finished process (drops its log buffer).
    ///
    /// # Errors
    /// `ProcessNotFound`, or `InvalidState` if it is still live.
    pub fn forget(&self, id: ProcessId) -> Result<()> {
        let mut st = self.inner.state();
        let entry = st
            .entries
            .get(&id)
            .ok_or_else(|| ExecutionError::ProcessNotFound(id.to_string()))?;
        if entry.record.status.is_live() && !entry.detached {
            return Err(ExecutionError::InvalidState(
                "process is still live".to_owned(),
            ));
        }
        st.entries.remove(&id);
        Ok(())
    }

    /// Reconcile persisted records against the OS after a restart.
    ///
    /// Records in a live status that this manager does not supervise are
    /// stale: the previous daemon's processes cannot be re-adopted by a local
    /// backend. Each is marked `Lost` (or `Failed` if it never got a pid) and
    /// a `Failed` event is emitted. The OS is consulted (pid existence, and
    /// start time on Linux to detect pid reuse) only to report whether an
    /// orphan may still be running; nothing is signalled.
    pub async fn reconcile(&self, known: &[ProcessRecord]) -> Vec<Reconciled> {
        let supervised: Vec<ProcessId> = {
            let st = self.inner.state();
            st.entries
                .iter()
                .filter(|(_, e)| e.record.status.is_live() && !e.detached)
                .map(|(id, _)| *id)
                .collect()
        };
        let mut out = Vec::new();
        for original in known {
            if !original.status.is_live() || supervised.contains(&original.id) {
                continue;
            }
            let liveness = match (original.pid, self.inner.executor.processes()) {
                (Some(pid), Some(backend)) => {
                    backend
                        .inspect_pid(PidIdentity {
                            pid,
                            started_at: original.started_at,
                        })
                        .await
                }
                _ => ProcessLiveness::Unknown,
            };
            let orphan_possibly_alive = matches!(
                liveness,
                ProcessLiveness::Alive | ProcessLiveness::AliveUnverified
            );
            let mut record = original.clone();
            let now = self.inner.config.clock.now();
            let (changed, reason) = match record.status {
                ProcessStatus::Starting => {
                    let r = record
                        .mark_failed(
                            ErrorInfo::new(
                                "process.lost",
                                "supervisor restarted before the process was running",
                            ),
                            now,
                        )
                        .is_ok();
                    (r, "never reached running; supervisor restarted")
                }
                ProcessStatus::Lost => (false, "already lost"),
                _ => {
                    let r = record.mark_lost().is_ok();
                    (
                        r,
                        match liveness {
                            ProcessLiveness::Gone => "lost: process no longer exists",
                            ProcessLiveness::PidReused => "lost: pid was reused by another process",
                            ProcessLiveness::Alive | ProcessLiveness::AliveUnverified => {
                                "lost: supervisor restarted; process may still be running as an orphan"
                            }
                            ProcessLiveness::Unknown => "lost: supervisor restarted",
                        },
                    )
                }
            };
            if changed {
                self.inner.sink.emit(ProcessEvent::Failed {
                    record: record.clone(),
                    reason: reason.to_owned(),
                });
            }
            out.push(Reconciled {
                record,
                changed,
                liveness,
                orphan_possibly_alive,
            });
        }
        out
    }

    /// Shut down: reject new starts, cancel every supervisor (which
    /// terminates or detaches its process according to [`OnShutdown`]), and
    /// wait at most `deadline`. Supervisors still running at the deadline are
    /// aborted and reported as unfinished; their processes' state is unknown.
    pub async fn shutdown(&self, deadline: Duration) -> ShutdownReport {
        let inner = &self.inner;
        let live_before: Vec<ProcessId> = {
            let mut st = inner.state();
            st.rejecting = true;
            st.entries
                .iter()
                .filter(|(_, e)| e.record.status.is_live() && !e.detached)
                .map(|(id, _)| *id)
                .collect()
        };
        *inner
            .shutdown_deadline
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now() + deadline);
        inner.cancel.cancel();

        let mut set =
            std::mem::take(&mut *inner.tasks.lock().unwrap_or_else(PoisonError::into_inner));
        let drained =
            tokio::time::timeout(deadline, async { while set.join_next().await.is_some() {} })
                .await;
        if drained.is_err() {
            set.abort_all();
            while set.join_next().await.is_some() {}
        }

        let st = inner.state();
        let mut report = ShutdownReport::default();
        for id in live_before {
            match st.entries.get(&id) {
                Some(e) if e.detached => report.detached.push(id),
                Some(e) if e.record.status.is_live() => report.unfinished.push(id),
                _ => report.terminated.push(id),
            }
        }
        report
    }
}

type SpillFile = Arc<tokio::sync::Mutex<tokio::fs::File>>;

async fn open_spill(path: Option<&std::path::Path>) -> Option<SpillFile> {
    let path = path?;
    let mut options = tokio::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    options.mode(0o600);
    match options.open(path).await {
        Ok(file) => Some(Arc::new(tokio::sync::Mutex::new(file))),
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "cannot open process spill file; spilling disabled");
            None
        }
    }
}

/// Per-process output pump context.
struct Pump {
    id: ProcessId,
    log: Arc<LogBuffer>,
    live: broadcast::Sender<LogChunk>,
    inner: Arc<Inner>,
    spill: Option<SpillFile>,
    spill_failed: AtomicBool,
}

impl Pump {
    async fn publish(&self, stream: StreamKind, raw: String) {
        let text = self.inner.redact(&raw);
        let chunk = self.log.push(stream, text);
        // No receivers is fine; lagging receivers are handled by broadcast.
        let _ = self.live.send(chunk.clone());
        if let Some(spill) = &self.spill
            && !self.spill_failed.load(Ordering::Relaxed)
        {
            let mut file = spill.lock().await;
            let written = match file.write_all(chunk.text.as_bytes()).await {
                // tokio files buffer internally; flush so readers see the data.
                Ok(()) => file.flush().await,
                Err(e) => Err(e),
            };
            if let Err(error) = written {
                self.spill_failed.store(true, Ordering::Relaxed);
                tracing::warn!(%error, "process spill write failed; spilling disabled");
            }
        }
        self.inner.sink.emit(ProcessEvent::Output {
            process_id: self.id,
            offset: chunk.offset,
            stream,
            text: chunk.text,
        });
    }

    async fn run(self: Arc<Self>, mut reader: OutputReader, stream: StreamKind) {
        let flush_idle = self.inner.config.flush_idle;
        let mut assembler = LineAssembler::default();
        let mut buf = vec![0u8; 8192];
        loop {
            let read = if assembler.has_pending() {
                match tokio::time::timeout(flush_idle, reader.read(&mut buf)).await {
                    Ok(read) => read,
                    Err(_) => {
                        if let Some(text) = assembler.flush_idle() {
                            self.publish(stream, text).await;
                        }
                        continue;
                    }
                }
            } else {
                reader.read(&mut buf).await
            };
            match read {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Some(text) = assembler.feed(&buf[..n]) {
                        self.publish(stream, text).await;
                    }
                }
            }
        }
        if let Some(text) = assembler.finish() {
            self.publish(stream, text).await;
        }
    }
}

/// The task that owns one process from spawn to exit.
struct Supervisor {
    inner: Arc<Inner>,
    id: ProcessId,
    log: Arc<LogBuffer>,
    live: broadcast::Sender<LogChunk>,
    spill: Option<SpillFile>,
    on_shutdown: OnShutdown,
    stop_grace: Duration,
    done_tx: watch::Sender<bool>,
}

enum Ended {
    Exit(Result<ProcessExit>),
    Detached,
}

impl Supervisor {
    fn mark_stopping(&self) {
        let mut st = self.inner.state();
        if let Some(entry) = st.entries.get_mut(&self.id) {
            let _ = entry.record.request_stop();
        }
    }

    fn shutdown_grace(&self) -> Duration {
        let deadline = *self
            .inner
            .shutdown_deadline
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // Leave half of the remaining time for the forced kill, reaping and
        // output draining so the whole shutdown fits the deadline.
        deadline.map_or(self.stop_grace, |d| {
            self.stop_grace
                .min(d.saturating_duration_since(Instant::now()) / 2)
        })
    }

    async fn run(self, mut handle: Box<dyn ProcessHandle>, mut control: mpsc::Receiver<Control>) {
        let pump = Arc::new(Pump {
            id: self.id,
            log: Arc::clone(&self.log),
            live: self.live.clone(),
            inner: Arc::clone(&self.inner),
            spill: self.spill.clone(),
            spill_failed: AtomicBool::new(false),
        });
        let output = handle.take_output();
        let mut pumps: JoinSet<()> = JoinSet::new();
        if let Some(stdout) = output.stdout {
            pumps.spawn(Arc::clone(&pump).run(stdout, StreamKind::Stdout));
        }
        if let Some(stderr) = output.stderr {
            pumps.spawn(Arc::clone(&pump).run(stderr, StreamKind::Stderr));
        }

        let mut stop_requested = false;
        let ended = loop {
            tokio::select! {
                result = handle.wait() => break Ended::Exit(result),
                command = control.recv() => match command {
                    Some(Control::Signal { signal, reply }) => {
                        let _ = reply.send(handle.signal(signal).await);
                    }
                    Some(Control::Stop { grace }) => {
                        stop_requested = true;
                        self.mark_stopping();
                        let grace = grace.unwrap_or(self.stop_grace);
                        break Ended::Exit(handle.terminate(grace).await);
                    }
                    // All senders gone means the manager entry was dropped.
                    None => {
                        stop_requested = true;
                        self.mark_stopping();
                        break Ended::Exit(handle.terminate(self.stop_grace).await);
                    }
                },
                () = self.inner.cancel.cancelled() => match self.on_shutdown {
                    OnShutdown::Terminate => {
                        stop_requested = true;
                        self.mark_stopping();
                        let grace = self.shutdown_grace();
                        break Ended::Exit(handle.terminate(grace).await);
                    }
                    OnShutdown::Detach => break Ended::Detached,
                },
            }
        };

        match ended {
            Ended::Detached => {
                pumps.abort_all();
                handle.detach();
                {
                    let mut st = self.inner.state();
                    if let Some(entry) = st.entries.get_mut(&self.id) {
                        entry.detached = true;
                    }
                }
                let _ = self.done_tx.send(true);
            }
            Ended::Exit(result) => {
                let drained = tokio::time::timeout(self.inner.config.drain_grace, async {
                    while pumps.join_next().await.is_some() {}
                })
                .await;
                if drained.is_err() {
                    pumps.abort_all();
                }
                self.finalize(result, stop_requested);
                let _ = self.done_tx.send(true);
            }
        }
    }

    fn finalize(&self, result: Result<ProcessExit>, stop_requested: bool) {
        let inner = &self.inner;
        let now = inner.config.clock.now();
        let event = {
            let mut st = inner.state();
            let Some(entry) = st.entries.get_mut(&self.id) else {
                return;
            };
            let record = &mut entry.record;
            match result {
                Ok(exit) => {
                    record.exit_code = exit.code;
                    if stop_requested || exit.signal.is_some() {
                        match record.mark_terminated(exit.signal, now) {
                            Ok(()) => ProcessEvent::Terminated {
                                record: record.clone(),
                            },
                            Err(e) => {
                                tracing::error!(error = %e, "invalid process transition");
                                return;
                            }
                        }
                    } else {
                        match record.mark_exited(exit.code.unwrap_or(-1), now) {
                            Ok(()) => ProcessEvent::Exited {
                                record: record.clone(),
                            },
                            Err(e) => {
                                tracing::error!(error = %e, "invalid process transition");
                                return;
                            }
                        }
                    }
                }
                Err(error) => {
                    let reason = inner.redact(&error.to_string());
                    let info = ErrorInfo::new("process.supervision_failed", reason.clone());
                    match record.mark_failed(info, now) {
                        Ok(()) => ProcessEvent::Failed {
                            record: record.clone(),
                            reason,
                        },
                        Err(e) => {
                            tracing::error!(error = %e, "invalid process transition");
                            return;
                        }
                    }
                }
            }
        };
        inner.sink.emit(event);
    }
}
