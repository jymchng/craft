//! The request/response vocabulary between the dispatcher and the client
//! integration layer.
//!
//! The dispatcher never calls `craft-client`. It emits a [`ClientRequest`]
//! tagged with a [`RequestId`]; the [`runner`](super::runner) executes it
//! asynchronously and answers with a [`ClientResponse`] carrying the same id
//! (request correlation, PRD 06 §4.4). Both sides are plain data, so the
//! dispatcher is tested without a server and the runner without a UI.

use craft_protocol::dto::{
    ApprovalRequest, ApprovalScope, Artifact, Attachment, DecisionKind, Execution, ExecutionMode,
    LogChunk, ModelInfo, Process, Project, ProviderInvocation, Session, SessionSnapshot,
    SessionTreeNode, Severity, TimelineEntry, ToolInvocation, TranscriptEntry, Turn, Workspace,
};
use craft_protocol::ids::{ApprovalId, ProcessId, RuntimeId, SessionId, TurnId};
use craft_protocol::methods::{RuntimeInspectResult, SessionCreateParams};

use crate::events::TuiFailure;

/// Correlates a [`ClientResponse`] with the [`ClientRequest`] that caused it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(pub u64);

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
    /// Noun for messages ("archive failed: ...").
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

/// A read-only debugging query (PRD 04 §12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebugQuery {
    /// `execution.timeline`.
    Timeline {
        /// Minimum severity.
        min_severity: Option<Severity>,
    },
    /// `provider_invocation.list`.
    Providers,
    /// `tool_invocation.list`.
    Tools,
}

/// Everything the TUI can ask the server.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientRequest {
    /// `session.list`.
    ListSessions,
    /// `permission.list` (pending, all sessions).
    ListApprovals,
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
        /// Idempotency key (stable across retries of the same input).
        key: String,
        /// The message.
        text: String,
    },
    /// `turn.steer`.
    Steer {
        /// The session.
        session_id: SessionId,
        /// The running turn.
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
    /// `artifact.list`.
    LoadArtifacts {
        /// The session.
        session_id: SessionId,
    },
    /// `execution.list`.
    LoadExecutions {
        /// The session.
        session_id: SessionId,
    },
    /// A debugging query.
    Debug {
        /// The session.
        session_id: SessionId,
        /// What to fetch.
        query: DebugQuery,
    },
}

impl ClientRequest {
    /// Short description for loading indicators and error messages.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::ListSessions => "sessions",
            Self::ListApprovals => "approvals",
            Self::LoadCatalog => "workspaces and models",
            Self::OpenSession { .. } => "session",
            Self::LoadHistory { .. } => "history",
            Self::StartTurn { .. } => "message",
            Self::Steer { .. } => "steering",
            Self::CreateSession(_) => "new session",
            Self::SessionOp { op, .. } => op.label(),
            Self::DecideApproval { .. } => "approval decision",
            Self::LoadTree { .. } => "agent hierarchy",
            Self::LoadProcesses { .. } => "processes",
            Self::LoadProcessLogs { .. } => "process output",
            Self::ProcessOp { .. } => "process control",
            Self::InspectRuntime { .. } => "runtime",
            Self::LoadArtifacts { .. } => "artifacts",
            Self::LoadExecutions { .. } => "executions",
            Self::Debug { query, .. } => match query {
                DebugQuery::Timeline { .. } => "timeline",
                DebugQuery::Providers => "provider invocations",
                DebugQuery::Tools => "tool invocations",
            },
        }
    }

    /// True for reads: they may be cancelled and repeated freely.
    #[must_use]
    pub const fn is_read(&self) -> bool {
        matches!(
            self,
            Self::ListSessions
                | Self::ListApprovals
                | Self::LoadCatalog
                | Self::OpenSession { .. }
                | Self::LoadHistory { .. }
                | Self::LoadTree { .. }
                | Self::LoadProcesses { .. }
                | Self::LoadProcessLogs { .. }
                | Self::InspectRuntime { .. }
                | Self::LoadArtifacts { .. }
                | Self::LoadExecutions { .. }
                | Self::Debug { .. }
        )
    }

    /// True for periodic background refreshes, which are not shown as
    /// "loading" and whose failures are not turned into toasts every time.
    #[must_use]
    pub const fn is_background(&self) -> bool {
        matches!(
            self,
            Self::ListSessions | Self::ListApprovals | Self::LoadProcessLogs { .. }
        )
    }
}

/// What `ClientRequest::OpenSession` produced.
#[derive(Debug, Clone, PartialEq)]
pub struct Opened {
    /// The snapshot the view is built from.
    pub snapshot: SessionSnapshot,
    /// This client's attachment, when it attached.
    pub attachment: Option<Attachment>,
    /// Whether a live subscription was established.
    pub live: bool,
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

/// Process output fetched with `process.logs`.
#[derive(Debug, Clone, PartialEq)]
pub struct LogPage {
    /// The chunks.
    pub chunks: Vec<LogChunk>,
    /// Offset to continue from.
    pub next_offset: u64,
    /// Whether more output is already available.
    pub has_more: bool,
}

/// Projects, workspaces and models offered by the server.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Catalog {
    /// Projects.
    pub projects: Vec<Project>,
    /// Workspaces.
    pub workspaces: Vec<Workspace>,
    /// Models.
    pub models: Vec<ModelInfo>,
}

/// The successful result of a [`ClientRequest`].
#[derive(Debug, Clone, PartialEq)]
pub enum ResponseData {
    /// `ListSessions`.
    Sessions(Vec<Session>),
    /// `ListApprovals`.
    Approvals(Vec<ApprovalRequest>),
    /// `LoadCatalog`.
    Catalog(Box<Catalog>),
    /// `OpenSession`.
    Opened(Box<Opened>),
    /// `LoadHistory`.
    History(HistoryPage),
    /// `StartTurn`.
    Turn(Box<Turn>),
    /// `Steer` and other calls without a useful result.
    Done,
    /// `CreateSession`, `SessionOp` (the updated or new session).
    Session(Box<Session>),
    /// `SessionOp::Attach`.
    Attached(Box<Attachment>),
    /// `DecideApproval`.
    Approval(Box<ApprovalRequest>),
    /// `LoadTree` (rooted at the top-most ancestor).
    Tree(Box<SessionTreeNode>),
    /// `LoadProcesses`.
    Processes(Vec<Process>),
    /// `LoadProcessLogs`.
    Logs(LogPage),
    /// `ProcessOp`.
    Process(Box<Process>),
    /// `InspectRuntime`.
    Runtime(Box<RuntimeInspectResult>),
    /// `LoadArtifacts`.
    Artifacts(Vec<Artifact>),
    /// `LoadExecutions`.
    Executions(Vec<Execution>),
    /// `Debug` timeline.
    Timeline(Vec<TimelineEntry>),
    /// `Debug` provider invocations.
    Providers(Vec<ProviderInvocation>),
    /// `Debug` tool invocations.
    Tools(Vec<ToolInvocation>),
}

/// The answer to a [`ClientRequest`].
#[derive(Debug, Clone, PartialEq)]
pub struct ClientResponse {
    /// Id of the request.
    pub id: RequestId,
    /// Its outcome.
    pub result: Result<ResponseData, TuiFailure>,
}
