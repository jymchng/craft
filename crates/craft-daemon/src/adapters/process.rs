//! Managed processes: [`ManagedProcessControl`] (the server's
//! `ProcessControl` port over `craft_execution::ProcessManager`) and
//! [`ProcessEventRecorder`] (persists process lifecycle).
//!
//! # Ownership
//!
//! The `ProcessManager` supervises the OS processes and is shut down by the
//! runtime supervisor according to `[shutdown] process_policy`. It reports
//! lifecycle through a bounded channel; the recorder is one daemon-owned task
//! that turns those reports into the durable `ProcessRecord` and `process.*`
//! events. Records are plain rows (`ProcessRepo` is not part of a
//! `WriteBatch`), so a record and its event are two commits: the record is
//! written first and the event append is idempotent, so a crash in between
//! loses at most the event, never the state.
//!
//! `process.output` is **not** persisted: output stays in the manager's
//! bounded log buffer (and its optional spill file), and persisting every
//! chunk would let one chatty process flood a session's event log. The
//! recorder offers each chunk to the subscription hub's `EphemeralSink`
//! instead (ADR 0015): streaming subscribers of the session receive it live in
//! `stream.notify`, with `stream_seq` counting the process's chunks from 1 and
//! `offset` the manager's byte offset of the chunk in the process's output.
//! No fencing token is involved: managed processes belong to the daemon
//! (control plane), not to a worker, and the recorder only forwards what the
//! manager itself reported for a process it started in that session.
//!
//! # Security
//!
//! * Every command is authorized against the session it names; reads of other
//!   sessions' processes answer `not_found`.
//! * The working directory must lie inside the session's workspace; the
//!   executor's path guard enforces it again.
//! * Commands are `argv` only (no shell), the environment is the executor's
//!   filtered environment, and the client cannot add variables.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use std::collections::HashMap;

use craft_application::ports::{AppendOptions, EphemeralEvent, EphemeralSink, PortError};
use craft_application::services::{Principal, ServiceContext, ServiceError, ServiceResult};
use craft_domain::authz::Operation;
use craft_domain::entities::{ErrorInfo, ProcessRecord};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{
    OutputStream, ProcessExitedPayload, ProcessFailedPayload, ProcessOutputPayload,
    ProcessStartedPayload, ProcessTerminatedPayload,
};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{ProcessId, RuntimeId, SessionId};
use craft_execution::{
    Actor, ExecutionError, ProcessEvent, ProcessManager, ProcessSpec, Signal, StartRequest,
    StreamKind,
};
use craft_protocol::dto::{LogChunk, LogStream};
use craft_protocol::methods::ProcessLogsResult;
use craft_server::ProcessControl;
use craft_server::ports::{LogsQuery, StartProcess};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::admission::WorkspaceAdmission;

/// Error code of a `process.failed` event.
const PROCESS_FAILED_CODE: &str = "process.failed";

// ---- recorder ----------------------------------------------------------------

/// Processes whose output is streamed at once. The manager's own limits keep
/// the live count far below this; it only bounds the table if lifecycle
/// reports were lost.
const MAX_LIVE_PROCESSES: usize = 4096;

/// Live output of the processes the recorder has seen start.
struct LiveOutput {
    sink: Arc<dyn EphemeralSink>,
    /// Session and chunks offered so far, per running process.
    processes: HashMap<ProcessId, (SessionId, u64)>,
}

impl LiveOutput {
    fn started(&mut self, session: SessionId, process: ProcessId) {
        if self.processes.len() >= MAX_LIVE_PROCESSES && !self.processes.contains_key(&process) {
            // Lifecycle reports were lost somewhere: forget an arbitrary entry
            // rather than grow without bound.
            if let Some(victim) = self.processes.keys().next().copied() {
                self.processes.remove(&victim);
            }
        }
        self.processes.entry(process).or_insert((session, 0));
    }

    fn ended(&mut self, process: ProcessId) {
        self.processes.remove(&process);
    }

    /// Offer one chunk to the session's live watchers. Best effort.
    fn offer(
        &mut self,
        ctx: &ServiceContext,
        process: ProcessId,
        offset: u64,
        stream: StreamKind,
        text: String,
    ) {
        let Some((session, chunks)) = self.processes.get_mut(&process) else {
            // Output of a process this recorder never saw start: its session
            // is unknown, so it cannot be delivered to anyone.
            return;
        };
        *chunks += 1;
        let payload = EventPayload::ProcessOutput(ProcessOutputPayload {
            process_id: process,
            stream: match stream {
                StreamKind::Stdout => OutputStream::Stdout,
                StreamKind::Stderr => OutputStream::Stderr,
            },
            chunk_index: *chunks,
            text,
        });
        let cmd = ctx.system_command("process.output");
        let Ok(event) = ctx.event(&cmd, *session, payload) else {
            return;
        };
        if let Err(e) = self
            .sink
            .offer(EphemeralEvent::new(event, *chunks).with_offset(offset))
        {
            tracing::debug!(
                component = "daemon",
                process_id = %process,
                error = %e,
                "process output refused by the live sink"
            );
        }
    }
}

/// Persists process lifecycle reported by the `ProcessManager` and streams
/// process output to live watchers.
#[derive(Debug)]
pub struct ProcessEventRecorder {
    task: JoinHandle<()>,
    cancel: CancellationToken,
}

impl ProcessEventRecorder {
    /// Spawn the recorder task. It ends when `events` closes (the manager is
    /// gone) or [`shutdown`](Self::shutdown) is called. Output chunks are
    /// offered to `live` (the subscription hub in a daemon).
    #[must_use]
    pub fn start(
        ctx: Arc<ServiceContext>,
        mut events: mpsc::Receiver<ProcessEvent>,
        live: Arc<dyn EphemeralSink>,
    ) -> Self {
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let task = tokio::spawn(async move {
            let mut live = LiveOutput {
                sink: live,
                processes: HashMap::new(),
            };
            loop {
                tokio::select! {
                    biased;
                    event = events.recv() => match event {
                        Some(event) => record_event(&ctx, &mut live, event).await,
                        None => break,
                    },
                    () = stop.cancelled() => {
                        // Drain what the manager already reported.
                        while let Ok(event) = events.try_recv() {
                            record_event(&ctx, &mut live, event).await;
                        }
                        break;
                    }
                }
            }
        });
        Self { task, cancel }
    }

    /// Stop after draining pending reports; aborts at `deadline`. Returns
    /// whether the task stopped by itself.
    pub async fn shutdown(self, deadline: Duration) -> bool {
        self.cancel.cancel();
        let mut task = self.task;
        if tokio::time::timeout(deadline, &mut task).await.is_ok() {
            true
        } else {
            task.abort();
            let _ = task.await;
            false
        }
    }
}

async fn record_event(ctx: &ServiceContext, live: &mut LiveOutput, event: ProcessEvent) {
    let (record, payload, kind) = match event {
        ProcessEvent::Started { record } => {
            live.started(record.session_id, record.id);
            let payload = EventPayload::ProcessStarted(ProcessStartedPayload {
                process_id: record.id,
                command: record.command.clone(),
                arguments: record.arguments.clone(),
                working_directory: record.working_directory.clone(),
                pid: record.pid,
            });
            (record, payload, "started")
        }
        ProcessEvent::Exited { record } => {
            live.ended(record.id);
            let payload = EventPayload::ProcessExited(ProcessExitedPayload {
                process_id: record.id,
                exit_code: record.exit_code.unwrap_or_default(),
            });
            (record, payload, "exited")
        }
        ProcessEvent::Terminated { record } => {
            live.ended(record.id);
            let payload = EventPayload::ProcessTerminated(ProcessTerminatedPayload {
                process_id: record.id,
                signal: record.signal,
            });
            (record, payload, "terminated")
        }
        ProcessEvent::Failed { record, reason } => {
            live.ended(record.id);
            let payload = EventPayload::ProcessFailed(ProcessFailedPayload {
                process_id: record.id,
                error: ErrorInfo::new(PROCESS_FAILED_CODE, reason),
            });
            (record, payload, "failed")
        }
        // Live only; the manager's log buffer keeps it (see the module docs).
        ProcessEvent::Output {
            process_id,
            offset,
            stream,
            text,
        } => {
            live.offer(ctx, process_id, offset, stream, text);
            return;
        }
    };
    let session = record.session_id;
    let process = record.id;
    if let Err(e) = persist_record(ctx, record).await {
        tracing::warn!(
            component = "daemon",
            session_id = %session,
            process_id = %process,
            error = %e,
            "process record could not be persisted"
        );
        return;
    }
    if let Err(e) = append_event(ctx, session, process, kind, payload).await {
        tracing::warn!(
            component = "daemon",
            session_id = %session,
            process_id = %process,
            error = %e,
            "process event could not be appended"
        );
    }
}

/// Attempts of the read-decide-write loop in [`persist_record`].
const PERSIST_ATTEMPTS: u32 = 4;

/// Create the record, or move the stored one forward. A terminal stored
/// record is never replaced.
///
/// Two writers persist the same process: the request handler (so that the
/// record exists when `process.start` / `process.stop` answer) and the
/// recorder (the manager's lifecycle reports). Both go through here, and a
/// lost compare-and-set is simply re-read: whoever comes second finds the
/// state already as new as its own, or moves it forward.
async fn persist_record(ctx: &ServiceContext, record: ProcessRecord) -> Result<(), PortError> {
    let repo = &ctx.ports.processes;
    let mut attempt = 0;
    loop {
        attempt += 1;
        let written = match repo.get(&record.id).await {
            Ok(stored) => {
                if stored.status.is_terminal() || stored.status == record.status {
                    return Ok(());
                }
                repo.update(record.clone(), stored.status).await
            }
            Err(PortError::NotFound { .. }) => repo.create(record.clone()).await,
            Err(e) => return Err(e),
        };
        match written {
            Ok(()) => return Ok(()),
            Err(e) if e.is_race() && attempt < PERSIST_ATTEMPTS => {
                tokio::task::yield_now().await;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn append_event(
    ctx: &ServiceContext,
    session: SessionId,
    process: ProcessId,
    kind: &str,
    payload: EventPayload,
) -> Result<(), PortError> {
    let cmd = ctx.system_command("process.lifecycle");
    let event = ctx
        .event(&cmd, session, payload)
        .map_err(|e| PortError::Constraint(e.to_string()))?;
    let key = IdempotencyKey::new(format!("process:{process}:{kind}"))
        .map_err(|e| PortError::Constraint(e.to_string()))?;
    ctx.ports
        .events
        .append(&session, vec![event], AppendOptions::idempotent(key))
        .await
        .map(|_| ())
}

// ---- ProcessControl ------------------------------------------------------------

/// `process.start/stop/restart/signal` over the daemon's `ProcessManager`.
#[derive(Clone)]
pub struct ManagedProcessControl {
    ctx: Arc<ServiceContext>,
    manager: Arc<ProcessManager>,
    admission: WorkspaceAdmission,
    /// Told about `process.stop` so a stopped background task ends as
    /// `stopped` (no wake-up), not as killed by a signal.
    background: Option<crate::background::BackgroundWork>,
}

impl std::fmt::Debug for ManagedProcessControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedProcessControl")
            .finish_non_exhaustive()
    }
}

impl ManagedProcessControl {
    /// Control `manager`'s processes on behalf of authorized principals.
    /// `admission` allows the session's recorded workspace on the executor
    /// before a process starts in it.
    #[must_use]
    pub fn new(
        ctx: Arc<ServiceContext>,
        manager: Arc<ProcessManager>,
        admission: WorkspaceAdmission,
    ) -> Self {
        Self {
            ctx,
            manager,
            admission,
            background: None,
        }
    }

    /// Route `process.stop` of background tasks through `background`'s stop
    /// bookkeeping (see `BackgroundWork::note_stop_requested`).
    #[must_use]
    pub fn with_background(mut self, background: crate::background::BackgroundWork) -> Self {
        self.background = Some(background);
        self
    }

    /// Load a process the caller may act on with `op`.
    async fn authorized(
        &self,
        principal: &Principal,
        id: &ProcessId,
        op: Operation,
    ) -> ServiceResult<ProcessRecord> {
        let record = match self.ctx.ports.processes.get(id).await {
            Ok(r) => r,
            Err(PortError::NotFound { .. }) => self
                .manager
                .inspect(*id)
                .map_err(|_| ServiceError::not_found("process", id))?,
            Err(e) => return Err(e.into()),
        };
        self.ctx
            .authorize_session(principal, &record.session_id, op)
            .await
            .map_err(|e| {
                if e.kind() == craft_application::services::ErrorKind::NotFound {
                    ServiceError::not_found("process", id)
                } else {
                    e
                }
            })?;
        Ok(record)
    }

    async fn runtime_of(&self, session: &SessionId) -> ServiceResult<RuntimeId> {
        self.ctx
            .ports
            .runtimes
            .current_for_session(session)
            .await?
            .map(|r| r.id)
            .ok_or_else(|| {
                ServiceError::conflict(
                    "the session has no runtime; a managed process needs one to belong to",
                )
                .with_detail("reason", "no_runtime")
            })
    }

    async fn remember(&self, record: &ProcessRecord) {
        if let Err(e) = persist_record(&self.ctx, record.clone()).await {
            tracing::warn!(
                component = "daemon",
                process_id = %record.id,
                error = %e,
                "process record could not be persisted"
            );
        }
    }
}

fn map_exec(error: ExecutionError) -> ServiceError {
    match error {
        ExecutionError::Unsupported { .. } => ServiceError::unsupported(error.to_string()),
        ExecutionError::NotFound { .. } => ServiceError::not_found("process", "unknown"),
        ExecutionError::PathDenied { .. } | ExecutionError::CommandRejected(_) => {
            ServiceError::validation("command", error.to_string())
        }
        ExecutionError::LimitExceeded { .. } => ServiceError::unavailable(error.to_string()),
        other => ServiceError::internal(other),
    }
}

fn parse_signal(name: &str) -> ServiceResult<Signal> {
    let upper = name.trim().to_ascii_uppercase();
    match upper.strip_prefix("SIG").unwrap_or(&upper) {
        "INT" | "INTERRUPT" => Ok(Signal::Interrupt),
        "TERM" | "TERMINATE" => Ok(Signal::Terminate),
        "KILL" => Ok(Signal::Kill),
        "HUP" | "HANGUP" => Ok(Signal::Hangup),
        "USR1" => Ok(Signal::User1),
        "USR2" => Ok(Signal::User2),
        _ => Err(ServiceError::validation(
            "signal",
            "expected one of INT, TERM, KILL, HUP, USR1, USR2",
        )),
    }
}

/// `directory` must be absolute and inside `workspace_root` (lexically; the
/// executor resolves symlinks and checks again).
fn working_directory(workspace_root: &str, requested: Option<&str>) -> ServiceResult<PathBuf> {
    let root = Path::new(workspace_root);
    let Some(requested) = requested else {
        return Ok(root.to_path_buf());
    };
    let path = Path::new(requested);
    let inside = path.is_absolute()
        && path.starts_with(root)
        && !path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir));
    if inside {
        Ok(path.to_path_buf())
    } else {
        Err(ServiceError::validation(
            "working_directory",
            "must be an absolute path inside the session's workspace",
        ))
    }
}

#[async_trait]
impl ProcessControl for ManagedProcessControl {
    async fn start(
        &self,
        principal: &Principal,
        req: StartProcess,
    ) -> ServiceResult<ProcessRecord> {
        let (session, _) = self
            .ctx
            .authorize_session(principal, &req.session_id, Operation::SubmitInput)
            .await?;
        if req.command.trim().is_empty() {
            return Err(ServiceError::validation("command", "must not be empty"));
        }
        if req.environment_reference.is_some() {
            return Err(ServiceError::unsupported(
                "environment references for managed processes",
            ));
        }
        let root = self.admission.admit(&session.value.workspace_id).await?;
        let cwd = working_directory(
            &root.display().to_string(),
            req.working_directory.as_deref(),
        )?;
        let runtime = self.runtime_of(&req.session_id).await?;
        let mut argv = Vec::with_capacity(req.arguments.len() + 1);
        argv.push(req.command);
        argv.extend(req.arguments);
        let mut spec = ProcessSpec::argv(argv);
        spec.cwd = Some(cwd);
        let mut request = StartRequest::new(runtime, req.session_id, spec);
        request.actor = Actor::labelled("process.start").in_session(req.session_id, runtime);
        let record = self.manager.start(request).await.map_err(map_exec)?;
        self.remember(&record).await;
        Ok(record)
    }

    async fn stop(
        &self,
        principal: &Principal,
        id: &ProcessId,
        timeout_ms: Option<u64>,
        force: bool,
    ) -> ServiceResult<ProcessRecord> {
        self.authorized(principal, id, Operation::Interrupt).await?;
        let grace = if force {
            Some(Duration::ZERO)
        } else {
            timeout_ms.map(Duration::from_millis)
        };
        if let Some(bg) = &self.background {
            bg.note_stop_requested(id).await;
        }
        let record = match self.manager.stop(*id, grace).await {
            Ok(r) => r,
            Err(e) => {
                if let Some(bg) = &self.background {
                    bg.clear_stop_requested(id);
                }
                return Err(map_exec(e));
            }
        };
        self.remember(&record).await;
        Ok(record)
    }

    async fn restart(&self, principal: &Principal, id: &ProcessId) -> ServiceResult<ProcessRecord> {
        self.authorized(principal, id, Operation::SubmitInput)
            .await?;
        let record = self.manager.restart(*id).await.map_err(map_exec)?;
        self.remember(&record).await;
        Ok(record)
    }

    async fn signal(
        &self,
        principal: &Principal,
        id: &ProcessId,
        signal: &str,
    ) -> ServiceResult<ProcessRecord> {
        let signal = parse_signal(signal)?;
        self.authorized(principal, id, Operation::Interrupt).await?;
        self.manager.signal(*id, signal).await.map_err(map_exec)?;
        self.manager.inspect(*id).map_err(map_exec)
    }

    async fn logs(
        &self,
        principal: &Principal,
        id: &ProcessId,
        query: LogsQuery,
    ) -> ServiceResult<ProcessLogsResult> {
        let record = self.authorized(principal, id, Operation::Get).await?;
        let stream = query.stream.and_then(crate::background::stream_kind);
        let read = self
            .manager
            .read_logs(*id, query.offset, query.limit_bytes.max(1), stream)
            .await
            .map_err(map_exec)?;
        let status = self
            .manager
            .inspect(*id)
            .map_or(record.status, |r| r.status);
        let chunks = read
            .slice
            .chunks
            .iter()
            .map(|c| LogChunk {
                offset: c.offset,
                stream: match c.stream {
                    StreamKind::Stdout => LogStream::Stdout,
                    StreamKind::Stderr => LogStream::Stderr,
                },
                text: c.text.clone(),
                timestamp: None,
            })
            .collect();
        Ok(ProcessLogsResult {
            chunks,
            next_offset: read.slice.next_offset,
            has_more: read.slice.next_offset < read.end_offset,
            status: wire_status(status),
            missed_bytes: read.slice.missed_bytes,
        })
    }
}

/// Wire status of a process (same mapping as the server's `process` DTO:
/// `stopping` is still running, `lost` is reported as failed).
fn wire_status(s: craft_domain::state::ProcessStatus) -> craft_protocol::dto::ProcessStatus {
    use craft_domain::state::ProcessStatus as D;
    use craft_protocol::dto::ProcessStatus as W;
    match s {
        D::Starting => W::Starting,
        D::Running | D::Stopping => W::Running,
        D::Exited => W::Exited,
        D::Terminated => W::Terminated,
        D::Failed | D::Lost => W::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals_parse_by_name() {
        assert_eq!(parse_signal("SIGTERM").unwrap(), Signal::Terminate);
        assert_eq!(parse_signal("term").unwrap(), Signal::Terminate);
        assert_eq!(parse_signal("KILL").unwrap(), Signal::Kill);
        assert_eq!(parse_signal("sigusr1").unwrap(), Signal::User1);
        assert!(parse_signal("9").is_err());
        assert!(parse_signal("").is_err());
    }

    #[test]
    fn working_directory_stays_inside_the_workspace() {
        assert_eq!(
            working_directory("/ws/a", None).unwrap(),
            PathBuf::from("/ws/a")
        );
        assert_eq!(
            working_directory("/ws/a", Some("/ws/a/sub")).unwrap(),
            PathBuf::from("/ws/a/sub")
        );
        for bad in ["/ws/b", "sub", "/ws/a/../b", "/"] {
            assert!(working_directory("/ws/a", Some(bad)).is_err(), "{bad}");
        }
    }
}
