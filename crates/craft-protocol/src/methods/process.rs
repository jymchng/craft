//! `process.*` methods: managed long-running processes (PRD §7.6).
//! A disconnected client never kills a managed process.

use serde::{Deserialize, Serialize};

use crate::dto::{LogChunk, LogStream, Process, ProcessStatus};
use crate::ids::{ExecutorId, ProcessId, SessionId};
use crate::pagination::{PageInfo, PageRequest};

/// Params of `process.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessListParams {
    /// Session.
    pub session_id: SessionId,
    /// Any of these statuses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status: Vec<ProcessStatus>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `process.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessListResult {
    /// Processes.
    pub items: Vec<Process>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `process.get` and `process.restart`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessGetParams {
    /// Process.
    pub process_id: ProcessId,
}

/// Result of process methods returning one process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessResult {
    /// The process.
    pub process: Process,
}

/// Params of `process.start`. Subject to the permission system: the call may
/// create an approval request instead of starting immediately (the returned
/// process is then `starting` and the approval is announced as an event).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessStartParams {
    /// Session that will own the process.
    pub session_id: SessionId,
    /// Executable or shell command line.
    pub command: String,
    /// Arguments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arguments: Vec<String>,
    /// Working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
    /// Reference to a named environment definition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_reference: Option<String>,
    /// Executor to use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<ExecutorId>,
}

/// Params of `process.stop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessStopParams {
    /// Process.
    pub process_id: ProcessId,
    /// Wait this long for a graceful stop before force-killing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Kill immediately.
    #[serde(default)]
    pub force: bool,
}

/// Params of `process.signal`. `signal` is a symbolic name (`SIGINT`,
/// `SIGTERM`, `SIGKILL`, `SIGHUP`, `SIGUSR1`, `SIGUSR2`); executors that do not
/// support signals fail with `unsupported_capability`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessSignalParams {
    /// Process.
    pub process_id: ProcessId,
    /// Symbolic signal name.
    pub signal: String,
}

/// Params of `process.logs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessLogsParams {
    /// Process.
    pub process_id: ProcessId,
    /// Byte offset to start from (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// Maximum bytes to return (server clamps).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_bytes: Option<u64>,
    /// Restrict to a stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<LogStream>,
}

/// Result of `process.logs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessLogsResult {
    /// Output chunks, ascending by offset.
    pub chunks: Vec<LogChunk>,
    /// Offset to pass for the next call.
    pub next_offset: u64,
    /// True when more output is already available.
    pub has_more: bool,
    /// Process status at response time.
    pub status: ProcessStatus,
}
