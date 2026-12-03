//! Out-call ports the server owns because no application service backs them
//! yet.
//!
//! [`ProcessControl`] is the control-plane port behind `process.start`,
//! `process.stop`, `process.restart` and `process.signal`. Reads
//! (`process.list/get/logs`) come straight from the repositories; mutations
//! must go through the execution plane, which the composition root wires in.
//! Until then [`UnavailableProcessControl`] answers `unsupported_capability`
//! and [`FakeProcessControl`] records calls for tests.
//!
//! [`BackgroundControl`] is the port behind `monitor.list`, `monitor.stop` and
//! `tool.background` (WP5 background work); [`UnavailableBackgroundControl`]
//! is its default. `process.logs` goes through [`ProcessControl::logs`]: the
//! durable per-process log lives in the execution plane.

use std::sync::Mutex;

use async_trait::async_trait;
use craft_application::ports::BackgroundTask;
use craft_application::services::{Principal, ServiceError, ServiceResult};
use craft_domain::entities::ProcessRecord;
use craft_domain::ids::{ExecutorId, ProcessId, SessionId, ToolExecutionId};
use craft_protocol::dto::LogStream;
use craft_protocol::methods::ProcessLogsResult;

/// A `process.logs` query (the server clamps `limit_bytes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogsQuery {
    /// Byte offset to start from.
    pub offset: u64,
    /// Most bytes of text to return.
    pub limit_bytes: usize,
    /// Restrict to one stream.
    pub stream: Option<LogStream>,
}

/// Result of [`BackgroundControl::background_tool`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolBackgrounded {
    /// The process now running in the background.
    pub process_id: ProcessId,
    /// An earlier call already moved it.
    pub already_backgrounded: bool,
}

/// Background work as the server sees it. Implementations MUST authorize
/// against the owning session.
#[async_trait]
pub trait BackgroundControl: Send + Sync + std::fmt::Debug {
    /// Monitors of `session`, oldest first.
    async fn list_monitors(
        &self,
        principal: &Principal,
        session: &SessionId,
    ) -> ServiceResult<Vec<BackgroundTask>>;

    /// Stop a monitor; returns it after the stop.
    async fn stop_monitor(
        &self,
        principal: &Principal,
        process: &ProcessId,
    ) -> ServiceResult<BackgroundTask>;

    /// Move a running, backgroundable tool call to the background
    /// (idempotent).
    async fn background_tool(
        &self,
        principal: &Principal,
        session: &SessionId,
        call: &ToolExecutionId,
    ) -> ServiceResult<ToolBackgrounded>;
}

/// The default: no background-work service attached.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableBackgroundControl;

fn no_background() -> ServiceError {
    ServiceError::unsupported("background work needs an execution backend, none is attached")
}

#[async_trait]
impl BackgroundControl for UnavailableBackgroundControl {
    async fn list_monitors(
        &self,
        _: &Principal,
        _: &SessionId,
    ) -> ServiceResult<Vec<BackgroundTask>> {
        Err(no_background())
    }

    async fn stop_monitor(&self, _: &Principal, _: &ProcessId) -> ServiceResult<BackgroundTask> {
        Err(no_background())
    }

    async fn background_tool(
        &self,
        _: &Principal,
        _: &SessionId,
        _: &ToolExecutionId,
    ) -> ServiceResult<ToolBackgrounded> {
        Err(no_background())
    }
}

/// A request to start a managed process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartProcess {
    /// Owning session.
    pub session_id: SessionId,
    /// Program.
    pub command: String,
    /// Arguments (never shell-interpolated).
    pub arguments: Vec<String>,
    /// Working directory; defaults to the workspace root.
    pub working_directory: Option<String>,
    /// Reference to an environment definition (never inline secrets).
    pub environment_reference: Option<String>,
    /// Target executor.
    pub executor_id: Option<ExecutorId>,
}

/// Mutating process operations. Implementations MUST authorize against the
/// owning session (the server has already enforced the method's access
/// requirement) and route execution through the permission system.
#[async_trait]
pub trait ProcessControl: Send + Sync + std::fmt::Debug {
    /// Starts a process.
    async fn start(&self, principal: &Principal, req: StartProcess)
    -> ServiceResult<ProcessRecord>;

    /// Stops a process, gracefully within `timeout_ms` unless `force`.
    async fn stop(
        &self,
        principal: &Principal,
        id: &ProcessId,
        timeout_ms: Option<u64>,
        force: bool,
    ) -> ServiceResult<ProcessRecord>;

    /// Restarts a process (stop then start with the same definition).
    async fn restart(&self, principal: &Principal, id: &ProcessId) -> ServiceResult<ProcessRecord>;

    /// Sends a symbolic signal (`SIGINT`, `SIGTERM`, ...).
    async fn signal(
        &self,
        principal: &Principal,
        id: &ProcessId,
        signal: &str,
    ) -> ServiceResult<ProcessRecord>;

    /// Reads a process's output by offset (`process.logs`). The default has
    /// no log store and answers `unsupported_capability`.
    async fn logs(
        &self,
        _principal: &Principal,
        _id: &ProcessId,
        _query: LogsQuery,
    ) -> ServiceResult<ProcessLogsResult> {
        Err(ServiceError::unsupported(
            "process logs need a log store, none is attached",
        ))
    }
}

/// The default: no execution plane attached.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableProcessControl;

fn unavailable() -> ServiceError {
    ServiceError::unsupported("process control needs an execution backend, none is attached")
}

#[async_trait]
impl ProcessControl for UnavailableProcessControl {
    async fn start(&self, _: &Principal, _: StartProcess) -> ServiceResult<ProcessRecord> {
        Err(unavailable())
    }
    async fn stop(
        &self,
        _: &Principal,
        _: &ProcessId,
        _: Option<u64>,
        _: bool,
    ) -> ServiceResult<ProcessRecord> {
        Err(unavailable())
    }
    async fn restart(&self, _: &Principal, _: &ProcessId) -> ServiceResult<ProcessRecord> {
        Err(unavailable())
    }
    async fn signal(&self, _: &Principal, _: &ProcessId, _: &str) -> ServiceResult<ProcessRecord> {
        Err(unavailable())
    }
}

/// One recorded [`FakeProcessControl`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessCall {
    /// `start`
    Start(StartProcess),
    /// `stop` (id, timeout, force)
    Stop(ProcessId, Option<u64>, bool),
    /// `restart`
    Restart(ProcessId),
    /// `signal`
    Signal(ProcessId, String),
}

/// A [`ProcessControl`] that records calls and answers from the process
/// repository record supplied by the test (`set_response`).
#[derive(Debug, Default)]
pub struct FakeProcessControl {
    calls: Mutex<Vec<ProcessCall>>,
    response: Mutex<Option<ProcessRecord>>,
}

impl FakeProcessControl {
    /// The record returned by every call.
    pub fn set_response(&self, record: ProcessRecord) {
        *self
            .response
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(record);
    }

    /// Calls so far.
    #[must_use]
    pub fn calls(&self) -> Vec<ProcessCall> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn record(&self, call: ProcessCall) -> ServiceResult<ProcessRecord> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(call);
        self.response
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .ok_or_else(|| ServiceError::unavailable("no scripted process response"))
    }
}

#[async_trait]
impl ProcessControl for FakeProcessControl {
    async fn start(&self, _: &Principal, req: StartProcess) -> ServiceResult<ProcessRecord> {
        self.record(ProcessCall::Start(req))
    }
    async fn stop(
        &self,
        _: &Principal,
        id: &ProcessId,
        timeout_ms: Option<u64>,
        force: bool,
    ) -> ServiceResult<ProcessRecord> {
        self.record(ProcessCall::Stop(*id, timeout_ms, force))
    }
    async fn restart(&self, _: &Principal, id: &ProcessId) -> ServiceResult<ProcessRecord> {
        self.record(ProcessCall::Restart(*id))
    }
    async fn signal(
        &self,
        _: &Principal,
        id: &ProcessId,
        signal: &str,
    ) -> ServiceResult<ProcessRecord> {
        self.record(ProcessCall::Signal(*id, signal.to_owned()))
    }
}
