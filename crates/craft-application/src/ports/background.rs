//! [`BackgroundStore`]: durable records of **background work** (WP5).
//!
//! Background work is a managed process that belongs to its session rather
//! than to the turn that started it: a shell started with
//! `run_in_background`, a foreground call moved to the background
//! (`tool.background`), or a monitor. Two record kinds:
//!
//! * [`BackgroundTask`] — one per background process (keyed by its
//!   [`ProcessId`]): kind, description, status, deadline, delivered batches.
//! * [`BackgroundNotice`] — something the session must be told: a finished
//!   shell, a monitor batch, a monitor's end, a task lost by a restart. Notices
//!   are the **outbox of wake-up turns**: the notice dispatcher claims the
//!   pending notices of an idle session as one batch, starts one turn whose
//!   input quotes them (idempotency key derived from the batch) and marks the
//!   batch delivered. Notice ids are deterministic (`exit:<process>`,
//!   `mon:<process>:<n>`, ...), so recording the same notice twice is a no-op.
//!
//! Neither record is part of a `WriteBatch`; every write is a compare-and-set,
//! an idempotent insert, or [`BackgroundStore::settle_task`], which records a
//! task's end and its notice in one atomic step. The remaining crash windows
//! are covered by the claim / deliver protocol (see
//! `docs/architecture/background-work.md`).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::ids::{ProcessId, SessionId, ToolExecutionId, TurnId};
use serde::{Deserialize, Serialize};

use super::error::PortResult;

/// What kind of background work a task is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundTaskKind {
    /// A shell command (started with `run_in_background` or promoted).
    Shell,
    /// A monitor: output is delivered to the session in batches.
    Monitor,
}

impl BackgroundTaskKind {
    /// Stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shell => "shell",
            Self::Monitor => "monitor",
        }
    }

    /// Parse a stored name.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "shell" => Some(Self::Shell),
            "monitor" => Some(Self::Monitor),
            _ => None,
        }
    }
}

/// State of a background task. Only `Running` is live; every other state is
/// terminal and never changes again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundTaskStatus {
    /// Running and supervised by this daemon.
    Running,
    /// Exited on its own (any exit code; see `exit_code`).
    Exited,
    /// Failed to run, was killed by a signal it did not ask for, or (for a
    /// monitor) exited non-zero.
    Failed,
    /// Stopped by a client or the model.
    Stopped,
    /// A monitor whose deadline passed.
    Expired,
    /// The daemon stopped supervising it (restart). Never resumed.
    Lost,
}

impl BackgroundTaskStatus {
    /// Stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Exited => "exited",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
            Self::Expired => "expired",
            Self::Lost => "lost",
        }
    }

    /// Parse a stored name.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "running" => Self::Running,
            "exited" => Self::Exited,
            "failed" => Self::Failed,
            "stopped" => Self::Stopped,
            "expired" => Self::Expired,
            "lost" => Self::Lost,
            _ => return None,
        })
    }

    /// Whether the task can still change.
    #[must_use]
    pub const fn is_live(self) -> bool {
        matches!(self, Self::Running)
    }
}

/// One background task (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundTask {
    /// The process (also the task's id).
    pub process_id: ProcessId,
    /// Owning session.
    pub session_id: SessionId,
    /// Shell or monitor.
    pub kind: BackgroundTaskKind,
    /// Short description (model supplied, redacted, bounded).
    pub description: String,
    /// Command line (redacted, bounded).
    pub command: String,
    /// The tool call that started it (or was promoted into it).
    pub tool_execution_id: Option<ToolExecutionId>,
    /// A running foreground call was moved to the background.
    pub promoted: bool,
    /// State.
    pub status: BackgroundTaskStatus,
    /// Exit code once it exited.
    pub exit_code: Option<i32>,
    /// Whether its notices wake the session with a new turn.
    pub wake: bool,
    /// Monitor deadline after start.
    pub timeout_ms: Option<u64>,
    /// Absolute monitor deadline.
    pub deadline_at: Option<DateTime<Utc>>,
    /// Monitor line filter (regular expression).
    pub filter: Option<String>,
    /// Monitor batches delivered.
    pub events_delivered: u64,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// End time.
    pub ended_at: Option<DateTime<Utc>>,
    /// The end notice (or reason) once ended.
    pub end_message: Option<String>,
}

/// Why a notice exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
    /// A background shell finished.
    Exit,
    /// A monitor delivered a batch.
    MonitorOutput,
    /// A monitor ended.
    MonitorEnded,
    /// A task was lost by a daemon restart.
    Lost,
}

impl NoticeKind {
    /// Stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exit => "exit",
            Self::MonitorOutput => "monitor_output",
            Self::MonitorEnded => "monitor_ended",
            Self::Lost => "lost",
        }
    }

    /// Parse a stored name.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "exit" => Self::Exit,
            "monitor_output" => Self::MonitorOutput,
            "monitor_ended" => Self::MonitorEnded,
            "lost" => Self::Lost,
            _ => return None,
        })
    }
}

/// Delivery state of a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeState {
    /// Waiting for the session to become idle.
    Pending,
    /// Part of a wake batch whose turn may or may not exist yet.
    Claimed,
    /// Delivered as (part of) the input of `delivered_turn_id`.
    Delivered,
    /// Never delivered: the session was cancelled or archived.
    Dropped,
}

impl NoticeState {
    /// Stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Claimed => "claimed",
            Self::Delivered => "delivered",
            Self::Dropped => "dropped",
        }
    }

    /// Parse a stored name.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "pending" => Self::Pending,
            "claimed" => Self::Claimed,
            "delivered" => Self::Delivered,
            "dropped" => Self::Dropped,
            _ => return None,
        })
    }
}

/// Something background work must tell its session (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundNotice {
    /// Deterministic id (`exit:<process>`, `mon:<process>:<n>`,
    /// `monend:<process>`, `lost:<process>`): recording twice is a no-op.
    pub id: String,
    /// Session to notify.
    pub session_id: SessionId,
    /// The task it is about.
    pub process_id: ProcessId,
    /// Why.
    pub kind: NoticeKind,
    /// The notice text as the model will read it (redacted, bounded).
    pub text: String,
    /// Recording time (delivery order).
    pub created_at: DateTime<Utc>,
    /// Delivery state.
    pub state: NoticeState,
    /// Wake batch, once claimed.
    pub batch_id: Option<String>,
    /// Turn that delivered it.
    pub delivered_turn_id: Option<TurnId>,
    /// Delivery (or drop) time.
    pub delivered_at: Option<DateTime<Utc>>,
}

impl BackgroundNotice {
    /// A pending notice.
    #[must_use]
    pub fn pending(
        id: impl Into<String>,
        session_id: SessionId,
        process_id: ProcessId,
        kind: NoticeKind,
        text: impl Into<String>,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id: id.into(),
            session_id,
            process_id,
            kind,
            text: text.into(),
            created_at,
            state: NoticeState::Pending,
            batch_id: None,
            delivered_turn_id: None,
            delivered_at: None,
        }
    }
}

/// Durable background tasks and notices. Implemented by the SQLite store and
/// the in-memory test store; both pass the contract in
/// `craft_application::contract::background`.
#[async_trait]
pub trait BackgroundStore: Send + Sync + std::fmt::Debug {
    /// Create a task. `AlreadyExists` when the process already has one, or
    /// when another task has the same `tool_execution_id` (one task per tool
    /// call: that is what makes `tool.background` idempotent).
    async fn create_task(&self, task: BackgroundTask) -> PortResult<()>;

    /// The task of `process`. `NotFound` when there is none.
    async fn get_task(&self, process: &ProcessId) -> PortResult<BackgroundTask>;

    /// The task a tool call started or was promoted into, if any.
    async fn find_by_tool_execution(
        &self,
        tool_execution: &ToolExecutionId,
    ) -> PortResult<Option<BackgroundTask>>;

    /// Replace a task if its stored status is still `expected` (a
    /// compare-and-set; `Conflict` otherwise). A terminal record never
    /// changes: rewriting it with an identical value succeeds (so retries
    /// converge), any other value is a `Conflict`. Changing the session is a
    /// `Constraint` error.
    async fn update_task(
        &self,
        task: BackgroundTask,
        expected: BackgroundTaskStatus,
    ) -> PortResult<()>;

    /// Settle a task: the compare-and-set of [`update_task`](Self::update_task)
    /// and, when given, the insert of [`add_notice`](Self::add_notice), in one
    /// atomic step. Either both happen or neither does, so a crash can never
    /// leave a finished task without the notice that wakes its session (the
    /// settlement pattern of the notice outbox). Returns whether the notice
    /// was newly recorded (`false` without a notice, or when one with the
    /// same id already exists). Errors as `update_task` and `add_notice`.
    async fn settle_task(
        &self,
        task: BackgroundTask,
        expected: BackgroundTaskStatus,
        notice: Option<BackgroundNotice>,
    ) -> PortResult<bool>;

    /// Tasks of a session, by `created_at`, ties in creation order.
    async fn list_tasks(&self, session: &SessionId) -> PortResult<Vec<BackgroundTask>>;

    /// Every `Running` task (all sessions), by `created_at`, ties in creation
    /// order.
    async fn list_running(&self) -> PortResult<Vec<BackgroundTask>>;

    /// Number of `Running` tasks of `session`, or of all sessions.
    async fn count_running(&self, session: Option<&SessionId>) -> PortResult<u64>;

    /// Record a notice. Returns `false` (and changes nothing) when a notice
    /// with the same id exists. An empty id is a `Constraint` error.
    async fn add_notice(&self, notice: BackgroundNotice) -> PortResult<bool>;

    /// Sessions with `Pending` or `Claimed` notices (at most `limit`), in
    /// order of their oldest such notice.
    async fn sessions_with_pending_notices(&self, limit: u32) -> PortResult<Vec<SessionId>>;

    /// `Pending` and `Claimed` notices of a session, by `(created_at, id)`.
    async fn pending_notices(&self, session: &SessionId) -> PortResult<Vec<BackgroundNotice>>;

    /// Move the given `Pending` notices of `session` to `Claimed` under
    /// `batch`. Notices that are no longer pending are left alone; returns
    /// how many were claimed.
    async fn claim_notices(
        &self,
        session: &SessionId,
        ids: &[String],
        batch: &str,
    ) -> PortResult<u64>;

    /// Mark every `Claimed` notice of `batch` `Delivered` by `turn`.
    async fn mark_delivered(
        &self,
        batch: &str,
        turn: &TurnId,
        at: DateTime<Utc>,
    ) -> PortResult<u64>;

    /// Mark every `Pending` / `Claimed` notice of `session` `Dropped`.
    async fn drop_notices(&self, session: &SessionId, at: DateTime<Utc>) -> PortResult<u64>;

    /// Distinct wake batches of `session` delivered at or after `since`
    /// (the wake rate limit).
    async fn count_wakes_since(&self, session: &SessionId, since: DateTime<Utc>)
    -> PortResult<u64>;
}
