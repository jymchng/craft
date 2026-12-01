//! The vocabulary between the three halves of the TUI.
//!
//! * An [`Action`] is something that *happened*: a key, a tick, a result or an
//!   event from the server. Actions are the only input of the reducer.
//! * An [`Effect`] is something the reducer *wants done*: a protocol call, a
//!   subscription, the terminal bell. Effects are executed asynchronously by
//!   [`effects`](crate::effects) and their results come back as actions.
//!
//! Both are plain data, so reducer tests need neither a server nor a runtime.

use chrono::{DateTime, Utc};
use craft_protocol::dto::{
    ApprovalRequest, ApprovalScope, Attachment, DecisionKind, ExecutionMode, LogChunk, ModelInfo,
    Presence, Process, Project, ProviderAttempt, ProviderInvocation, ReplayManifest,
    ReplayTimelineEntry, Session, SessionSnapshot, SessionTreeNode, Severity, Span, TimelineEntry,
    ToolInvocation, TraceSummary, TranscriptEntry, Turn, Workspace,
};
use craft_protocol::events::EventEnvelope;
use craft_protocol::ids::{ApprovalId, ProcessId, RuntimeId, SessionId, TurnId};
use craft_protocol::methods::{RuntimeInspectResult, SessionCreateParams};
use crossterm::event::KeyEvent;

use super::state::Connection;

/// Why a protocol call did not produce a result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiFailure {
    /// Coarse classification that drives the UI reaction.
    pub kind: FailureKind,
    /// Message for the user (never contains credentials).
    pub message: String,
}

/// Classification of an [`ApiFailure`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// The server or the negotiated capabilities do not offer the method.
    Unsupported,
    /// The resource does not exist.
    NotFound,
    /// The caller is not allowed to do this.
    Forbidden,
    /// The request conflicts with the current state (already decided, ...).
    Conflict,
    /// Connection lost, timeout or client closed.
    Unreachable,
    /// Anything else.
    Other,
}

impl ApiFailure {
    /// A failure of the given kind.
    #[must_use]
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// True when the feature simply does not exist on this server.
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        self.kind == FailureKind::Unsupported
    }
}

/// Result of a protocol call.
pub type ApiResult<T> = Result<T, ApiFailure>;

/// What `Effect::OpenSession` produced.
#[derive(Debug, Clone, PartialEq)]
pub struct Opened {
    /// The snapshot the view is built from.
    pub snapshot: SessionSnapshot,
    /// This client's attachment, when it attached.
    pub attachment: Option<Attachment>,
    /// Whether a live subscription was established.
    pub live: bool,
}

/// One item of a session's event stream, mirroring the SDK's `SessionEvent`.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// A durable event.
    Event(Box<EventEnvelope>),
    /// Replay finished; live delivery began.
    Live {
        /// Head sequence at the switch.
        head_sequence: u64,
    },
    /// The connection was lost; the SDK is reconnecting.
    Reconnecting {
        /// Attempt number.
        attempt: u32,
        /// Why.
        cause: String,
    },
    /// The subscription resumed without a gap.
    Reconnected {
        /// Last sequence delivered before the interruption.
        resumed_after: u64,
    },
    /// Replay was impossible: rebuild from this snapshot.
    Resynced(Box<SessionSnapshot>),
    /// The stream ended (with the error, if any).
    Ended(Option<String>),
}

/// A page of older transcript entries.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryPage {
    /// The entries.
    pub entries: Vec<TranscriptEntry>,
    /// Whether even older entries exist.
    pub has_more_before: bool,
    /// Cursor of the next older page.
    pub cursor: Option<String>,
}

/// A chunk of process output fetched with `process.logs`.
#[derive(Debug, Clone, PartialEq)]
pub struct LogPage {
    /// The chunks.
    pub chunks: Vec<LogChunk>,
    /// Offset to continue from.
    pub next_offset: u64,
    /// Whether more output is already available.
    pub has_more: bool,
}

/// Choices for the new-session wizard.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Catalog {
    /// Projects.
    pub projects: Vec<Project>,
    /// Workspaces.
    pub workspaces: Vec<Workspace>,
    /// Models.
    pub models: Vec<ModelInfo>,
}

/// A session-level control operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionOp {
    /// `session.attach`.
    Attach,
    /// `session.detach`.
    Detach,
    /// `session.interrupt`.
    Interrupt,
    /// `session.cancel`.
    Cancel,
    /// `session.resume`.
    Resume,
    /// `session.archive`.
    Archive,
    /// `session.fork` (whole history).
    Fork {
        /// Title of the fork.
        title: Option<String>,
    },
    /// `session.set_execution_mode`.
    SetMode(ExecutionMode),
}

impl SessionOp {
    /// Verb for messages ("archive failed: ...").
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Attach => "attach",
            Self::Detach => "detach",
            Self::Interrupt => "interrupt",
            Self::Cancel => "cancel",
            Self::Resume => "resume",
            Self::Archive => "archive",
            Self::Fork { .. } => "fork",
            Self::SetMode(_) => "mode change",
        }
    }
}

/// A process control operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessOp {
    /// `process.stop`.
    Stop,
    /// `process.restart`.
    Restart,
    /// `process.signal` with this signal name.
    Signal(String),
}

/// What a control operation returned.
#[derive(Debug, Clone, PartialEq)]
pub enum OpOutcome {
    /// The updated session.
    Session(Box<Session>),
    /// A new session (created or forked) that should be opened.
    NewSession(Box<Session>),
    /// This client is now attached.
    Attached(Box<Attachment>),
    /// This client detached from the session.
    Detached(SessionId),
    /// The updated process.
    Process(Box<Process>),
}

/// A debug query (PRD 04 §12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebugQuery {
    /// `execution.timeline`.
    Timeline {
        /// Session.
        session_id: SessionId,
        /// Minimum severity.
        min_severity: Option<Severity>,
    },
    /// `provider_invocation.list`.
    Providers {
        /// Session.
        session_id: SessionId,
    },
    /// `provider_invocation.get` (with the retry chain).
    ProviderDetail {
        /// Invocation id.
        invocation_id: String,
    },
    /// `tool_invocation.list`.
    Tools {
        /// Session.
        session_id: SessionId,
    },
    /// `tool_invocation.get`.
    ToolDetail {
        /// Invocation id.
        invocation_id: String,
    },
    /// `trace.get` with spans.
    Trace {
        /// Trace id.
        trace_id: String,
    },
    /// `replay.get` + `replay.timeline`.
    Replay {
        /// Replay id.
        replay_id: String,
    },
}

/// The answer to a [`DebugQuery`].
#[derive(Debug, Clone, PartialEq)]
pub enum DebugData {
    /// Timeline entries.
    Timeline(ApiResult<Vec<TimelineEntry>>),
    /// Provider invocations.
    Providers(ApiResult<Vec<ProviderInvocation>>),
    /// One provider invocation and its attempts.
    ProviderDetail(ApiResult<(Box<ProviderInvocation>, Vec<ProviderAttempt>)>),
    /// Tool invocations.
    Tools(ApiResult<Vec<ToolInvocation>>),
    /// One tool invocation.
    ToolDetail(ApiResult<Box<ToolInvocation>>),
    /// A trace and its spans.
    Trace(ApiResult<(Box<TraceSummary>, Vec<Span>)>),
    /// A replay manifest and its timeline.
    Replay(ApiResult<(Box<ReplayManifest>, Vec<ReplayTimelineEntry>)>),
}

/// Everything the reducer reacts to.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// A key press.
    Key(KeyEvent),
    /// A bracketed paste.
    Paste(String),
    /// The terminal was resized.
    Resize(u16, u16),
    /// Time passed.
    Tick(DateTime<Utc>),
    /// A termination signal arrived (SIGINT, SIGTERM, SIGHUP) or the input
    /// stream ended.
    Shutdown,
    /// The connection state changed.
    Connection(Connection),
    /// `presence.notify`.
    Presence(Box<Presence>),
    /// `session.list` finished.
    SessionsLoaded(ApiResult<Vec<Session>>),
    /// `permission.list` (pending) finished.
    ApprovalsLoaded(ApiResult<Vec<ApprovalRequest>>),
    /// Wizard choices arrived.
    CatalogLoaded(Box<Catalog>),
    /// `Effect::OpenSession` finished.
    SessionOpened {
        /// The session.
        session_id: SessionId,
        /// Snapshot and attachment, or the failure.
        result: ApiResult<Box<Opened>>,
    },
    /// An item of the session's event stream.
    Stream {
        /// The session.
        session_id: SessionId,
        /// The item.
        event: StreamEvent,
    },
    /// `transcript.get` finished.
    HistoryLoaded {
        /// The session.
        session_id: SessionId,
        /// The page.
        result: ApiResult<HistoryPage>,
    },
    /// `turn.start` finished.
    TurnSubmitted {
        /// The session.
        session_id: SessionId,
        /// Idempotency key of the submission.
        key: String,
        /// The created turn.
        result: ApiResult<Box<Turn>>,
    },
    /// `turn.steer` finished.
    Steered {
        /// The session.
        session_id: SessionId,
        /// Outcome.
        result: ApiResult<()>,
    },
    /// A session control operation finished.
    SessionOpDone {
        /// The session.
        session_id: SessionId,
        /// The operation.
        op: SessionOp,
        /// Outcome.
        result: ApiResult<OpOutcome>,
    },
    /// `session.create` finished.
    SessionCreated(ApiResult<Box<Session>>),
    /// `permission.approve` / `permission.reject` finished.
    ApprovalDecided {
        /// The approval.
        approval_id: ApprovalId,
        /// The approval after the decision.
        result: ApiResult<Box<ApprovalRequest>>,
    },
    /// `session.tree` finished.
    TreeLoaded {
        /// The session the tree was requested for.
        origin: SessionId,
        /// The tree, rooted at the top-most ancestor.
        result: ApiResult<Box<SessionTreeNode>>,
    },
    /// `process.list` finished.
    ProcessesLoaded {
        /// The session.
        session_id: SessionId,
        /// The processes.
        result: ApiResult<Vec<Process>>,
    },
    /// `process.logs` finished.
    ProcessLogsLoaded {
        /// The process.
        process_id: ProcessId,
        /// The output.
        result: ApiResult<LogPage>,
    },
    /// A process control operation finished.
    ProcessOpDone {
        /// The process.
        process_id: ProcessId,
        /// The operation.
        op: ProcessOp,
        /// The updated process.
        result: ApiResult<Box<Process>>,
    },
    /// `runtime.inspect` finished.
    RuntimeLoaded(ApiResult<Box<RuntimeInspectResult>>),
    /// A debug query finished.
    Debug(DebugData),
}

/// Everything the reducer can ask the outside world to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// `session.list`.
    LoadSessions,
    /// `permission.list` (pending, all sessions).
    LoadApprovals,
    /// `project.list`, `workspace.list`, `model.list`.
    LoadCatalog,
    /// Attach (optional), fetch a snapshot and subscribe after it. Replaces
    /// any previous subscription of this TUI.
    OpenSession {
        /// The session.
        session_id: SessionId,
        /// Call `session.attach` first.
        attach: bool,
        /// Subscribe to live events.
        subscribe: bool,
    },
    /// Drop the subscription of a session.
    CloseSession {
        /// The session.
        session_id: SessionId,
    },
    /// `transcript.get`: one page older than what is loaded.
    LoadHistory {
        /// The session.
        session_id: SessionId,
        /// Continue from this cursor.
        cursor: Option<String>,
        /// First page: entries at or below this event sequence.
        before_sequence: Option<u64>,
    },
    /// `turn.start` with an idempotency key.
    StartTurn {
        /// The session.
        session_id: SessionId,
        /// Idempotency key.
        key: String,
        /// The message.
        text: String,
    },
    /// `turn.steer`.
    Steer {
        /// The session.
        session_id: SessionId,
        /// The active turn.
        turn_id: TurnId,
        /// Idempotency key.
        key: String,
        /// The guidance.
        text: String,
    },
    /// `session.create`.
    CreateSession(Box<SessionCreateParams>),
    /// A session control operation.
    SessionOp {
        /// The session.
        session_id: SessionId,
        /// The operation.
        op: SessionOp,
    },
    /// `permission.approve` / `permission.reject`.
    DecideApproval {
        /// The approval.
        approval_id: ApprovalId,
        /// Approve or reject.
        decision: DecisionKind,
        /// Scope of an approval.
        scope: Option<ApprovalScope>,
    },
    /// `session.tree` of the top-most ancestor of a session.
    LoadTree {
        /// The session.
        session_id: SessionId,
    },
    /// `process.list`.
    LoadProcesses {
        /// The session.
        session_id: SessionId,
    },
    /// `process.logs`.
    LoadProcessLogs {
        /// The process.
        process_id: ProcessId,
        /// Continue from this offset.
        offset: Option<u64>,
    },
    /// A process control operation.
    ProcessOp {
        /// The process.
        process_id: ProcessId,
        /// The operation.
        op: ProcessOp,
    },
    /// `runtime.inspect`.
    InspectRuntime {
        /// The runtime.
        runtime_id: RuntimeId,
    },
    /// A debug query.
    Debug(DebugQuery),
    /// Ring the terminal bell.
    Bell,
    /// Leave the event loop.
    Quit,
}
