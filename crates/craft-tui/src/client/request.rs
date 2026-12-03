//! The request/response vocabulary between the dispatcher and the client
//! integration layer.
//!
//! The dispatcher never calls `craft-client`. It emits a [`ClientRequest`]
//! tagged with a [`RequestId`]; the [`runner`](super::runner) executes it
//! asynchronously and answers with a [`ClientResponse`] carrying the same id
//! (request correlation, PRD 06 §4.4). Both sides are plain data, so the
//! dispatcher is tested without a server and the runner without a UI.

use craft_protocol::dto::{
    ApprovalRequest, ApprovalScope, Attachment, DecisionKind, ExecutionMode, HubPreferences,
    ModelInfo, PermissionMode, PolicyScope, Process, Session, SessionSnapshot, SessionTreeNode,
    SkillActivation, TranscriptEntry, Turn, Workspace,
};
use craft_protocol::ids::{ApprovalId, PolicyId, SessionId, SubscriptionId, TurnId, WorkspaceId};
use craft_protocol::methods::{
    FeedReplayResult, HubPreferencesResult, InputReference, PermissionDecisionResult,
    PermissionListPoliciesResult, RewindMode, SessionCompactResult, SessionContextResult,
    SessionCreateParams, SessionMarkSeenResult, SessionRewindResult, SessionSetModelResult,
    SessionUsageResult, SkillListResult, TurnCheckpoint, WorkspaceDiffResult,
    WorkspaceListFilesResult, WorkspaceStatusResult,
};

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
    /// `session.update` with a new title.
    Rename {
        /// The new title.
        title: String,
    },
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
            Self::Rename { .. } => "rename",
        }
    }
}

/// Everything the TUI can ask the server.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientRequest {
    /// `session.list`.
    ListSessions,
    /// `permission.list` (pending, all sessions).
    ListApprovals,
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
        /// Skills the user activated for this turn (`/<skill-name>`).
        skills: Vec<SkillActivation>,
        /// The `@path` mentions the daemon expands into the model context.
        references: Vec<InputReference>,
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
        /// Comment for the audit trail.
        comment: Option<String>,
    },
    /// `workspace.get`: the workspace of the open session.
    GetWorkspace(WorkspaceId),
    /// `workspace.list`.
    ListWorkspaces,
    /// `process.list` of a session.
    ListProcesses {
        /// The session.
        session_id: SessionId,
    },
    /// `session.tree`: the session with its child sessions.
    SessionTree {
        /// The session.
        session_id: SessionId,
    },
    /// `permission.list` of one session, pending only (the server requires
    /// a session id).
    ListSessionApprovals {
        /// The session.
        session_id: SessionId,
    },
    /// `transcript.get latest`: the newest entries, for the hub's peek.
    PeekTranscript {
        /// The session.
        session_id: SessionId,
    },
    /// `session.create` from the hub's dispatch input; the first turn
    /// follows as [`ClientRequest::DispatchTurn`].
    DispatchSession {
        /// What to create.
        params: Box<SessionCreateParams>,
        /// The first message.
        text: String,
        /// Idempotency key of the first turn.
        key: String,
    },
    /// `turn.start` of a session dispatched from the hub.
    DispatchTurn {
        /// The session.
        session_id: SessionId,
        /// Idempotency key.
        key: String,
        /// The message.
        text: String,
    },
    /// `session.update { title }`.
    RenameSession {
        /// The session.
        session_id: SessionId,
        /// The new title.
        title: String,
        /// Revision the rename was made against.
        expected_revision: Option<u64>,
    },
    /// `event.snapshot` of the open session, to reload the projection after
    /// the stream delivered an event this version could not decode.
    RefreshSnapshot {
        /// The session.
        session_id: SessionId,
    },
    /// `session.checkpoints.list`: rewind points.
    ListCheckpoints {
        /// The session.
        session_id: SessionId,
    },
    /// `session.rewind` with boundary `before` (Claude Code's semantics).
    Rewind {
        /// The session.
        session_id: SessionId,
        /// The picked turn.
        to_turn_id: TurnId,
        /// What to restore.
        mode: RewindMode,
        /// Overwrite files changed outside Craft.
        force: bool,
    },
    /// `model.list`, every page (bounded).
    ListModels,
    /// `session.set_model`. Patch semantics: `None` leaves a field as it is,
    /// `Some(None)` clears the override.
    SetModel {
        /// The session.
        session_id: SessionId,
        /// Provider.
        provider: Option<Option<String>>,
        /// Model.
        model: Option<Option<String>>,
        /// Reasoning effort.
        effort: Option<Option<String>>,
    },
    /// `session.compact` with an idempotency key.
    Compact {
        /// The session.
        session_id: SessionId,
        /// Idempotency key.
        key: String,
        /// Guidance for the summary.
        instructions: Option<String>,
    },
    /// `session.context`.
    SessionContext {
        /// The session.
        session_id: SessionId,
    },
    /// `session.usage`.
    SessionUsage {
        /// The session.
        session_id: SessionId,
    },
    /// `workspace.list_files` of the session's workspace (directories too).
    ListFiles {
        /// The session.
        session_id: SessionId,
        /// Path prefix (empty: everything).
        prefix: String,
        /// Continue from this cursor.
        cursor: Option<String>,
    },
    /// `workspace.status`.
    WorkspaceStatus {
        /// The session.
        session_id: SessionId,
    },
    /// `workspace.diff` (empty `paths`: the whole working tree).
    WorkspaceDiff {
        /// The session.
        session_id: SessionId,
        /// Restrict to these paths.
        paths: Vec<String>,
    },
    /// `feed.subscribe`: the daemon-wide feed for the agent hub. Answered
    /// once subscribed; the batches follow as `AppEvent::Feed` tagged with
    /// this request's id until the feed is stopped (`Effect::StopFeed`) or
    /// replaced by another `FeedSubscribe`.
    FeedSubscribe {
        /// Resume after this feed sequence (`None`: live from the head).
        after: Option<u64>,
        /// `workspace_path_prefix` filter.
        workspace_prefix: Option<String>,
    },
    /// `feed.replay`: one page of the feed (transports that cannot push).
    FeedReplay {
        /// Read after this feed sequence (`None`: from the retained start).
        after: Option<u64>,
        /// Most entries.
        limit: u32,
        /// `workspace_path_prefix` filter.
        workspace_prefix: Option<String>,
    },
    /// `session.mark_seen`: the user looked at the session up to `sequence`.
    MarkSeen {
        /// The session.
        session_id: SessionId,
        /// Seen up to here (`None`: the session's head).
        sequence: Option<u64>,
    },
    /// `hub.preferences.get`.
    GetHubPreferences,
    /// `hub.preferences.set` with compare-and-set on `expected_revision`.
    SetHubPreferences {
        /// The complete new preferences.
        preferences: HubPreferences,
        /// The revision they were made against.
        expected_revision: u64,
        /// Local edits included (they are dropped once accepted).
        edits: usize,
    },
    /// `session.set_permission_mode`.
    SetPermissionMode {
        /// The session.
        session_id: SessionId,
        /// The mode asked for.
        mode: PermissionMode,
    },
    /// `permission.list_policies`, every page (bounded).
    ListPolicies {
        /// The session.
        session_id: SessionId,
    },
    /// `permission.update_policy` removing one grant.
    RevokePolicy {
        /// The session the listing belongs to.
        session_id: SessionId,
        /// Where the grant applies.
        scope: PolicyScope,
        /// The scoped resource (session, workspace or project id).
        scope_id: Option<String>,
        /// The grant.
        policy_id: PolicyId,
    },
    /// `skill.list` with the session's workspace.
    ListSkills {
        /// The session (`None`: user-level and built-in skills only).
        session_id: Option<SessionId>,
    },
    /// A request of the child-agent surfaces (`agent.*`, messaging a child).
    Subagent(super::subagents::SubagentRequest),
}

impl ClientRequest {
    /// Short description for loading indicators and error messages.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::ListSessions => "sessions",
            Self::ListApprovals => "approvals",
            Self::OpenSession { .. } => "session",
            Self::LoadHistory { .. } => "history",
            Self::StartTurn { .. } => "message",
            Self::Steer { .. } => "steering",
            Self::CreateSession(_) => "new session",
            Self::SessionOp { op, .. } => op.label(),
            Self::DecideApproval { .. } => "approval decision",
            Self::GetWorkspace(_) => "workspace",
            Self::ListWorkspaces => "workspaces",
            Self::ListProcesses { .. } => "processes",
            Self::SessionTree { .. } => "agents",
            Self::ListSessionApprovals { .. } => "approvals",
            Self::PeekTranscript { .. } => "peek",
            Self::DispatchSession { .. } => "new session",
            Self::DispatchTurn { .. } => "first message",
            Self::RenameSession { .. } => "rename",
            Self::RefreshSnapshot { .. } => "session",
            Self::ListCheckpoints { .. } => "checkpoints",
            Self::Rewind { .. } => "rewind",
            Self::ListModels => "models",
            Self::SetModel { .. } => "model change",
            Self::Compact { .. } => "compaction",
            Self::SessionContext { .. } => "context",
            Self::SessionUsage { .. } => "usage",
            Self::ListFiles { .. } => "files",
            Self::WorkspaceStatus { .. } => "workspace status",
            Self::WorkspaceDiff { .. } => "diff",
            Self::FeedSubscribe { .. } | Self::FeedReplay { .. } => "agent feed",
            Self::MarkSeen { .. } => "seen marker",
            Self::GetHubPreferences | Self::SetHubPreferences { .. } => "hub preferences",
            Self::SetPermissionMode { .. } => "permission mode",
            Self::ListPolicies { .. } => "permission rules",
            Self::RevokePolicy { .. } => "revoke",
            Self::ListSkills { .. } => "skills",
            Self::Subagent(request) => request.label(),
        }
    }

    /// True for reads: they may be cancelled and repeated freely.
    #[must_use]
    pub const fn is_read(&self) -> bool {
        matches!(
            self,
            Self::ListSessions
                | Self::ListApprovals
                | Self::OpenSession { .. }
                | Self::LoadHistory { .. }
                | Self::GetWorkspace(_)
                | Self::ListWorkspaces
                | Self::ListProcesses { .. }
                | Self::SessionTree { .. }
                | Self::ListSessionApprovals { .. }
                | Self::PeekTranscript { .. }
                | Self::RefreshSnapshot { .. }
                | Self::ListCheckpoints { .. }
                | Self::ListModels
                | Self::SessionContext { .. }
                | Self::SessionUsage { .. }
                | Self::ListFiles { .. }
                | Self::WorkspaceStatus { .. }
                | Self::WorkspaceDiff { .. }
                | Self::FeedSubscribe { .. }
                | Self::FeedReplay { .. }
                | Self::GetHubPreferences
                | Self::ListPolicies { .. }
                | Self::ListSkills { .. }
        ) || matches!(self, Self::Subagent(request) if request.is_read())
    }

    /// True for periodic background refreshes, which are not shown as
    /// "loading" and whose failures are not turned into toasts every time.
    #[must_use]
    pub const fn is_background(&self) -> bool {
        matches!(
            self,
            Self::ListSessions
                | Self::ListApprovals
                | Self::GetWorkspace(_)
                | Self::ListWorkspaces
                | Self::ListProcesses { .. }
                | Self::SessionTree { .. }
                | Self::ListSessionApprovals { .. }
                | Self::PeekTranscript { .. }
                | Self::RefreshSnapshot { .. }
                | Self::SessionContext { .. }
                | Self::SessionUsage { .. }
                | Self::ListFiles { .. }
                | Self::FeedSubscribe { .. }
                | Self::FeedReplay { .. }
                | Self::MarkSeen { .. }
                | Self::GetHubPreferences
                | Self::SetHubPreferences { .. }
                | Self::ListPolicies { .. }
                | Self::ListSkills { .. }
        ) || matches!(self, Self::Subagent(request) if request.is_read())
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

/// The successful result of a [`ClientRequest`].
#[derive(Debug, Clone, PartialEq)]
pub enum ResponseData {
    /// `ListSessions`.
    Sessions(Vec<Session>),
    /// `ListApprovals`.
    Approvals(Vec<ApprovalRequest>),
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
    /// `GetWorkspace`.
    Workspace(Box<Workspace>),
    /// `ListWorkspaces`.
    Workspaces(Vec<Workspace>),
    /// `ListProcesses`.
    Processes(Vec<Process>),
    /// `SessionTree`.
    Tree(Box<SessionTreeNode>),
    /// `RefreshSnapshot`.
    Snapshot(Box<SessionSnapshot>),
    /// `ListCheckpoints`.
    Checkpoints(Vec<TurnCheckpoint>),
    /// `Rewind`.
    Rewound(Box<SessionRewindResult>),
    /// `ListModels`.
    Models {
        /// The models.
        items: Vec<ModelInfo>,
        /// More exist than were loaded.
        truncated: bool,
    },
    /// `SetModel`.
    ModelSet(Box<SessionSetModelResult>),
    /// `Compact`.
    Compaction(Box<SessionCompactResult>),
    /// `SessionContext`.
    Context(Box<SessionContextResult>),
    /// `SessionUsage`.
    Usage(Box<SessionUsageResult>),
    /// `ListFiles`.
    Files(Box<WorkspaceListFilesResult>),
    /// `WorkspaceStatus`.
    GitStatus(Box<WorkspaceStatusResult>),
    /// `WorkspaceDiff`.
    Diff(Box<WorkspaceDiffResult>),
    /// `FeedSubscribe`: the subscription is open.
    FeedSubscribed {
        /// The subscription.
        subscription_id: SubscriptionId,
        /// Coverage starts after this feed sequence.
        after: u64,
        /// Replay batches cover up to here.
        replayed_through: u64,
    },
    /// `FeedReplay`.
    FeedPage(Box<FeedReplayResult>),
    /// `MarkSeen`.
    Seen(Box<SessionMarkSeenResult>),
    /// `GetHubPreferences`, `SetHubPreferences`.
    HubPreferences(Box<HubPreferencesResult>),

    /// `DecideApproval`, with what became of a requested grant.
    Decided(Box<PermissionDecisionResult>),
    /// `SetPermissionMode` (the session after the change).
    PermissionModeSet(Box<Session>),
    /// `ListPolicies`.
    Policies {
        /// The rules (pages concatenated).
        result: Box<PermissionListPoliciesResult>,
        /// More rules exist than were loaded.
        truncated: bool,
    },
    /// `RevokePolicy`.
    Revoked,
    /// `ListSkills`.
    Skills(Box<SkillListResult>),
    /// `Subagent`.
    Subagent(super::subagents::SubagentResponse),
}

/// The answer to a [`ClientRequest`].
#[derive(Debug, Clone, PartialEq)]
pub struct ClientResponse {
    /// Id of the request.
    pub id: RequestId,
    /// Its outcome.
    pub result: Result<ResponseData, TuiFailure>,
}
