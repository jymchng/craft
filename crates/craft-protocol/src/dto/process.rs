use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::default_schema_version;
use crate::ids::{ExecutorId, ProcessId, RuntimeId, SessionId};

wire_enum!(
    /// State of a managed process.
    ProcessStatus {
        /// Being started.
        Starting => "starting",
        /// Running.
        Running => "running",
        /// Exited on its own.
        Exited => "exited",
        /// Terminated by a stop or signal request.
        Terminated => "terminated",
        /// Failed to start or lost.
        Failed => "failed",
    }
);

/// A managed, potentially long-running process (PRD §7.6). Survives client
/// disconnection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Process {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Process id (`prc_...`).
    pub id: ProcessId,
    /// Session that owns the process.
    pub session_id: SessionId,
    /// Runtime that started it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<RuntimeId>,
    /// Executable or shell command line.
    pub command: String,
    /// Arguments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arguments: Vec<String>,
    /// Working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
    /// Reference to the environment definition (never the secret values).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_reference: Option<String>,
    /// OS process id on the executor, when meaningful.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Executor running it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<ExecutorId>,
    /// State.
    pub status: ProcessStatus,
    /// Exit code once exited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Start time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    /// End time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
}

wire_enum!(
    /// State of a monitor.
    MonitorStatus {
        /// Watching.
        Running => "running",
        /// The deadline passed; the command was stopped.
        Expired => "expired",
        /// The command exited with status 0.
        Exited => "exited",
        /// The command exited non-zero, was killed or failed to run.
        Failed => "failed",
        /// Stopped by a client or the model.
        Stopped => "stopped",
        /// The daemon stopped supervising it (restart); never resumed.
        Lost => "lost",
    }
);

/// A monitor: a watched command whose stdout is delivered to its session in
/// batches until a deadline, its exit or a stop. Identified by its process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Monitor {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// The watched process (`prc_...`); also the monitor's id.
    pub process_id: ProcessId,
    /// Owning session.
    pub session_id: SessionId,
    /// Short description (untrusted).
    pub description: String,
    /// Command line (redacted).
    pub command: String,
    /// State.
    pub status: MonitorStatus,
    /// Deadline after start, in milliseconds.
    pub timeout_ms: u64,
    /// Absolute deadline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_at: Option<DateTime<Utc>>,
    /// Line filter (regular expression), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// Whether delivered batches wake the session.
    pub wake: bool,
    /// Batches delivered so far.
    pub events_delivered: u64,
    /// Exit code once the command exited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Start time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<DateTime<Utc>>,
    /// End time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
}

wire_enum!(
    /// Which stream a log chunk belongs to.
    LogStream {
        /// Standard output.
        Stdout => "stdout",
        /// Standard error.
        Stderr => "stderr",
        /// Interleaved (PTY) output.
        Combined => "combined",
    }
);

/// A chunk of process output returned by `process.logs` and carried by
/// `process.output` events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogChunk {
    /// Byte offset of the first byte of `text` in the stream; makes chunk
    /// application idempotent.
    pub offset: u64,
    /// Stream.
    pub stream: LogStream,
    /// UTF-8 text (invalid bytes replaced), redacted by the server.
    pub text: String,
    /// Capture time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<DateTime<Utc>>,
}
