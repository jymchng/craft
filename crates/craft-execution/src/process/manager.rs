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
//! When [`ManagerConfig::spill_dir`] is set, every chunk is also appended to
//! a durable log, `<spill_dir>/<process-id>/` (see
//! [`log_file`](super::log_file)): framed JSON lines carrying offset, stream
//! and redacted text, bounded to about [`ManagerConfig::spill_max_bytes`] by
//! a two-segment ring (older output is discarded and reported as
//! `missed_bytes`). [`ProcessManager::read_logs`] pages through it by byte
//! offset, also for processes the manager has forgotten or evicted, and after
//! a daemon restart. A write failure disables the durable log for that
//! process (one warning) and reads fall back to the ring buffer. The manager
//! never deletes log directories: retention is applied by the daemon at
//! startup with [`sweep_logs`](super::sweep_logs).
//!
//! Both output pumps of a process publish under one per-process async mutex,
//! held from the moment a chunk receives its offset (in [`LogBuffer::push`])
//! until it has been broadcast, appended to the durable log and emitted. So
//! the durable log, the live broadcast and the event sink all see chunks in
//! offset order. The cost is that the two streams of one process are written
//! one chunk at a time; a slow disk slows both pumps, which in turn applies
//! pipe backpressure to the process instead of buffering without bound.
//!
//! # Shutdown
//!
//! [`ProcessManager::shutdown`] stops accepting new processes, cancels the
//! supervisors, which then terminate (`SIGTERM`, grace, `SIGKILL`) or detach
//! each process according to its [`OnShutdown`] policy, bounded by a deadline.
//! Detaching a local process closes its output pipes, so a detached process
//! that writes to stdout may receive `SIGPIPE`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use craft_config::ProcessShutdownPolicy;
use craft_domain::clock::{Clock, SystemClock};
use craft_domain::entities::{ErrorInfo, ProcessRecord};
use craft_domain::ids::{ProcessId, RuntimeId, SessionId};
use craft_domain::state::ProcessStatus;
use craft_observability::Redactor;
use tokio::io::AsyncReadExt;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::event::{ProcessEvent, ProcessEventSink};
use super::log::{LineAssembler, LogBuffer, LogChunk, LogSlice};
use super::log_file::{LogFileWriter, LogRead, process_log_dir, read_log};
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
    /// When set, every output chunk is also appended to a durable,
    /// offset-addressable log in `<dir>/<process-id>/` (directory mode `0700`,
    /// files `0600` on Unix). See [`log_file`](super::log_file).
    pub spill_dir: Option<PathBuf>,
    /// Approximate on-disk bound of each process's durable log; older output
    /// is discarded beyond it. Only used with [`ManagerConfig::spill_dir`].
    pub spill_max_bytes: u64,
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
            spill_max_bytes: 8 * 1024 * 1024,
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
    /// The durable log directory, when spilling is configured.
    log_dir: Option<PathBuf>,
    /// Whether the durable log is complete so far: false before it is open,
    /// if opening it failed or after a write failure.
    spill_active: Arc<AtomicBool>,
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
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            builder
                .create(dir)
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
        let log_dir = inner
            .config
            .spill_dir
            .as_deref()
            .map(|d| process_log_dir(d, id));
        let spill_active = Arc::new(AtomicBool::new(false));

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
                    log_dir,
                    spill_active: Arc::clone(&spill_active),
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

        let spill = match &inner.config.spill_dir {
            Some(dir) => open_log_writer(dir, id, inner.config.spill_max_bytes).await,
            None => None,
        };
        spill_active.store(spill.is_some(), Ordering::Release);
        let sup = Supervisor {
            inner: Arc::clone(inner),
            id,
            log,
            live,
            spill,
            spill_active,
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

    /// The durable log directory of a known process, when spilling is
    /// configured. It exists once the process has started (unless creating
    /// it failed).
    ///
    /// # Errors
    /// `ProcessNotFound`.
    pub fn spill_path(&self, id: ProcessId) -> Result<Option<PathBuf>> {
        let st = self.inner.state();
        st.entries
            .get(&id)
            .map(|e| e.log_dir.clone())
            .ok_or_else(|| ExecutionError::ProcessNotFound(id.to_string()))
    }

    /// The configured directory of durable process logs
    /// ([`ManagerConfig::spill_dir`]).
    #[must_use]
    pub fn log_dir(&self) -> Option<&Path> {
        self.inner.config.spill_dir.as_deref()
    }

    /// Page through a process's output by byte offset: chunks at or after
    /// `offset`, at most `max_bytes` of text, optionally of one stream only
    /// (other chunks are skipped but `next_offset` still advances past them).
    ///
    /// Reads the durable log when spilling is configured, which also works
    /// for processes this manager no longer knows (forgotten, evicted, or
    /// started before a daemon restart) as long as their directory exists.
    /// Otherwise, or when the durable log of a known process is incomplete
    /// (it could not be opened or a write failed), reads the in-memory ring
    /// buffer, whose `end_offset` is [`LogBuffer::total_bytes`]. File reads
    /// run on the blocking thread pool.
    ///
    /// # Errors
    /// `ProcessNotFound` when neither the manager nor a log directory knows
    /// the id; I/O errors reading the durable log.
    pub async fn read_logs(
        &self,
        id: ProcessId,
        offset: u64,
        max_bytes: usize,
        stream: Option<StreamKind>,
    ) -> Result<LogRead> {
        let known = {
            let st = self.inner.state();
            st.entries
                .get(&id)
                .map(|e| (Arc::clone(&e.log), e.spill_active.load(Ordering::Acquire)))
        };
        let files_complete = known.as_ref().is_none_or(|(_, active)| *active);
        if let Some(dir) = self.log_dir()
            && files_complete
        {
            let dir = dir.to_path_buf();
            let path = process_log_dir(&dir, id).display().to_string();
            let read =
                tokio::task::spawn_blocking(move || read_log(&dir, id, offset, max_bytes, stream))
                    .await
                    .map_err(|e| {
                        ExecutionError::io("read_log", path.clone(), std::io::Error::other(e))
                    })?
                    .map_err(|e| ExecutionError::io("read_log", path, e))?;
            if let Some(read) = read {
                return Ok(read);
            }
        }
        let (log, _) = known.ok_or_else(|| ExecutionError::ProcessNotFound(id.to_string()))?;
        Ok(LogRead {
            slice: log.since_filtered(offset, max_bytes, stream),
            end_offset: log.total_bytes(),
        })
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

async fn open_log_writer(dir: &Path, id: ProcessId, max_bytes: u64) -> Option<LogFileWriter> {
    match LogFileWriter::open(dir, id, max_bytes).await {
        Ok(writer) => Some(writer),
        Err(error) => {
            tracing::warn!(
                path = %process_log_dir(dir, id).display(),
                %error,
                "cannot create durable process log; spilling disabled"
            );
            None
        }
    }
}

/// Per-process output pump context, shared by the stdout and stderr pumps.
struct Pump {
    id: ProcessId,
    log: Arc<LogBuffer>,
    live: broadcast::Sender<LogChunk>,
    inner: Arc<Inner>,
    /// The durable log (`None` when not configured or after a failure).
    /// Holding this lock across offset assignment and every delivery is what
    /// keeps all outputs in offset order; see the module documentation.
    publish: tokio::sync::Mutex<Option<LogFileWriter>>,
    spill_active: Arc<AtomicBool>,
}

impl Pump {
    async fn publish(&self, stream: StreamKind, raw: String) {
        let text = self.inner.redact(&raw);
        let mut spill = self.publish.lock().await;
        // The offset is assigned under the publish lock, so the other pump
        // cannot append a later offset to the durable log before this one.
        let chunk = self.log.push(stream, text);
        // No receivers is fine; lagging receivers are handled by broadcast.
        let _ = self.live.send(chunk.clone());
        if let Some(writer) = spill.as_mut()
            && let Err(error) = writer.append(&chunk).await
        {
            *spill = None;
            self.spill_active.store(false, Ordering::Release);
            tracing::warn!(
                process_id = %self.id,
                %error,
                "durable process log write failed; spilling disabled"
            );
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
    spill: Option<LogFileWriter>,
    spill_active: Arc<AtomicBool>,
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

    async fn run(
        mut self,
        mut handle: Box<dyn ProcessHandle>,
        mut control: mpsc::Receiver<Control>,
    ) {
        let pump = Arc::new(Pump {
            id: self.id,
            log: Arc::clone(&self.log),
            live: self.live.clone(),
            inner: Arc::clone(&self.inner),
            publish: tokio::sync::Mutex::new(self.spill.take()),
            spill_active: Arc::clone(&self.spill_active),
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
