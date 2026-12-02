//! Background work (WP5): shells that outlive their turn, promoted tool
//! calls and monitors. See `docs/architecture/background-work.md`.
//!
//! [`BackgroundWork`] is the control-plane owner of background work:
//!
//! * it records each task durably ([`BackgroundStore`]) and appends the
//!   durable events (`process.backgrounded`, `monitor.*`);
//! * one **watcher** task per live background task (in a `JoinSet` owned
//!   here, cancelled by one token) notices the end of a shell, or batches a
//!   monitor's stdout, and records [`BackgroundNotice`]s;
//! * one **dispatcher** task drains the notice outbox into wake-up turns
//!   ([`NoticeDispatcher`]), polling and on every new notice;
//! * at startup, [`BackgroundWork::recover`] marks every task the previous
//!   incarnation left `running` as **lost** (with a durable event and a notice
//!   to its session): local processes cannot be re-adopted, and a lost task is
//!   never reported as completed;
//! * it enforces the limits of `[execution.background]`.
//!
//! The processes themselves stay owned by the executor's `ProcessManager`
//! (supervision, durable output log, shutdown policy); this module never
//! spawns an OS process.
//!
//! # Ownership and shutdown
//!
//! Every task spawned here lives in `Inner::tasks` and observes
//! `Inner::cancel`. [`BackgroundWork::shutdown`] cancels them first, before
//! the supervisor shuts the process manager down, so a process terminated by
//! the shutdown is never misreported as "finished": its task stays `running`
//! and the next start marks it lost.

mod compose;
mod control;
mod notice;
mod watch;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use craft_application::ports::{
    AppendOptions, BackgroundNotice, BackgroundStore, BackgroundTask, BackgroundTaskKind,
    BackgroundTaskStatus, NoticeKind, PortError,
};
use craft_application::services::{
    ErrorKind, NoticeConfig, NoticeDispatcher, ServiceContext, ServiceError, ServiceResult,
};
use craft_config::BackgroundWorkConfig;
use craft_domain::entities::ProcessRecord;
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{
    MonitorEndReason, MonitorEndedPayload, MonitorStartedPayload, ProcessBackgroundedPayload,
};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{ProcessId, SessionId};
use craft_execution::{Actor, ProcessManager, StartRequest, StreamKind};
use craft_observability::Redactor;
use craft_tools::{AdoptShell, OutputView, PromotionRegistry, ReadOutput, StartMonitor};
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

pub use compose::{compose, manager_config, process_log_dir};
pub use control::Backgrounded;

/// Longest description or command stored on a task.
const MAX_LABEL_CHARS: usize = 300;
/// Longest regular expression accepted as a monitor filter (compiled size is
/// bounded separately).
const MAX_FILTER_CHARS: usize = 512;
/// Compiled size limit of a monitor filter.
const FILTER_SIZE_LIMIT: usize = 256 * 1024;
/// Dispatcher poll interval (wake-ups on new notices cut the latency).
const DISPATCH_POLL: Duration = Duration::from_millis(500);
/// Rolling window of the notice rate limit.
const NOTICE_WINDOW: Duration = Duration::from_secs(60);
/// Sessions handled per dispatcher pass.
const DISPATCH_BATCH: u32 = 64;

/// The control plane's owner of background work (module docs).
#[derive(Clone)]
pub struct BackgroundWork {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for BackgroundWork {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackgroundWork").finish_non_exhaustive()
    }
}

pub(crate) struct Inner {
    ctx: Arc<ServiceContext>,
    store: Arc<dyn BackgroundStore>,
    manager: Arc<ProcessManager>,
    redactor: Arc<Redactor>,
    config: BackgroundWorkConfig,
    promotions: Arc<PromotionRegistry>,
    dispatcher: NoticeDispatcher,
    cancel: CancellationToken,
    tasks: Mutex<JoinSet<()>>,
    /// Wakes the dispatcher.
    notify: Arc<Notify>,
    /// Processes a client or the model asked to stop.
    stopping: Mutex<HashSet<ProcessId>>,
    /// Serializes admission checks with task creation (limits).
    admission: tokio::sync::Mutex<()>,
    /// Recent monitor batches per session (the notice rate limit). In memory
    /// on purpose: monitors never outlive the daemon (they are reported lost
    /// after a restart), so neither does their rate window.
    batches: Mutex<HashMap<SessionId, VecDeque<tokio::time::Instant>>>,
}

impl Inner {
    fn stopping(&self) -> MutexGuard<'_, HashSet<ProcessId>> {
        self.stopping.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn spawn<F>(&self, fut: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        // Reap finished watchers so the set does not grow without bound.
        while tasks.try_join_next().is_some() {}
        tasks.spawn(fut);
    }

    /// Take a slot in `session`'s notice rate window (at most
    /// `max_notices_per_minute` monitor batches per rolling minute, whether
    /// they wake the session or not). `false`: hold the batch for now.
    fn take_batch_slot(&self, session: SessionId, now: tokio::time::Instant) -> bool {
        let max = self.config.max_notices_per_minute.max(1) as usize;
        let mut all = self.batches.lock().unwrap_or_else(PoisonError::into_inner);
        let window = all.entry(session).or_default();
        while window
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= NOTICE_WINDOW)
        {
            window.pop_front();
        }
        if window.len() >= max {
            return false;
        }
        window.push_back(now);
        true
    }

    fn redact(&self, text: &str) -> String {
        self.redactor.redact_str(text).into_owned()
    }

    fn bounded(&self, text: &str) -> String {
        self.redact(&text.chars().take(MAX_LABEL_CHARS).collect::<String>())
    }

    async fn append(
        &self,
        session: SessionId,
        key: String,
        payload: EventPayload,
    ) -> Result<(), ServiceError> {
        let cmd = self.ctx.system_command("background.event");
        let event = self.ctx.event(&cmd, session, payload)?;
        let key = IdempotencyKey::new(key)?;
        self.ctx
            .ports
            .events
            .append(&session, vec![event], AppendOptions::idempotent(key))
            .await?;
        Ok(())
    }

    /// Settle a running task: its final state and, when given, the notice
    /// that wakes its session, in one atomic store write (compare-and-set on
    /// `running`; a task that already ended keeps its state and gets no
    /// notice). A crash can therefore never leave a finished task whose
    /// session is not told.
    async fn finish_task(
        &self,
        mut task: BackgroundTask,
        notice: Option<BackgroundNotice>,
    ) -> Option<BackgroundTask> {
        task.ended_at = Some(self.ctx.now());
        match self
            .store
            .settle_task(task.clone(), BackgroundTaskStatus::Running, notice)
            .await
        {
            Ok(recorded) => {
                if recorded {
                    self.notify.notify_one();
                }
                Some(task)
            }
            Err(e) if e.is_race() => None,
            Err(e) => {
                tracing::warn!(
                    component = "daemon",
                    process_id = %task.process_id,
                    error = %e,
                    "a background task's end could not be recorded"
                );
                None
            }
        }
    }

    /// Last `n` lines of a process's output (durable log first).
    async fn tail(&self, process: ProcessId, n: usize) -> String {
        let Ok(end) = self
            .manager
            .read_logs(process, 0, 1, None)
            .await
            .map(|r| r.end_offset)
        else {
            return String::new();
        };
        let text = self
            .manager
            .read_logs(process, end.saturating_sub(16 * 1024), 16 * 1024, None)
            .await
            .map(|r| r.slice.text())
            .unwrap_or_default();
        notice::last_lines(&text, n)
    }
}

impl BackgroundWork {
    /// Build the service. Nothing runs until [`start`](Self::start).
    #[must_use]
    pub fn new(
        ctx: Arc<ServiceContext>,
        store: Arc<dyn BackgroundStore>,
        manager: Arc<ProcessManager>,
        redactor: Arc<Redactor>,
        config: BackgroundWorkConfig,
    ) -> Self {
        let dispatcher = NoticeDispatcher::new(
            Arc::clone(&ctx),
            Arc::clone(&store),
            NoticeConfig {
                max_wakes_per_minute: config.max_wakes_per_minute,
                ..NoticeConfig::default()
            },
        );
        Self {
            inner: Arc::new(Inner {
                ctx,
                store,
                manager,
                redactor,
                config,
                promotions: PromotionRegistry::new(),
                dispatcher,
                cancel: CancellationToken::new(),
                tasks: Mutex::new(JoinSet::new()),
                notify: Arc::new(Notify::new()),
                stopping: Mutex::new(HashSet::new()),
                admission: tokio::sync::Mutex::new(()),
                batches: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// The registry foreground shell calls register in to be movable to the
    /// background.
    #[must_use]
    pub fn promotions(&self) -> Arc<PromotionRegistry> {
        Arc::clone(&self.inner.promotions)
    }

    /// The tools' view of this service.
    #[must_use]
    pub fn host(&self) -> Arc<dyn craft_tools::BackgroundHost> {
        Arc::new(self.clone())
    }

    /// The server's view of this service.
    #[must_use]
    pub fn control(&self) -> Arc<dyn craft_server::ports::BackgroundControl> {
        Arc::new(self.clone())
    }

    /// The durable store.
    #[must_use]
    pub fn store(&self) -> &Arc<dyn BackgroundStore> {
        &self.inner.store
    }

    /// The notice dispatcher (tests drive it directly).
    #[must_use]
    pub fn dispatcher(&self) -> &NoticeDispatcher {
        &self.inner.dispatcher
    }

    // ---- lifecycle --------------------------------------------------------

    /// Startup pass, **before** the supervisor's recovery: every task still
    /// `running` belongs to the previous incarnation and is marked `lost`,
    /// with its process record (so recovery does not treat it as in-flight
    /// work of a turn), a durable event (`monitor.ended` with reason `lost`;
    /// for a shell, `process.failed` with code `process.lost`) and a notice.
    /// Never reports a lost task as completed. Idempotent.
    ///
    /// # Errors
    /// Store failures (the daemon refuses to start rather than leave tasks
    /// in a misleading state).
    pub async fn recover(&self) -> ServiceResult<usize> {
        let inner = &self.inner;
        let mut lost = 0;
        for task in inner.store.list_running().await? {
            let mut next = task.clone();
            next.status = BackgroundTaskStatus::Lost;
            next.end_message = Some(notice::lost(&task));
            let message = next.end_message.clone().unwrap_or_default();
            // Every step is idempotent and the task is settled last, so a
            // crash part-way repeats the whole pass at the next start.
            self.mark_process_lost(&task).await;
            let payload = match task.kind {
                BackgroundTaskKind::Monitor => EventPayload::MonitorEnded(MonitorEndedPayload {
                    process_id: task.process_id,
                    reason: MonitorEndReason::Lost,
                    exit_code: None,
                    events_delivered: task.events_delivered,
                    message: message.clone(),
                }),
                BackgroundTaskKind::Shell => EventPayload::ProcessFailed(
                    craft_domain::events::payloads::ProcessFailedPayload {
                        process_id: task.process_id,
                        error: craft_domain::entities::ErrorInfo::new(
                            "process.lost",
                            "the daemon restarted while the background process was running",
                        ),
                    },
                ),
            };
            let kind = match task.kind {
                BackgroundTaskKind::Monitor => "monitor_ended",
                BackgroundTaskKind::Shell => "failed",
            };
            inner
                .append(
                    task.session_id,
                    format!("process:{}:{kind}", task.process_id),
                    payload,
                )
                .await?;
            let lost_notice = BackgroundNotice::pending(
                format!("lost:{}", task.process_id),
                task.session_id,
                task.process_id,
                NoticeKind::Lost,
                message,
                inner.ctx.now(),
            );
            next.ended_at = Some(inner.ctx.now());
            match inner
                .store
                .settle_task(next, BackgroundTaskStatus::Running, Some(lost_notice))
                .await
            {
                Ok(_) => lost += 1,
                Err(e) if e.is_race() => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(lost)
    }

    /// The process record of a lost task becomes `lost` (if still live).
    async fn mark_process_lost(&self, task: &BackgroundTask) {
        let repo = &self.inner.ctx.ports.processes;
        let Ok(record) = repo.get(&task.process_id).await else {
            return;
        };
        if !record.status.is_live() {
            return;
        }
        let expected = record.status;
        let mut next = record;
        if next.mark_lost().is_ok()
            && let Err(e) = repo.update(next, expected).await
            && !e.is_race()
        {
            tracing::warn!(component = "daemon", process_id = %task.process_id, error = %e, "lost process record could not be updated");
        }
    }

    /// Start the dispatcher (after recovery and the outbox relay).
    pub fn start(&self) {
        let inner = Arc::clone(&self.inner);
        self.inner.spawn(async move {
            loop {
                if let Err(e) = inner.dispatcher.dispatch_all(DISPATCH_BATCH).await {
                    tracing::warn!(component = "daemon", operation = "background.dispatch", error = %e, "background notice dispatch failed; retrying");
                }
                tokio::select! {
                    () = inner.cancel.cancelled() => return,
                    () = inner.notify.notified() => {}
                    () = tokio::time::sleep(DISPATCH_POLL) => {}
                }
            }
        });
    }

    /// Delete process logs older than the retention, keeping those of live
    /// tasks. Returns how many were removed.
    pub async fn sweep_logs(&self) -> usize {
        let Some(dir) = self.inner.manager.log_dir().map(Path::to_path_buf) else {
            return 0;
        };
        let hours = self.inner.config.log_retention_hours;
        let keep: HashSet<ProcessId> = match self.inner.store.list_running().await {
            Ok(tasks) => tasks.into_iter().map(|t| t.process_id).collect(),
            Err(_) => return 0,
        };
        let cutoff = std::time::SystemTime::now()
            .checked_sub(Duration::from_secs(hours.saturating_mul(3600)))
            .unwrap_or(std::time::UNIX_EPOCH);
        sweep(&dir, cutoff, &keep).await
    }

    /// Stop the watchers and the dispatcher. Call **before** the process
    /// manager shuts down. Returns whether everything stopped in time.
    pub async fn shutdown(&self, deadline: Duration) -> bool {
        self.inner.cancel.cancel();
        let mut set = std::mem::take(
            &mut *self
                .inner
                .tasks
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let drained =
            tokio::time::timeout(deadline, async { while set.join_next().await.is_some() {} })
                .await;
        if drained.is_err() {
            set.abort_all();
            while set.join_next().await.is_some() {}
            return false;
        }
        true
    }

    // ---- admission ----------------------------------------------------------

    async fn check_limits(&self, session: &SessionId) -> ServiceResult<()> {
        let c = &self.inner.config;
        let per_session = self.inner.store.count_running(Some(session)).await?;
        if per_session >= u64::from(c.max_tasks_per_session) {
            return Err(limit(format!(
                "this session already runs {per_session} background tasks (limit {}); stop one first",
                c.max_tasks_per_session
            )));
        }
        let global = self.inner.store.count_running(None).await?;
        if global >= u64::from(c.max_tasks_global) {
            return Err(limit(format!(
                "the daemon already runs {global} background tasks (limit {})",
                c.max_tasks_global
            )));
        }
        Ok(())
    }

    /// Admission check (no reservation; [`adopt_shell`](Self::adopt_shell)
    /// and [`start_monitor`](Self::start_monitor) check again atomically).
    ///
    /// # Errors
    /// `rate_limited` with detail `reason = background_limit`.
    pub async fn admit(&self, session: &SessionId) -> ServiceResult<()> {
        let _guard = self.inner.admission.lock().await;
        self.check_limits(session).await
    }

    // ---- shells -------------------------------------------------------------

    /// Record a running managed process as background work of its session
    /// and watch it.
    ///
    /// # Errors
    /// The process is unknown or belongs to another session; limits.
    pub async fn adopt_shell(&self, shell: AdoptShell) -> ServiceResult<BackgroundTask> {
        let inner = &self.inner;
        if let Some(existing) = inner
            .store
            .find_by_tool_execution(&shell.tool_execution_id)
            .await?
            && existing.process_id == shell.process_id
        {
            return Ok(existing);
        }
        let record = inner
            .manager
            .inspect(shell.process_id)
            .map_err(|_| ServiceError::not_found("process", shell.process_id))?;
        if record.session_id != shell.session_id {
            return Err(ServiceError::not_found("process", shell.process_id));
        }
        let task = {
            let _guard = inner.admission.lock().await;
            self.check_limits(&shell.session_id).await?;
            let task = BackgroundTask {
                process_id: shell.process_id,
                session_id: shell.session_id,
                kind: BackgroundTaskKind::Shell,
                description: inner.bounded(&shell.description),
                command: inner.bounded(&shell.command),
                tool_execution_id: Some(shell.tool_execution_id),
                promoted: shell.promoted,
                status: BackgroundTaskStatus::Running,
                exit_code: None,
                wake: inner.config.wake_on_exit,
                timeout_ms: None,
                deadline_at: None,
                filter: None,
                events_delivered: 0,
                created_at: inner.ctx.now(),
                ended_at: None,
                end_message: None,
            };
            inner.store.create_task(task.clone()).await?;
            task
        };
        if let Err(e) = inner
            .append(
                task.session_id,
                format!("process:{}:backgrounded", task.process_id),
                EventPayload::ProcessBackgrounded(ProcessBackgroundedPayload {
                    process_id: task.process_id,
                    tool_execution_id: task.tool_execution_id,
                    description: task.description.clone(),
                    promoted: task.promoted,
                }),
            )
            .await
        {
            tracing::warn!(component = "daemon", process_id = %task.process_id, error = %e, "process.backgrounded could not be appended");
        }
        let watched = Arc::clone(&self.inner);
        let t = task.clone();
        self.inner
            .spawn(async move { watch::shell(watched, t).await });
        Ok(task)
    }

    // ---- monitors -------------------------------------------------------------

    /// Start a monitor: admission, process, record, `monitor.started`,
    /// watcher.
    ///
    /// # Errors
    /// Limits, an invalid filter, a refused command.
    pub async fn start_monitor(&self, monitor: StartMonitor) -> ServiceResult<BackgroundTask> {
        let inner = &self.inner;
        let c = &inner.config;
        let filter = match &monitor.filter {
            Some(f) if f.chars().count() > MAX_FILTER_CHARS => {
                return Err(ServiceError::validation("filter", "is too long"));
            }
            Some(f) => {
                compile_filter(f)?;
                Some(f.clone())
            }
            None => None,
        };
        let timeout_ms = monitor
            .timeout_ms
            .unwrap_or(c.monitor_default_timeout_ms)
            .clamp(1000, c.monitor_max_timeout_ms.max(1000));
        let _guard = inner.admission.lock().await;
        self.check_limits(&monitor.session_id).await?;
        let mut request = StartRequest::new(monitor.runtime_id, monitor.session_id, monitor.spec);
        request.actor =
            Actor::labelled("monitor").in_session(monitor.session_id, monitor.runtime_id);
        let record = inner.manager.start(request).await.map_err(map_exec)?;
        let now = inner.ctx.now();
        let task = BackgroundTask {
            process_id: record.id,
            session_id: monitor.session_id,
            kind: BackgroundTaskKind::Monitor,
            description: inner.bounded(&monitor.description),
            command: inner.bounded(&monitor.command),
            tool_execution_id: Some(monitor.tool_execution_id),
            promoted: false,
            status: BackgroundTaskStatus::Running,
            exit_code: None,
            wake: monitor.wake,
            timeout_ms: Some(timeout_ms),
            deadline_at: Some(
                now + chrono::Duration::milliseconds(i64::try_from(timeout_ms).unwrap_or(i64::MAX)),
            ),
            filter,
            events_delivered: 0,
            created_at: now,
            ended_at: None,
            end_message: None,
        };
        if let Err(e) = inner.store.create_task(task.clone()).await {
            // Never leave an untracked monitor running.
            let _ = inner.manager.stop(record.id, Some(Duration::ZERO)).await;
            return Err(e.into());
        }
        drop(_guard);
        if let Err(e) = inner
            .append(
                task.session_id,
                format!("process:{}:monitor_started", task.process_id),
                EventPayload::MonitorStarted(MonitorStartedPayload {
                    process_id: task.process_id,
                    tool_execution_id: task.tool_execution_id,
                    description: task.description.clone(),
                    command: task.command.clone(),
                    timeout_ms,
                    filter: task.filter.clone(),
                    wake: task.wake,
                }),
            )
            .await
        {
            tracing::warn!(component = "daemon", process_id = %task.process_id, error = %e, "monitor.started could not be appended");
        }
        let watched = Arc::clone(&self.inner);
        let t = task.clone();
        self.inner
            .spawn(async move { watch::monitor(watched, t).await });
        Ok(task)
    }

    // ---- reads and stops ----------------------------------------------------------

    /// The session owning `process` (background task, process record, or
    /// the live manager entry).
    async fn owner(&self, process: &ProcessId) -> ServiceResult<SessionId> {
        match self.inner.store.get_task(process).await {
            Ok(t) => return Ok(t.session_id),
            Err(PortError::NotFound { .. }) => {}
            Err(e) => return Err(e.into()),
        }
        match self.inner.ctx.ports.processes.get(process).await {
            Ok(r) => return Ok(r.session_id),
            Err(PortError::NotFound { .. }) => {}
            Err(e) => return Err(e.into()),
        }
        self.inner
            .manager
            .inspect(*process)
            .map(|r| r.session_id)
            .map_err(|_| ServiceError::not_found("process", process))
    }

    /// The record of a process (live manager entry first, then the
    /// repository).
    async fn record(&self, process: &ProcessId) -> Option<ProcessRecord> {
        if let Ok(r) = self.inner.manager.inspect(*process) {
            return Some(r);
        }
        self.inner.ctx.ports.processes.get(process).await.ok()
    }

    /// Stop a process of `session`. A background task gets reason
    /// `stopped` (no wake-up notice). Returns a description of the final
    /// state.
    ///
    /// # Errors
    /// `not_found` for unknown processes or those of another session.
    pub async fn stop(&self, session: &SessionId, process: &ProcessId) -> ServiceResult<String> {
        if self.owner(process).await? != *session {
            return Err(ServiceError::not_found("process", process));
        }
        let task = match self.inner.store.get_task(process).await {
            Ok(t) => Some(t),
            Err(PortError::NotFound { .. }) => None,
            Err(e) => return Err(e.into()),
        };
        if let Some(t) = &task
            && !t.status.is_live()
        {
            return Ok(describe_task(t));
        }
        self.inner.stopping().insert(*process);
        match self.inner.manager.stop(*process, None).await {
            Ok(_) => {}
            Err(craft_execution::ExecutionError::ProcessNotFound(_)) if task.is_some() => {}
            Err(e) => {
                self.inner.stopping().remove(process);
                return Err(map_exec(e));
            }
        }
        if task.is_some() {
            // The watcher records the end; wait briefly so the answer shows it.
            for _ in 0..50 {
                if let Ok(t) = self.inner.store.get_task(process).await
                    && !t.status.is_live()
                {
                    return Ok(describe_task(&t));
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        Ok(self.record(process).await.map_or_else(
            || format!("process {process} stopped"),
            |r| describe_record(&r),
        ))
    }

    /// A client asked to stop `process` through another path (`process.stop`):
    /// if it is a background task, it ends as `stopped` and does not wake its
    /// session. Other processes are not remembered (the set only holds
    /// running tasks, which their watcher removes when they end).
    pub async fn note_stop_requested(&self, process: &ProcessId) {
        if let Ok(t) = self.inner.store.get_task(process).await
            && t.status.is_live()
        {
            self.inner.stopping().insert(*process);
        }
    }

    /// Undo [`note_stop_requested`](Self::note_stop_requested) after a stop
    /// that failed.
    pub fn clear_stop_requested(&self, process: &ProcessId) {
        self.inner.stopping().remove(process);
    }

    /// Read output of a process of `read.session_id`.
    ///
    /// # Errors
    /// `not_found` for unknown processes or those of another session.
    pub async fn read_output(&self, read: ReadOutput) -> ServiceResult<OutputView> {
        if self.owner(&read.process_id).await? != read.session_id {
            return Err(ServiceError::not_found("process", read.process_id));
        }
        let mgr = &self.inner.manager;
        let offset = match read.offset {
            Some(o) => o,
            None => {
                let end = mgr
                    .read_logs(read.process_id, 0, 1, None)
                    .await
                    .map_err(map_exec)?
                    .end_offset;
                end.saturating_sub(read.tail_bytes as u64)
            }
        };
        let r = mgr
            .read_logs(read.process_id, offset, read.max_bytes.max(1), read.stream)
            .await
            .map_err(map_exec)?;
        let (status_line, live) = match self.inner.store.get_task(&read.process_id).await {
            Ok(t) => (describe_task(&t), t.status.is_live()),
            Err(_) => match self.record(&read.process_id).await {
                Some(rec) => (describe_record(&rec), rec.status.is_live()),
                None => (format!("process {}", read.process_id), false),
            },
        };
        Ok(OutputView {
            status_line,
            live,
            text: r.slice.text(),
            next_offset: r.slice.next_offset,
            end_offset: r.end_offset,
            missed_bytes: r.slice.missed_bytes,
        })
    }

    /// Background tasks of `session`.
    ///
    /// # Errors
    /// Store failures.
    pub async fn list(&self, session: &SessionId) -> ServiceResult<Vec<BackgroundTask>> {
        Ok(self.inner.store.list_tasks(session).await?)
    }
}

fn limit(message: String) -> ServiceError {
    ServiceError::new(ErrorKind::RateLimited, message).with_detail("reason", "background_limit")
}

pub(crate) fn compile_filter(f: &str) -> ServiceResult<regex::Regex> {
    regex::RegexBuilder::new(f)
        .size_limit(FILTER_SIZE_LIMIT)
        .build()
        .map_err(|_| ServiceError::validation("filter", "is not a valid regular expression"))
}

pub(crate) fn map_exec(error: craft_execution::ExecutionError) -> ServiceError {
    use craft_execution::ExecutionError as E;
    match error {
        E::Unsupported { .. } => ServiceError::unsupported(error.to_string()),
        E::NotFound { .. } | E::ProcessNotFound(_) => ServiceError::not_found("process", "unknown"),
        E::PathDenied { .. } | E::CommandRejected(_) => {
            ServiceError::validation("command", error.to_string())
        }
        E::LimitExceeded { .. } => limit(error.to_string()),
        E::InvalidState(m) => ServiceError::conflict(m),
        other => ServiceError::internal(other),
    }
}

/// One line describing a task.
pub(crate) fn describe_task(t: &BackgroundTask) -> String {
    let kind = match t.kind {
        BackgroundTaskKind::Shell => "background command",
        BackgroundTaskKind::Monitor => "monitor",
    };
    let mut line = format!(
        "{kind} \"{}\" (process {}) is {}",
        notice::label(t),
        t.process_id,
        t.status.as_str()
    );
    if let Some(code) = t.exit_code {
        line.push_str(&format!(", exit code {code}"));
    }
    line
}

/// One line describing a process record.
pub(crate) fn describe_record(r: &ProcessRecord) -> String {
    let mut line = format!("process {} is {}", r.id, r.status.as_str());
    if let Some(code) = r.exit_code {
        line.push_str(&format!(", exit code {code}"));
    }
    if let Some(sig) = r.signal {
        line.push_str(&format!(", signal {sig}"));
    }
    line
}

async fn sweep(dir: &Path, cutoff: std::time::SystemTime, keep: &HashSet<ProcessId>) -> usize {
    let dir: PathBuf = dir.to_path_buf();
    let keep = keep.clone();
    match tokio::task::spawn_blocking(move || craft_execution::sweep_logs(&dir, cutoff, &keep))
        .await
    {
        Ok(Ok(n)) => n,
        Ok(Err(e)) => {
            tracing::warn!(component = "daemon", error = %e, "process log retention sweep failed");
            0
        }
        Err(_) => 0,
    }
}

/// Map a stream name of the protocol.
#[must_use]
pub fn stream_kind(stream: craft_protocol::dto::LogStream) -> Option<StreamKind> {
    match stream {
        craft_protocol::dto::LogStream::Stdout => Some(StreamKind::Stdout),
        craft_protocol::dto::LogStream::Stderr => Some(StreamKind::Stderr),
        _ => None,
    }
}
