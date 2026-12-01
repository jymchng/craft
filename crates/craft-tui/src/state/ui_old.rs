//! The pure presentation model of the TUI.
//!
//! [`State`] holds only presentation state: which screen is shown, what is
//! selected, what the user typed, and *projections* of server state (session
//! list, the open session's [`SessionView`], pending approvals). Nothing here
//! is authoritative and nothing is persisted: dropping the state (quitting or
//! crashing) cannot affect a session.
//!
//! The state is mutated only by [`update`](super::update::update).

use std::collections::VecDeque;

use chrono::{DateTime, Duration, Utc};
use craft_protocol::capabilities::{CapabilitySet, names};
use craft_protocol::dto::{
    ApprovalRequest, ExecutionMode, ModelInfo, Presence, Project, ProviderAttempt,
    ProviderInvocation, ReplayManifest, ReplayTimelineEntry, Session, SessionStatus,
    SessionTreeNode, Severity, Span, TimelineEntry, ToolInvocation, TraceSummary, Workspace,
};
use craft_protocol::ids::{ApprovalId, AttachmentId, ProcessId, SessionId};
use craft_protocol::methods::RuntimeInspectResult;

use super::command::DebugTab;
use super::ring::RingBuffer;
use super::session::SessionView;
use crate::input::editor::Editor;
use crate::input::keymap::{KeyContext, Keymap};
use crate::theme::Theme;

/// Toasts shown at once.
pub const MAX_TOASTS: usize = 4;
/// Inputs that may wait in the local queue of a session.
pub const MAX_QUEUED_INPUTS: usize = 32;
/// Sessions kept in the dashboard list.
pub const MAX_DASHBOARD_SESSIONS: usize = 500;
/// Pending approvals kept across all sessions.
pub const MAX_APPROVALS: usize = 256;
/// Rows kept per debug list (timeline, invocations, spans).
pub const MAX_DEBUG_ROWS: usize = 500;
/// Presence entries kept.
pub const MAX_PRESENCE: usize = 64;
/// How long a toast stays visible.
pub const TOAST_TTL_SECS: i64 = 6;
/// Text shown when the server lacks a capability or method.
pub const NOT_AVAILABLE: &str = "not available on this server";

/// What the negotiated capability set allows. The TUI never assumes a
/// capability the server did not negotiate: UI affordances are gated on these
/// flags and a refused call is still handled gracefully.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Caps {
    /// `session.subscribe`: live event streams.
    pub subscribe: bool,
    /// `session.attach`.
    pub attach: bool,
    /// `session.create`.
    pub create: bool,
    /// `permission.approve`: this client may decide approvals.
    pub approve: bool,
    /// `streaming`: partial content events (`item.delta`, output chunks).
    pub streaming: bool,
    /// `rich_diff`: file change items are delivered natively.
    pub rich_diff: bool,
    /// `terminal`: command execution items are delivered natively.
    pub terminal: bool,
    /// `transcript.read`: `transcript.get` pagination.
    pub transcript_read: bool,
    /// `debug.inspect`: timeline and invocation inspectors.
    pub debug_inspect: bool,
    /// `trace.read`: trace viewer.
    pub trace_read: bool,
}

impl Caps {
    /// Derives the flags from the negotiated set.
    #[must_use]
    pub fn from_set(set: &CapabilitySet) -> Self {
        Self {
            subscribe: set.contains(names::SESSION_SUBSCRIBE),
            attach: set.contains(names::SESSION_ATTACH),
            create: set.contains(names::SESSION_CREATE),
            approve: set.contains(names::PERMISSION_APPROVE),
            streaming: set.contains(names::STREAMING),
            rich_diff: set.contains(names::RICH_DIFF),
            terminal: set.contains(names::TERMINAL),
            transcript_read: set.contains(names::TRANSCRIPT_READ),
            debug_inspect: set.contains(names::DEBUG_INSPECT),
            trace_read: set.contains(names::TRACE_READ),
        }
    }

    /// Everything enabled (tests, demos).
    #[must_use]
    pub const fn all() -> Self {
        Self {
            subscribe: true,
            attach: true,
            create: true,
            approve: true,
            streaming: true,
            rich_diff: true,
            terminal: true,
            transcript_read: true,
            debug_inspect: true,
            trace_read: true,
        }
    }
}

/// The capabilities the TUI can make use of. The CLI declares these in
/// `ConnectOptions::with_capabilities` before calling [`run`](crate::run);
/// the server's answer decides what is actually enabled.
#[must_use]
pub fn recommended_capabilities() -> CapabilitySet {
    CapabilitySet::try_from_names([
        names::SESSION_SUBSCRIBE,
        names::SESSION_ATTACH,
        names::SESSION_CREATE,
        names::PERMISSION_APPROVE,
        names::STREAMING,
        names::RICH_DIFF,
        names::TERMINAL,
        names::NOTIFICATIONS,
        names::RUNTIME_INSPECT,
        names::TRANSCRIPT_READ,
        names::DEBUG_INSPECT,
        names::TRACE_READ,
    ])
    .unwrap_or_default()
}

/// A value fetched from the server on demand.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Loadable<T> {
    /// Not requested yet.
    #[default]
    Idle,
    /// A request is in flight.
    Loading,
    /// Loaded.
    Ready(T),
    /// The server (or the negotiated capability set) does not offer it.
    Unavailable,
    /// The request failed.
    Failed(String),
}

impl<T> Loadable<T> {
    /// The loaded value, if any.
    #[must_use]
    pub fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(value) => Some(value),
            _ => None,
        }
    }

    /// True while a request is in flight.
    #[must_use]
    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }

    /// True before the first request.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        matches!(self, Self::Idle)
    }
}

/// The two main screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// Session dashboard.
    Dashboard,
    /// One session.
    Session,
}

/// Dashboard filters (PRD §17.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DashboardTab {
    /// Every session, most recent activity first.
    Recent,
    /// Sessions that are queued, running, recovering or waiting.
    Active,
    /// Active sessions in background execution mode.
    Background,
    /// Sessions waiting for an approval or for input.
    Waiting,
    /// Failed or interrupted sessions.
    Failed,
    /// Completed sessions.
    Completed,
}

impl DashboardTab {
    /// Tab order.
    pub const ALL: [Self; 6] = [
        Self::Recent,
        Self::Active,
        Self::Background,
        Self::Waiting,
        Self::Failed,
        Self::Completed,
    ];

    /// Tab label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Recent => "Recent",
            Self::Active => "Active",
            Self::Background => "Background",
            Self::Waiting => "Waiting",
            Self::Failed => "Failed",
            Self::Completed => "Completed",
        }
    }

    /// Whether `session` belongs to the tab.
    #[must_use]
    pub fn matches(self, session: &Session) -> bool {
        let active = is_active_status(session.status);
        match self {
            Self::Recent => true,
            Self::Active => active,
            Self::Background => active && session.execution_mode == ExecutionMode::Background,
            Self::Waiting => matches!(
                session.status,
                SessionStatus::WaitingForApproval | SessionStatus::WaitingForInput
            ),
            Self::Failed => matches!(
                session.status,
                SessionStatus::Failed | SessionStatus::Interrupted
            ),
            Self::Completed => session.status == SessionStatus::Completed,
        }
    }
}

/// True for statuses in which the session is doing or about to do work.
#[must_use]
pub const fn is_active_status(status: SessionStatus) -> bool {
    matches!(
        status,
        SessionStatus::Queued
            | SessionStatus::Running
            | SessionStatus::Recovering
            | SessionStatus::WaitingForApproval
            | SessionStatus::WaitingForInput
    )
}

/// Dashboard model.
#[derive(Debug, Clone, PartialEq)]
pub struct Dashboard {
    /// Sessions as last listed by the server.
    pub sessions: Vec<Session>,
    /// A `session.list` call is in flight.
    pub loading: bool,
    /// The list was loaded at least once.
    pub loaded: bool,
    /// Why the last refresh failed.
    pub error: Option<String>,
    /// Active filter tab.
    pub tab: DashboardTab,
    /// Search text (title, id, tags).
    pub search: String,
    /// The search field has the focus.
    pub searching: bool,
    /// Selected row within the visible rows.
    pub selected: usize,
    /// When the list was last requested.
    pub last_refresh: Option<DateTime<Utc>>,
}

impl Default for Dashboard {
    fn default() -> Self {
        Self {
            sessions: Vec::new(),
            loading: false,
            loaded: false,
            error: None,
            tab: DashboardTab::Recent,
            search: String::new(),
            searching: false,
            selected: 0,
            last_refresh: None,
        }
    }
}

impl Dashboard {
    /// Sessions passing the tab filter and the search text.
    #[must_use]
    pub fn visible(&self) -> Vec<&Session> {
        let needle = self.search.to_lowercase();
        self.sessions
            .iter()
            .filter(|s| self.tab.matches(s))
            .filter(|s| {
                needle.is_empty()
                    || s.title.to_lowercase().contains(&needle)
                    || s.id.as_str().to_lowercase().contains(&needle)
                    || s.tags.iter().any(|t| t.to_lowercase().contains(&needle))
            })
            .collect()
    }

    /// The selected session.
    #[must_use]
    pub fn selected_session(&self) -> Option<&Session> {
        self.visible().get(self.selected).copied()
    }

    /// Number of sessions in `tab`.
    #[must_use]
    pub fn count(&self, tab: DashboardTab) -> usize {
        self.sessions.iter().filter(|s| tab.matches(s)).count()
    }

    /// Active sessions that are children of another session.
    #[must_use]
    pub fn active_children(&self) -> usize {
        self.sessions
            .iter()
            .filter(|s| s.parent_session_id.is_some() && is_active_status(s.status))
            .count()
    }

    pub(crate) fn clamp_selection(&mut self) {
        let len = self.visible().len();
        self.selected = self.selected.min(len.saturating_sub(1));
    }
}

/// Severity of a toast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    /// Neutral information.
    Info,
    /// Something finished well.
    Success,
    /// Attention needed.
    Warn,
    /// Something failed.
    Error,
}

/// A transient, non-blocking notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    /// Severity.
    pub level: ToastLevel,
    /// Message.
    pub text: String,
    /// When it disappears.
    pub expires_at: DateTime<Utc>,
}

/// An input waiting to be sent as a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedInput {
    /// Idempotency key used for `turn.start` (stable across retries).
    pub key: String,
    /// The message.
    pub text: String,
}

/// Presentation state of the open session.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionUi {
    /// The composer.
    pub editor: Editor,
    /// Inputs typed while a turn was active, sent one by one afterwards.
    pub queue: VecDeque<QueuedInput>,
    /// The input whose `turn.start` is in flight.
    pub sending: Option<QueuedInput>,
    /// Automatic sending is paused after a failed submission.
    pub queue_paused: bool,
    /// Lines scrolled up from the newest content.
    pub scroll: usize,
    /// A `transcript.get` call is in flight.
    pub loading_history: bool,
    /// This client's attachment, when attached.
    pub attachment: Option<AttachmentId>,
    /// Approvals whose dialog the user dismissed (they stay pending).
    pub dismissed: Vec<ApprovalId>,
}

/// The session currently open in this TUI.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenSession {
    /// Projection of the server state.
    pub view: SessionView,
    /// Local presentation state.
    pub ui: SessionUi,
}

/// A destructive operation waiting for confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingOp {
    /// Archive a session.
    Archive(SessionId),
    /// Cancel the active and queued turns of a session.
    Cancel(SessionId),
    /// Stop a process.
    StopProcess(ProcessId),
    /// Restart a process.
    RestartProcess(ProcessId),
    /// Send SIGINT to a process.
    SignalProcess(ProcessId),
    /// Quit although inputs are still queued locally.
    Quit,
}

/// A dialog on top of everything else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Modal {
    /// Yes/no confirmation of a destructive operation.
    Confirm {
        /// Dialog title.
        title: String,
        /// What will happen.
        message: String,
        /// The operation to run on confirmation.
        op: PendingOp,
    },
    /// Decide an approval.
    Approval(ApprovalId),
}

/// Child agent browser state.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeState {
    /// The session the tree was requested for.
    pub origin: SessionId,
    /// The tree.
    pub root: Loadable<Box<SessionTreeNode>>,
    /// Selected row.
    pub selected: usize,
}

/// One row of the flattened session tree.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeRow<'a> {
    /// Nesting depth (0 is the root).
    pub depth: usize,
    /// The node.
    pub node: &'a SessionTreeNode,
}

impl TreeState {
    /// Depth-first flattening of the tree.
    #[must_use]
    pub fn rows(&self) -> Vec<TreeRow<'_>> {
        fn walk<'a>(node: &'a SessionTreeNode, depth: usize, out: &mut Vec<TreeRow<'a>>) {
            if out.len() >= MAX_DEBUG_ROWS || depth > 32 {
                return;
            }
            out.push(TreeRow { depth, node });
            for child in &node.children {
                walk(child, depth + 1, out);
            }
        }
        let mut rows = Vec::new();
        if let Some(root) = self.root.ready() {
            walk(root, 0, &mut rows);
        }
        rows
    }
}

/// Process view state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProcessState {
    /// Selected process row.
    pub selected: usize,
    /// Keep the log tail in view and poll for new output.
    pub follow: bool,
    /// Lines scrolled up from the tail.
    pub scroll: usize,
    /// A `process.list` call is in flight.
    pub loading: bool,
    /// The server refused `process.list`.
    pub unavailable: bool,
    /// When logs were last requested.
    pub last_poll: Option<DateTime<Utc>>,
}

/// Runtime inspection state.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RuntimeState {
    /// Result of `runtime.inspect`.
    pub inspect: Loadable<Box<RuntimeInspectResult>>,
    /// Scroll offset.
    pub scroll: usize,
}

/// Debug views state (PRD 04 §12).
#[derive(Debug, Clone, PartialEq)]
pub struct DebugState {
    /// Active tab.
    pub tab: DebugTab,
    /// Selected row of the active tab.
    pub selected: usize,
    /// Minimum severity shown in the timeline.
    pub min_severity: Option<Severity>,
    /// `execution.timeline`.
    pub timeline: Loadable<Vec<TimelineEntry>>,
    /// `provider_invocation.list`.
    pub providers: Loadable<Vec<ProviderInvocation>>,
    /// `provider_invocation.get` of the selected row: the retry chain.
    pub provider_detail: Loadable<(Box<ProviderInvocation>, Vec<ProviderAttempt>)>,
    /// `tool_invocation.list`.
    pub tools: Loadable<Vec<ToolInvocation>>,
    /// `tool_invocation.get` of the selected row.
    pub tool_detail: Loadable<Box<ToolInvocation>>,
    /// Trace being viewed.
    pub trace_id: Option<String>,
    /// `trace.get`.
    pub trace: Loadable<(Box<TraceSummary>, Vec<Span>)>,
    /// Replay being viewed.
    pub replay_id: Option<String>,
    /// `replay.get` + `replay.timeline`.
    pub replay: Loadable<(Box<ReplayManifest>, Vec<ReplayTimelineEntry>)>,
}

impl DebugState {
    /// Fresh state showing `tab`.
    #[must_use]
    pub fn new(tab: DebugTab) -> Self {
        Self {
            tab,
            selected: 0,
            min_severity: None,
            timeline: Loadable::Idle,
            providers: Loadable::Idle,
            provider_detail: Loadable::Idle,
            tools: Loadable::Idle,
            tool_detail: Loadable::Idle,
            trace_id: None,
            trace: Loadable::Idle,
            replay_id: None,
            replay: Loadable::Idle,
        }
    }

    /// Number of rows in the active tab.
    #[must_use]
    pub fn row_count(&self) -> usize {
        match self.tab {
            DebugTab::Timeline => self.timeline.ready().map_or(0, Vec::len),
            DebugTab::Providers => self.providers.ready().map_or(0, Vec::len),
            DebugTab::Tools => self.tools.ready().map_or(0, Vec::len),
            DebugTab::Trace => self.trace.ready().map_or(0, |(_, spans)| spans.len()),
            DebugTab::Replay => self.replay.ready().map_or(0, |(_, rows)| rows.len()),
        }
    }
}

/// A field of the new-session wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WizardField {
    /// Session title (text).
    Title,
    /// Project (choice).
    Project,
    /// Workspace (choice, filtered by project).
    Workspace,
    /// Agent profile id (text, optional).
    Agent,
    /// Model (choice).
    Model,
    /// Execution mode (choice).
    Mode,
    /// Initial instructions (text).
    Instructions,
}

impl WizardField {
    /// Field order.
    pub const ALL: [Self; 7] = [
        Self::Title,
        Self::Project,
        Self::Workspace,
        Self::Agent,
        Self::Model,
        Self::Mode,
        Self::Instructions,
    ];

    /// Field label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Project => "Project",
            Self::Workspace => "Workspace",
            Self::Agent => "Agent",
            Self::Model => "Model",
            Self::Mode => "Execution mode",
            Self::Instructions => "Instructions",
        }
    }

    /// True for free-text fields.
    #[must_use]
    pub const fn is_text(self) -> bool {
        matches!(self, Self::Title | Self::Agent | Self::Instructions)
    }
}

/// New-session wizard state.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WizardState {
    /// Focused field (index into [`WizardField::ALL`]).
    pub field: usize,
    /// Title text.
    pub title: String,
    /// Agent profile id text.
    pub agent: String,
    /// Initial instructions text.
    pub instructions: String,
    /// Selected project (`None` = no project).
    pub project: Option<usize>,
    /// Selected workspace among those of the project (`None` = none).
    pub workspace: Option<usize>,
    /// Selected model (`None` = server default).
    pub model: Option<usize>,
    /// Background instead of foreground execution.
    pub background: bool,
    /// Projects offered by the server.
    pub projects: Vec<Project>,
    /// Workspaces offered by the server.
    pub workspaces: Vec<Workspace>,
    /// Models offered by the server.
    pub models: Vec<ModelInfo>,
    /// `session.create` is in flight.
    pub submitting: bool,
    /// Validation or server error.
    pub error: Option<String>,
}

impl WizardState {
    /// The focused field.
    #[must_use]
    pub fn current(&self) -> WizardField {
        WizardField::ALL[self.field.min(WizardField::ALL.len() - 1)]
    }

    /// Workspaces of the selected project (all of them without a project).
    #[must_use]
    pub fn project_workspaces(&self) -> Vec<&Workspace> {
        let project = self.project.and_then(|i| self.projects.get(i));
        self.workspaces
            .iter()
            .filter(|w| project.is_none_or(|p| w.project_id == p.id))
            .collect()
    }

    /// Display value of a field.
    #[must_use]
    pub fn value(&self, field: WizardField) -> String {
        match field {
            WizardField::Title => self.title.clone(),
            WizardField::Agent => self.agent.clone(),
            WizardField::Instructions => self.instructions.clone(),
            WizardField::Project => self
                .project
                .and_then(|i| self.projects.get(i))
                .map_or_else(|| "(none)".to_owned(), |p| p.name.clone()),
            WizardField::Workspace => self
                .workspace
                .and_then(|i| self.project_workspaces().get(i).map(|w| w.name.clone()))
                .unwrap_or_else(|| "(none)".to_owned()),
            WizardField::Model => self
                .model
                .and_then(|i| self.models.get(i))
                .map_or_else(|| "(server default)".to_owned(), |m| m.name.clone()),
            WizardField::Mode => if self.background {
                "background"
            } else {
                "foreground"
            }
            .to_owned(),
        }
    }
}

/// A full-screen view on top of the current screen.
#[derive(Debug, Clone, PartialEq)]
pub enum Overlay {
    /// Keys and commands.
    Help {
        /// Scroll offset.
        scroll: usize,
    },
    /// Pending approvals of every session.
    Approvals {
        /// Selected row.
        selected: usize,
    },
    /// Child agent browser.
    Tree(TreeState),
    /// Processes and logs.
    Processes(ProcessState),
    /// File changes.
    Diff {
        /// Selected change.
        selected: usize,
        /// Scroll offset within the diff.
        scroll: usize,
    },
    /// Runtime inspection.
    Runtime(RuntimeState),
    /// Activity timeline.
    Activity {
        /// Lines scrolled up from the newest entry.
        scroll: usize,
    },
    /// Debug views.
    Debug(Box<DebugState>),
    /// New-session wizard.
    Wizard(Box<WizardState>),
}

/// Connection state as shown in the status line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Connection {
    /// Connected and authenticated.
    #[default]
    Connected,
    /// Reconnecting.
    Reconnecting {
        /// Attempt number.
        attempt: u32,
        /// Why the connection ended.
        cause: String,
    },
    /// The client is closed.
    Closed {
        /// Why.
        reason: String,
    },
}

/// Static settings of a TUI instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Negotiated capabilities.
    pub caps: Caps,
    /// Key bindings.
    pub keymap: Keymap,
    /// Colours.
    pub theme: Theme,
    /// Ring the terminal bell on important notifications.
    pub bell: bool,
    /// Seconds between dashboard refreshes.
    pub refresh_secs: i64,
    /// Unique prefix of the idempotency keys minted by this instance.
    pub instance: String,
    /// Server version string for the status line.
    pub server_version: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            caps: Caps::all(),
            keymap: Keymap::default(),
            theme: Theme::default(),
            bell: false,
            refresh_secs: 5,
            instance: "tui".to_owned(),
            server_version: String::new(),
        }
    }
}

/// The whole presentation model.
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    /// Static settings.
    pub settings: Settings,
    /// Current screen.
    pub screen: Screen,
    /// Dashboard model.
    pub dashboard: Dashboard,
    /// The open session, if any.
    pub session: Option<OpenSession>,
    /// Session being opened (snapshot requested).
    pub opening: Option<SessionId>,
    /// Pending approvals across all sessions (from `permission.list`).
    pub approvals: Vec<ApprovalRequest>,
    /// Approval whose decision is in flight.
    pub deciding: Option<ApprovalId>,
    /// Overlay on top of the screen.
    pub overlay: Option<Overlay>,
    /// Dialog on top of everything.
    pub modal: Option<Modal>,
    /// Visible toasts.
    pub toasts: RingBuffer<Toast>,
    /// Connection state.
    pub connection: Connection,
    /// Other clients, as last announced by `presence.notify`.
    pub presence: Vec<Presence>,
    /// Wall clock, advanced by `Action::Tick`.
    pub now: DateTime<Utc>,
    /// Terminal size.
    pub size: (u16, u16),
    /// Set when the user asked to leave.
    pub should_quit: bool,
    next_key: u64,
}

impl State {
    /// A fresh model showing the dashboard.
    #[must_use]
    pub fn new(settings: Settings, now: DateTime<Utc>) -> Self {
        Self {
            settings,
            screen: Screen::Dashboard,
            dashboard: Dashboard::default(),
            session: None,
            opening: None,
            approvals: Vec::new(),
            deciding: None,
            overlay: None,
            modal: None,
            toasts: RingBuffer::new(MAX_TOASTS),
            connection: Connection::Connected,
            presence: Vec::new(),
            now,
            size: (80, 24),
            should_quit: false,
            next_key: 0,
        }
    }

    /// The negotiated capability flags.
    #[must_use]
    pub fn caps(&self) -> Caps {
        self.settings.caps
    }

    /// Which binding table applies to the next key.
    #[must_use]
    pub fn key_context(&self) -> KeyContext {
        if self.modal.is_some() {
            return KeyContext::Modal;
        }
        match (&self.overlay, self.screen) {
            (Some(Overlay::Wizard(_)), _) => KeyContext::Wizard,
            (Some(_), _) => KeyContext::Overlay,
            (None, Screen::Dashboard) if self.dashboard.searching => KeyContext::Search,
            (None, Screen::Dashboard) => KeyContext::Dashboard,
            (None, Screen::Session) => KeyContext::Session,
        }
    }

    /// The view of the open session.
    #[must_use]
    pub fn view(&self) -> Option<&SessionView> {
        self.session.as_ref().map(|s| &s.view)
    }

    /// Id of the open session.
    #[must_use]
    pub fn current_session_id(&self) -> Option<&SessionId> {
        self.session.as_ref().map(|s| &s.view.session.id)
    }

    /// Every pending approval known to this client: those of the open session
    /// (from its event stream) first, then those of other sessions.
    #[must_use]
    pub fn pending_approvals(&self) -> Vec<&ApprovalRequest> {
        let mut all: Vec<&ApprovalRequest> = Vec::new();
        if let Some(view) = self.view() {
            all.extend(view.pending_approvals.iter());
        }
        let current = self.current_session_id();
        for approval in &self.approvals {
            let from_stream = current == Some(&approval.session_id);
            if !from_stream && !all.iter().any(|a| a.id == approval.id) {
                all.push(approval);
            }
        }
        all
    }

    /// A pending approval by id.
    #[must_use]
    pub fn approval(&self, id: &ApprovalId) -> Option<&ApprovalRequest> {
        self.pending_approvals().into_iter().find(|a| &a.id == id)
    }

    /// Number of pending approvals of `session`.
    #[must_use]
    pub fn approvals_for(&self, session: &SessionId) -> usize {
        self.pending_approvals()
            .iter()
            .filter(|a| &a.session_id == session)
            .count()
    }

    /// Mints the next idempotency key of this instance.
    pub(crate) fn mint_key(&mut self) -> String {
        self.next_key += 1;
        format!("{}-{}", self.settings.instance, self.next_key)
    }

    /// Shows a toast (the oldest one is evicted beyond [`MAX_TOASTS`]).
    pub(crate) fn toast(&mut self, level: ToastLevel, text: impl Into<String>) {
        let mut text: String = text.into();
        if text.chars().count() > 300 {
            text = text.chars().take(299).chain(['…']).collect();
        }
        self.toasts.push(Toast {
            level,
            text,
            expires_at: self.now + Duration::seconds(TOAST_TTL_SECS),
        });
    }

    /// True when `approval` may be approved "for the session".
    ///
    /// The protocol's `ApprovalRequest` has no dedicated field for the scopes
    /// a server offers, so the TUI shows the option only when the request
    /// payload summary lists it under `offered_scopes`.
    #[must_use]
    pub fn offers_session_scope(approval: &ApprovalRequest) -> bool {
        approval
            .request_payload_summary
            .as_ref()
            .and_then(|summary| summary.get("offered_scopes"))
            .and_then(|scopes| scopes.as_array())
            .is_some_and(|scopes| scopes.iter().any(|s| s.as_str() == Some("session")))
    }
}
