//! `process.*` methods: managed long-running processes (PRD §7.6).
//! A disconnected client never kills a managed process.

use serde::{Deserialize, Serialize};

use crate::dto::{LogChunk, LogStream, Monitor, MonitorStatus, Process, ProcessStatus};
use crate::ids::{ExecutorId, ProcessId, SessionId, ToolExecutionId};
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
    /// Bytes between the requested `offset` and the first returned chunk that
    /// were discarded by log retention (the on-disk log is a bounded ring).
    /// Additive field: absent from older servers.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub missed_bytes: u64,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's `skip_serializing_if` signature
fn is_zero(value: &u64) -> bool {
    *value == 0
}

// ---- monitors ----------------------------------------------------------------

/// Params of `monitor.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorListParams {
    /// Session.
    pub session_id: SessionId,
    /// Any of these statuses (all when empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status: Vec<MonitorStatus>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `monitor.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorListResult {
    /// Monitors, oldest first.
    pub items: Vec<Monitor>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `monitor.stop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorStopParams {
    /// The monitor's process.
    pub process_id: ProcessId,
}

/// Result of `monitor.stop`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorResult {
    /// The monitor after the call.
    pub monitor: Monitor,
}

// ---- tool.background -----------------------------------------------------------

/// Params of `tool.background`: move a running, backgroundable tool call (a
/// foreground shell command) to the background. The call returns to the
/// model at once ("moved to background, process id X") and the process
/// continues as background work of the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolBackgroundParams {
    /// Session that owns the call.
    pub session_id: SessionId,
    /// The running tool execution.
    pub tool_execution_id: ToolExecutionId,
}

/// Result of `tool.background`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolBackgroundResult {
    /// The tool execution.
    pub tool_execution_id: ToolExecutionId,
    /// The process that now runs in the background.
    pub process_id: ProcessId,
    /// True when an earlier call already moved it (idempotent replay).
    #[serde(default)]
    pub already_backgrounded: bool,
}
