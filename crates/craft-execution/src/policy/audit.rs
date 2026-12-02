//! Audit records for command and file mutations.
//!
//! Every command, file mutation, process start/stop, workspace change and
//! policy denial produces an [`AuditRecord`] delivered to an [`AuditSink`].
//! Records are redacted before they reach the sink and never contain
//! environment values (only names) or file contents.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use craft_domain::ids::{ExecutorId, RuntimeId, SessionId};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

/// Who triggered an operation.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Actor {
    /// Session the operation belongs to.
    pub session_id: Option<SessionId>,
    /// Runtime executing it.
    pub runtime_id: Option<RuntimeId>,
    /// Free-form label, for example a tool name or `"system"`.
    pub label: String,
}

impl Actor {
    /// No attribution available.
    #[must_use]
    pub fn anonymous() -> Self {
        Self {
            session_id: None,
            runtime_id: None,
            label: "anonymous".to_owned(),
        }
    }

    /// A labelled actor without session context.
    #[must_use]
    pub fn labelled(label: impl Into<String>) -> Self {
        Self {
            session_id: None,
            runtime_id: None,
            label: label.into(),
        }
    }

    /// Attach session and runtime identity.
    #[must_use]
    pub fn in_session(mut self, session_id: SessionId, runtime_id: RuntimeId) -> Self {
        self.session_id = Some(session_id);
        self.runtime_id = Some(runtime_id);
        self
    }
}

/// What was done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditAction {
    /// A command ran to completion (or timeout/cancel).
    Command,
    /// A file was written.
    FileWrite,
    /// A file or directory was removed.
    FileRemove,
    /// A directory was created.
    DirCreate,
    /// A managed process was started.
    ProcessStart,
    /// A signal was sent to a managed process.
    ProcessSignal,
    /// A managed process was terminated.
    ProcessTerminate,
    /// A workspace was created.
    WorkspaceCreate,
    /// A workspace was destroyed.
    WorkspaceDestroy,
    /// A snapshot was captured.
    SnapshotCreate,
    /// A snapshot was restored.
    SnapshotRestore,
    /// A read-only operation that was denied by policy.
    ReadDenied,
}

/// How it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum AuditOutcome {
    /// Completed (a command with a non-zero exit is still `Success`; the
    /// exit code is in `detail`).
    Success,
    /// Failed for a non-policy reason.
    Failure {
        /// Redacted reason.
        reason: String,
    },
    /// Refused by policy.
    Denied {
        /// Redacted reason.
        reason: String,
    },
    /// Cancelled by the caller.
    Cancelled,
    /// Timed out.
    TimedOut,
}

/// One audit entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRecord {
    /// When it was recorded.
    pub at: DateTime<Utc>,
    /// Executor that handled it.
    pub executor_id: ExecutorId,
    /// Who.
    pub actor: Actor,
    /// What.
    pub action: AuditAction,
    /// Where: redacted command line or path.
    pub target: String,
    /// Working directory for commands.
    pub cwd: Option<String>,
    /// Names (never values) of environment variables passed to the command.
    pub env_names: Vec<String>,
    /// Names of requested variables that policy stripped.
    pub env_stripped: Vec<String>,
    /// Outcome.
    pub outcome: AuditOutcome,
    /// Extra redacted detail, for example `exit_code=1`.
    pub detail: Option<String>,
    /// Duration, for commands.
    pub duration: Option<Duration>,
}

/// Receives audit records. Must not block: the executor calls it inline.
pub trait AuditSink: Send + Sync + std::fmt::Debug {
    /// Record `record`. Implementations that forward over a channel should
    /// drop and count on overflow rather than block.
    fn record(&self, record: AuditRecord);
}

/// Discards every record.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullAuditSink;

impl AuditSink for NullAuditSink {
    fn record(&self, _record: AuditRecord) {}
}

/// Forwards records over a bounded channel with a drop-and-count overflow
/// policy.
#[derive(Debug, Clone)]
pub struct ChannelAuditSink {
    tx: mpsc::Sender<AuditRecord>,
    dropped: Arc<AtomicU64>,
}

impl ChannelAuditSink {
    /// Create a sink and its receiver. `capacity` is clamped to at least 1.
    #[must_use]
    pub fn new(capacity: usize) -> (Self, mpsc::Receiver<AuditRecord>) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        (
            Self {
                tx,
                dropped: Arc::new(AtomicU64::new(0)),
            },
            rx,
        )
    }

    /// Number of records dropped because the channel was full or closed.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

impl AuditSink for ChannelAuditSink {
    fn record(&self, record: AuditRecord) {
        if self.tx.try_send(record).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Keeps records in memory (tests and diagnostics). Bounded: the oldest
/// records are discarded beyond `capacity`.
#[derive(Debug)]
pub struct MemoryAuditSink {
    capacity: usize,
    records: Mutex<std::collections::VecDeque<AuditRecord>>,
}

impl MemoryAuditSink {
    /// Create a sink retaining at most `capacity` records.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            records: Mutex::new(std::collections::VecDeque::new()),
        }
    }

    /// Snapshot of retained records, oldest first.
    #[must_use]
    pub fn records(&self) -> Vec<AuditRecord> {
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }
}

impl AuditSink for MemoryAuditSink {
    fn record(&self, record: AuditRecord) {
        let mut guard = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back(record);
    }
}
