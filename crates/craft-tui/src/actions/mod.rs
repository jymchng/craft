//! Typed actions (PRD 06 §4).
//!
//! A [`TuiAction`] is an *intent*: "navigate there", "send this message",
//! "approve that request". Components, screens, commands and extensions only
//! ever *emit* actions; the central [dispatcher](crate::dispatch) is the one
//! place that turns them into state transitions and [`Effect`]s. Nothing but
//! the dispatcher's effects ever reaches the client.
//!
//! Actions are classified by [`ActionCategory`] (§4.3). The category is what
//! authorization is decided on: an extension, for example, may emit
//! navigation and presentation actions freely but application commands only
//! when it was granted that capability.

use craft_protocol::dto::ExecutionMode;
use craft_protocol::ids::{ApprovalId, ProcessId, SessionId};
use craft_protocol::methods::SessionCreateParams;

use crate::client::{ClientRequest, DebugQuery, ProcessOp, RequestId};
use crate::commands::keybindings::KeyChord;
use crate::navigation::RouteId;
use crate::state::NoticeLevel;
use crate::themes::ThemeId;

/// The classes of actions (§4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionCategory {
    /// Moving between screens.
    Navigation,
    /// Pure presentation changes (selection, scrolling, overlays, theme).
    Presentation,
    /// Reads and subscriptions issued to the client.
    ClientRequest,
    /// Commands delegated to the Craft application (they change server state).
    ApplicationCommand,
    /// Actions addressed to an extension.
    Extension,
    /// Process-level actions (quit, bell).
    System,
}

/// Where to navigate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavTarget {
    /// The route.
    pub route: RouteId,
    /// Session to open on the way (routes that require a session context).
    pub session: Option<SessionId>,
}

impl NavTarget {
    /// A route without a session change.
    #[must_use]
    pub fn route(route: &str) -> Self {
        Self {
            route: RouteId::from(route),
            session: None,
        }
    }

    /// A route with the session it should show.
    #[must_use]
    pub fn session(route: &str, session: SessionId) -> Self {
        Self {
            route: RouteId::from(route),
            session: Some(session),
        }
    }
}

/// Navigation actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavAction {
    /// Go to a route (guards are checked by the dispatcher).
    To(NavTarget),
    /// Go back along the back stack.
    Back,
}

/// Actions of the message composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerAction {
    /// Submit the text (as a message, or as a slash command).
    Submit,
    /// Insert a line break (a single-line slash command is executed instead).
    Newline,
    /// Complete the slash command being typed.
    Complete,
    /// Previous input from the history.
    HistoryPrev,
    /// Next input from the history.
    HistoryNext,
    /// Move the newest queued input back into the composer.
    EditQueued,
    /// Drop every queued input.
    ClearQueue,
    /// Send the composer text to the running turn instead of queueing it.
    Steer,
}

/// Presentation actions. Generic ones (`Move`, `Activate`, ...) are routed to
/// the focused layer: the command palette, then the dialog, then the current
/// screen.
#[derive(Debug, Clone, PartialEq)]
pub enum UiAction {
    /// Move the selection (or scroll) by rows; negative is up.
    Move(isize),
    /// Move by pages; negative is up.
    Page(isize),
    /// Jump to the first row / oldest content.
    First,
    /// Jump to the last row / newest content.
    Last,
    /// Activate the selection (Enter).
    Activate,
    /// Cancel: close the overlay, clear the input, or go back.
    Cancel,
    /// Next tab or filter.
    NextTab,
    /// Previous tab or filter.
    PrevTab,
    /// A key that no binding claimed; text for the focused input.
    Input(KeyChord),
    /// Pasted text for the focused input.
    Paste(String),
    /// A presentation command defined by the current screen (by name), such
    /// as `"search"`, `"follow"` or `"filter"`.
    Screen(String),
    /// Composer actions.
    Composer(ComposerAction),
    /// Open the command palette.
    OpenPalette,
    /// Close the palette or dialog.
    CloseOverlay,
    /// Ask for confirmation before dispatching `action`.
    Confirm {
        /// Dialog title.
        title: String,
        /// What will happen.
        message: String,
        /// The action to dispatch on "yes".
        action: Box<TuiAction>,
    },
    /// Answer the confirmation dialog with "yes".
    ConfirmYes,
    /// Show the approval dialog for an approval.
    ShowApproval(ApprovalId),
    /// Show a toast.
    Notify {
        /// Severity.
        level: NoticeLevel,
        /// Message.
        text: String,
    },
    /// Switch to a theme.
    SetTheme(ThemeId),
    /// Switch to the next registered theme.
    CycleTheme,
}

/// Client request actions: reads and subscriptions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientAction {
    /// Reload the session list and the pending approvals.
    Refresh,
    /// Load projects, workspaces and models.
    LoadCatalog,
    /// Open a session (snapshot + subscription), replacing the open one.
    OpenSession(SessionId),
    /// Drop the open session's subscription and local view.
    CloseSession,
    /// Reload the open session from a fresh snapshot.
    ReloadSession,
    /// Load one page of older conversation history.
    LoadHistory,
    /// Load the agent hierarchy of a session (default: the open one).
    LoadTree(Option<SessionId>),
    /// Load the processes of the open session.
    LoadProcesses,
    /// Load new output of a process.
    LoadProcessLogs(ProcessId),
    /// Inspect the runtime of the open session.
    InspectRuntime,
    /// Load the artifacts of the open session.
    LoadArtifacts,
    /// Load the executions of the open session.
    LoadExecutions,
    /// Run a debugging query on the open session.
    LoadDebug(DebugQuery),
    /// Cancel the newest cancellable pending request.
    CancelPending,
    /// Repeat the last failed request.
    RetryLast,
}

/// Application command actions: they ask Craft to change something. The
/// dispatcher only checks UI-level preconditions; authorization and business
/// rules stay on the server.
#[derive(Debug, Clone, PartialEq)]
pub enum AppCommand {
    /// Send a message to the open session (queued locally while a turn runs).
    SendMessage(String),
    /// Send guidance to the running turn.
    Steer(String),
    /// Interrupt the active turn.
    Interrupt,
    /// Cancel the active and queued turns.
    CancelTurns,
    /// Resume the session.
    Resume,
    /// Archive a session.
    Archive(SessionId),
    /// Fork the open session.
    Fork {
        /// Title of the fork.
        title: Option<String>,
    },
    /// Change the execution mode of the open session.
    SetMode(ExecutionMode),
    /// Attach this client to the open session.
    Attach,
    /// Detach from the open session and close it locally.
    Detach,
    /// Create a session.
    CreateSession(Box<SessionCreateParams>),
    /// Approve an approval request.
    Approve {
        /// The approval.
        approval_id: ApprovalId,
        /// Approve for the rest of the session instead of once.
        for_session: bool,
    },
    /// Reject an approval request.
    Reject {
        /// The approval.
        approval_id: ApprovalId,
    },
    /// Control a process.
    Process {
        /// The process.
        process_id: ProcessId,
        /// The operation.
        op: ProcessOp,
    },
}

/// An action addressed to an extension's own handler.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtensionAction {
    /// Extension id.
    pub extension: String,
    /// Action name, defined by the extension.
    pub name: String,
    /// Payload, defined by the extension.
    pub payload: serde_json::Value,
}

/// Process-level actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemAction {
    /// Leave the TUI (asks first when inputs are still queued locally).
    Quit,
    /// Leave without asking.
    ForceQuit,
    /// Ring the terminal bell.
    Bell,
}

/// Every intent the dispatcher understands.
#[derive(Debug, Clone, PartialEq)]
pub enum TuiAction {
    /// Navigation actions.
    Navigation(NavAction),
    /// Presentation actions.
    Ui(UiAction),
    /// Client request actions.
    Client(ClientAction),
    /// Application command actions.
    App(AppCommand),
    /// Extension actions.
    Extension(ExtensionAction),
    /// System actions.
    System(SystemAction),
}

impl TuiAction {
    /// The category of the action (§4.3).
    #[must_use]
    pub const fn category(&self) -> ActionCategory {
        match self {
            Self::Navigation(_) => ActionCategory::Navigation,
            Self::Ui(_) => ActionCategory::Presentation,
            Self::Client(_) => ActionCategory::ClientRequest,
            Self::App(_) => ActionCategory::ApplicationCommand,
            Self::Extension(_) => ActionCategory::Extension,
            Self::System(_) => ActionCategory::System,
        }
    }

    /// Navigate to a route.
    #[must_use]
    pub fn navigate(route: &str) -> Self {
        Self::Navigation(NavAction::To(NavTarget::route(route)))
    }

    /// Navigate to a route showing `session`.
    #[must_use]
    pub fn open_session(route: &str, session: SessionId) -> Self {
        Self::Navigation(NavAction::To(NavTarget::session(route, session)))
    }

    /// Show a toast.
    #[must_use]
    pub fn notify(level: NoticeLevel, text: impl Into<String>) -> Self {
        Self::Ui(UiAction::Notify {
            level,
            text: text.into(),
        })
    }

    /// A screen-defined presentation command.
    #[must_use]
    pub fn screen(name: &str) -> Self {
        Self::Ui(UiAction::Screen(name.to_owned()))
    }

    /// Ask for confirmation before dispatching `action`.
    #[must_use]
    pub fn confirm(title: &str, message: impl Into<String>, action: Self) -> Self {
        Self::Ui(UiAction::Confirm {
            title: title.to_owned(),
            message: message.into(),
            action: Box::new(action),
        })
    }
}

impl From<NavAction> for TuiAction {
    fn from(action: NavAction) -> Self {
        Self::Navigation(action)
    }
}

impl From<UiAction> for TuiAction {
    fn from(action: UiAction) -> Self {
        Self::Ui(action)
    }
}

impl From<ClientAction> for TuiAction {
    fn from(action: ClientAction) -> Self {
        Self::Client(action)
    }
}

impl From<AppCommand> for TuiAction {
    fn from(action: AppCommand) -> Self {
        Self::App(action)
    }
}

impl From<SystemAction> for TuiAction {
    fn from(action: SystemAction) -> Self {
        Self::System(action)
    }
}

/// What the dispatcher asks the outside world to do. Effects are executed by
/// the event loop: requests go to the client runner, the rest is local.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Execute a client request asynchronously; the answer comes back as a
    /// background event with the same id.
    Request {
        /// Correlation id.
        id: RequestId,
        /// What to do.
        request: ClientRequest,
    },
    /// Abort a pending request (the SDK sends `$/cancelRequest`).
    Cancel(RequestId),
    /// Drop the event subscription of a session.
    Unsubscribe(SessionId),
    /// Ring the terminal bell.
    Bell,
    /// Leave the event loop.
    Quit,
}
