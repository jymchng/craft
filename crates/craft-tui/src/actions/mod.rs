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

use craft_protocol::dto::{ApprovalScope, ExecutionMode};
use craft_protocol::ids::{ApprovalId, MemoryId, SessionId};
use craft_protocol::methods::SessionCreateParams;

use crate::client::{ClientRequest, MemoryDraft, RequestId};
use crate::commands::CommandId;
use crate::commands::keybindings::KeyChord;
use crate::components::editor::HistoryEntry;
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
    /// Enter: accept the completion, toggle the focused transcript item, or
    /// submit the text (as a message, or as a slash command). A trailing
    /// backslash turns it into a line break.
    Submit,
    /// Insert a line break.
    Newline,
    /// Complete the command or path being typed.
    Complete,
    /// Up: move in the completion popup or the transcript focus, else in the
    /// text (history at the first line).
    Up,
    /// Down: the counterpart of [`ComposerAction::Up`].
    Down,
    /// Esc: close the popup, leave history search or the transcript focus,
    /// else interrupt the active turn, else return to the newest content.
    /// Never discards the draft.
    Escape,
    /// Previous input from the history.
    HistoryPrev,
    /// Next input from the history.
    HistoryNext,
    /// Move the newest queued input back into the composer.
    EditQueued,
    /// Drop every queued input.
    ClearQueue,
    /// Send the composer text (or, when it is empty, the oldest queued
    /// input) to the running turn instead of queueing it.
    Steer,
    /// Left: a cursor movement, except on an empty composer where a first
    /// press arms and a second press within the window leaves to the agent
    /// hub (the session keeps running).
    LeaveLeft,
    /// Ctrl+S: put the draft aside, or bring the stashed draft back (with
    /// nothing to stash or restore: the session browser).
    Stash,
    /// Edit the draft in the external editor (`$VISUAL`, `$EDITOR`).
    ExternalEditor,
    /// Show or hide the shortcuts panel (`?` on an empty composer).
    Shortcuts,
}

/// Actions of the approval prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptAction {
    /// A digit: choose option `n` (1-based). For a dangerous request it only
    /// moves the focus; Enter still has to confirm.
    Pick(usize),
    /// Decide what the focused option says.
    Confirm,
    /// Start typing a comment.
    Comment,
    /// Leave the comment field, keeping (`true`) or discarding the text.
    EndComment(bool),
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
    /// A left click at `(column, row)` of the terminal.
    Click(u16, u16),
    /// Put text on the clipboard (`/copy`).
    Copy(String),
    /// Open a file of this machine in the external editor (an instruction
    /// file the user owns, from `/memory`). The absolute path as the server
    /// reported it; the event loop checks it exists here.
    OpenFile(String),
    /// A presentation command defined by the current screen (by name), such
    /// as `"search"`, `"follow"` or `"filter"`.
    Screen(String),
    /// Composer actions.
    Composer(ComposerAction),
    /// Approval prompt actions.
    Prompt(PromptAction),
    /// Run a command by id (the palette). A command that needs arguments is
    /// put into the composer instead.
    RunCommand(CommandId),
    /// Ctrl+C: clear the draft; with an empty draft, ask before leaving.
    ClearOrQuit,
    /// Close the dialog.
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
    /// Open a session (snapshot + subscription), replacing the open one.
    OpenSession(SessionId),
    /// Open a child session, remembering the open one for [`Self::Back`].
    OpenChild(SessionId),
    /// Return to the session a child session was opened from.
    Back,
    /// Load the processes and the session tree of the open session.
    LoadTasks,
    /// Load the workspaces (names for the header, choices for the form).
    LoadWorkspaces,
    /// Drop the open session's subscription and local view.
    CloseSession,
    /// Reload the open session from a fresh snapshot.
    ReloadSession,
    /// Load one page of older conversation history.
    LoadHistory,
    /// Cancel the newest cancellable pending request.
    CancelPending,
    /// Repeat the last failed request.
    RetryLast,
    /// Poll what the agent hub shows (session list, then the approvals of
    /// waiting sessions; the peeked transcript when it changed).
    HubPoll,
    /// Detach from the open session (it keeps running), park its draft and
    /// show the agent hub.
    LeaveToHub,
    /// Load what the hub's peek panel shows about a session.
    PeekSession(SessionId),
    /// Load the model catalog (`model.list`).
    LoadModels,
    /// Refresh the context accounting of the open session
    /// (`session.context`).
    LoadContext,
    /// Refresh the usage totals of the open session (`session.usage`).
    LoadUsage,
    /// Load the workspace status and diff of the open session.
    LoadWorkspaceDiff,
    /// Load the diff of one file that the whole-tree diff left out.
    LoadFileDiff(String),
    /// Resolve the instruction files of the open session
    /// (`instructions.resolve`).
    LoadInstructions,
    /// List the memories the open session reaches (`memory.list`).
    LoadMemories,
    /// Load one memory with its history (`memory.get`, `memory.revisions`).
    LoadMemory {
        /// The entry.
        memory_id: MemoryId,
        /// A past revision (`None`: the current one).
        revision: Option<u32>,
    },
    /// Ask the memory change feed for news (`memory.changes`).
    PollMemory,
}

/// A model change for `session.set_model`. Patch semantics: `None` leaves
/// a field as it is, `Some(None)` clears the override.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelChange {
    /// Provider.
    pub provider: Option<Option<String>>,
    /// Model.
    pub model: Option<Option<String>>,
    /// Reasoning effort.
    pub effort: Option<Option<String>>,
}

impl ModelChange {
    /// Nothing would change.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.provider.is_none() && self.model.is_none() && self.effort.is_none()
    }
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
    /// Open the rewind picker for the open session.
    OpenRewind,
    /// `session.rewind` of the open session, to before `to_turn_id`.
    Rewind {
        /// The picked turn.
        to_turn_id: craft_protocol::ids::TurnId,
        /// What to restore.
        mode: craft_protocol::methods::RewindMode,
        /// Overwrite files changed outside Craft.
        force: bool,
    },
    /// Fork the open session.
    Fork {
        /// Title of the fork.
        title: Option<String>,
    },
    /// Change the execution mode of the open session.
    SetMode(ExecutionMode),
    /// Give the open session a new title.
    Rename(String),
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
        /// How far the approval reaches (only scopes the request offers).
        scope: ApprovalScope,
        /// Optional comment for the audit trail.
        comment: Option<String>,
    },
    /// Reject an approval request.
    Reject {
        /// The approval.
        approval_id: ApprovalId,
        /// Optional comment for the audit trail.
        comment: Option<String>,
    },
    /// Start a new background session with `text` as its first turn (the
    /// hub's dispatch input). A line starting with `/` runs that command.
    Dispatch(String),
    /// Rename any session from the agent hub (`session.update`, guarded by
    /// its revision). [`AppCommand::Rename`] renames the open session.
    RenameSession {
        /// The session.
        session_id: SessionId,
        /// The new title.
        title: String,
    },
    /// Interrupt the active turn of any session (the session and its
    /// runtime stay).
    Stop(SessionId),
    /// Change the model of the open session (from the next turn).
    SetModel(ModelChange),
    /// Summarise older conversation of the open session, with optional
    /// guidance for the summary.
    Compact(Option<String>),
    /// Save a new memory through the open session (`/remember`).
    SaveMemory(Box<MemoryDraft>),
    /// Change a memory's description or body (`memory.update`), guarded by
    /// the revision the change was made against.
    UpdateMemory {
        /// The entry.
        memory_id: MemoryId,
        /// Precondition.
        expected_revision: u32,
        /// New description.
        description: Option<String>,
        /// New body.
        body: Option<String>,
    },
    /// Delete a memory (a tombstone; restorable).
    DeleteMemory {
        /// The entry.
        memory_id: MemoryId,
        /// Precondition.
        expected_revision: u32,
    },
    /// Make an older revision of a memory current again.
    RestoreMemory {
        /// The entry.
        memory_id: MemoryId,
        /// The revision to copy.
        from_revision: u32,
        /// Precondition.
        expected_revision: u32,
    },
    /// Edit a memory's body in the external editor; the result is sent with
    /// `memory.update`.
    EditMemory(MemoryId),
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

/// A memory body handed to the external editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEdit {
    /// The entry.
    pub memory_id: MemoryId,
    /// Its name (for messages).
    pub name: String,
    /// The revision the body is from (the update's precondition).
    pub revision: u32,
    /// The body.
    pub body: String,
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
    /// Hand the terminal to the user's editor (`$VISUAL`, `$EDITOR`) to edit
    /// this text; the result comes back as [`InputEvent::Edited`](crate::events::InputEvent::Edited).
    ExternalEditor(String),
    /// Hand the terminal to the user's editor to edit a memory body; the
    /// result comes back as
    /// [`InputEvent::MemoryEdited`](crate::events::InputEvent::MemoryEdited).
    EditMemory(MemoryEdit),
    /// Hand the terminal to the user's editor on a file of this machine; the
    /// outcome comes back as
    /// [`InputEvent::FileEdited`](crate::events::InputEvent::FileEdited).
    OpenFile(String),
    /// Put the text on the system clipboard (OSC 52).
    Clipboard(String),
    /// Give a remembered input to the host's prompt history store.
    RememberPrompt(HistoryEntry),
}
