//! UI state: transient presentation and interaction state (PRD 06 §3.1).
//!
//! [`UiState`] is divided into focused sub-states, one per concern, each with
//! an explicit owner (the dispatcher handler or the screen named in its doc).
//! None of it is authoritative: losing it loses a cursor position, never a
//! message. Sub-states live here rather than inside screens so that context
//! is preserved when the user navigates away and back (§10.3).

use std::collections::{BTreeMap, VecDeque};

use chrono::{DateTime, Duration, Utc};
use craft_protocol::ids::{ApprovalId, SessionId};

use super::ring::RingBuffer;
use crate::actions::TuiAction;
use crate::components::editor::Editor;
use crate::navigation::{NavigationState, RouteId};
use crate::terminal::TerminalCapabilities;
use crate::themes::ThemeId;

/// Toasts visible at once.
pub const MAX_TOASTS: usize = 4;
/// Notifications kept in the log.
pub const MAX_NOTICE_LOG: usize = 200;
/// Inputs that may wait in the local queue.
pub const MAX_QUEUED_INPUTS: usize = 32;
/// Composer drafts remembered for sessions that are not open.
pub const MAX_DRAFTS: usize = 16;
/// Dismissed approval dialogs remembered.
pub const MAX_DISMISSED: usize = 64;

/// Severity of a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoticeLevel {
    /// Neutral information.
    Info,
    /// Something finished well.
    Success,
    /// Attention needed.
    Warn,
    /// Something failed.
    Error,
}

impl NoticeLevel {
    /// Textual label (status never depends on colour alone).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Success => "ok",
            Self::Warn => "warning",
            Self::Error => "error",
        }
    }
}

/// A transient, non-blocking notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Severity.
    pub level: NoticeLevel,
    /// Message.
    pub text: String,
    /// When it was raised.
    pub at: DateTime<Utc>,
    /// When the toast disappears.
    pub expires_at: DateTime<Utc>,
}

/// Notifications. Owner: the dispatcher (`UiAction::Notify`, timer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationState {
    /// Toasts currently shown.
    pub toasts: RingBuffer<Notice>,
    /// Everything raised recently, newest last (nothing disappears silently).
    pub log: RingBuffer<Notice>,
    /// Seconds a toast stays visible.
    pub ttl_secs: i64,
}

impl Default for NotificationState {
    fn default() -> Self {
        Self {
            toasts: RingBuffer::new(MAX_TOASTS),
            log: RingBuffer::new(MAX_NOTICE_LOG),
            ttl_secs: 6,
        }
    }
}

impl NotificationState {
    fn notice(&self, level: NoticeLevel, text: impl Into<String>, now: DateTime<Utc>) -> Notice {
        let mut text: String = text.into();
        if text.chars().count() > 300 {
            text = text.chars().take(297).collect();
            text.push_str("...");
        }
        Notice {
            level,
            text,
            at: now,
            expires_at: now + Duration::seconds(self.ttl_secs.max(1)),
        }
    }

    /// Raises a notification: a toast plus a log entry.
    pub fn push(&mut self, level: NoticeLevel, text: impl Into<String>, now: DateTime<Utc>) {
        let notice = self.notice(level, text, now);
        self.log.push(notice.clone());
        self.toasts.push(notice);
    }

    /// Records a notification in the log without showing a toast (repeated
    /// background failures).
    pub fn log_only(&mut self, level: NoticeLevel, text: impl Into<String>, now: DateTime<Utc>) {
        let notice = self.notice(level, text, now);
        self.log.push(notice);
    }

    /// Drops expired toasts.
    pub fn expire(&mut self, now: DateTime<Utc>) {
        self.toasts.retain(|toast| toast.expires_at > now);
    }
}

/// An input waiting to be sent as a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedInput {
    /// Idempotency key used for `turn.start` (stable across retries).
    pub key: String,
    /// The message.
    pub text: String,
}

/// Conversation presentation state. Owner: the conversation handlers of the
/// dispatcher.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConversationUi {
    /// The composer model.
    pub composer: Editor,
    /// Inputs typed while a turn was active, sent one by one afterwards.
    pub queue: VecDeque<QueuedInput>,
    /// The input whose `turn.start` is in flight.
    pub sending: Option<QueuedInput>,
    /// Automatic sending is paused after a failed submission.
    pub queue_paused: bool,
    /// Lines scrolled up from the newest content (0 follows the tail).
    pub scroll: usize,
    /// Approvals whose dialog the user dismissed (they stay pending).
    pub dismissed: Vec<ApprovalId>,
    /// Composer drafts of sessions that are not open, most recent last.
    pub drafts: Vec<(SessionId, String)>,
}

impl ConversationUi {
    /// Number of inputs not yet accepted by the server.
    #[must_use]
    pub fn unsent(&self) -> usize {
        self.queue.len() + usize::from(self.sending.is_some())
    }

    /// Stores the composer text as the draft of `session` and resets the
    /// per-session state (queue, scroll).
    pub fn park(&mut self, session: &SessionId) {
        let draft = self.composer.text();
        self.drafts.retain(|(id, _)| id != session);
        if !draft.trim().is_empty() {
            self.drafts.push((session.clone(), draft));
            if self.drafts.len() > MAX_DRAFTS {
                self.drafts.remove(0);
            }
        }
        self.composer.clear();
        self.queue.clear();
        self.sending = None;
        self.queue_paused = false;
        self.scroll = 0;
        self.dismissed.clear();
    }

    /// Restores the draft of `session` into the composer, if one was parked.
    pub fn unpark(&mut self, session: &SessionId) {
        if let Some(index) = self.drafts.iter().position(|(id, _)| id == session) {
            let (_, draft) = self.drafts.remove(index);
            self.composer.set_text(&draft);
        }
    }

    /// Remembers that the dialog of `approval` was dismissed.
    pub fn dismiss(&mut self, approval: ApprovalId) {
        if !self.dismissed.contains(&approval) {
            self.dismissed.push(approval);
            if self.dismissed.len() > MAX_DISMISSED {
                self.dismissed.remove(0);
            }
        }
    }
}

/// Session browser presentation state. Owner: the sessions screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionBrowserUi {
    /// Selected row among the visible sessions.
    pub selected: usize,
    /// Search text (title, id, tags).
    pub search: String,
    /// The search field has the focus.
    pub searching: bool,
}

/// A generic "selected row plus scroll offset" state for simple list screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ListUi {
    /// Selected row.
    pub selected: usize,
    /// First visible row or line.
    pub scroll: usize,
}

/// A dialog on top of everything else.
#[derive(Debug, Clone, PartialEq)]
pub enum Dialog {
    /// Yes/no confirmation; "yes" dispatches the stored action.
    Confirm {
        /// Dialog title.
        title: String,
        /// What will happen.
        message: String,
        /// The action to dispatch on confirmation.
        action: Box<TuiAction>,
    },
    /// Decide an approval. The safe default is "do nothing".
    Approval(ApprovalId),
}

/// Overlays. Owner: the dispatcher's presentation handler.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OverlayState {
    /// The dialog currently shown.
    pub dialog: Option<Dialog>,
}

/// Terminal facts the UI adapts to. Owner: terminal events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalUi {
    /// Size in `(columns, rows)`.
    pub size: (u16, u16),
    /// What the terminal supports.
    pub capabilities: TerminalCapabilities,
    /// The terminal window has the focus.
    pub focused: bool,
}

impl Default for TerminalUi {
    fn default() -> Self {
        Self {
            size: (80, 24),
            capabilities: TerminalCapabilities::default(),
            focused: true,
        }
    }
}

/// User preferences that affect presentation. Owner: configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiPrefs {
    /// Ring the terminal bell on warnings and errors.
    pub bell: bool,
    /// Seconds between background refreshes of sessions and approvals.
    pub refresh_secs: i64,
    /// Avoid spinners and other animation.
    pub reduced_motion: bool,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            bell: false,
            refresh_secs: 5,
            reduced_motion: false,
        }
    }
}

/// The UI state.
#[derive(Debug, Clone, PartialEq)]
pub struct UiState {
    /// Current route, back stack, recent destinations.
    pub navigation: NavigationState,
    /// Conversation and composer.
    pub conversation: ConversationUi,
    /// Session browser.
    pub sessions: SessionBrowserUi,
    /// Pending approvals list.
    pub approvals: ListUi,
    /// Help screen.
    pub help: ListUi,
    /// Dialogs.
    pub overlays: OverlayState,
    /// Toasts and the notification log.
    pub notifications: NotificationState,
    /// Active theme.
    pub theme: ThemeId,
    /// Terminal size and capabilities.
    pub terminal: TerminalUi,
    /// Preferences.
    pub prefs: UiPrefs,
    /// When sessions and approvals were last refreshed.
    pub last_refresh: Option<DateTime<Utc>>,
    /// Private presentation state of extensions, keyed by extension id. An
    /// extension only ever sees its own entry.
    pub extensions: BTreeMap<String, serde_json::Value>,
    /// Extensions disabled after a failure.
    pub failed_extensions: Vec<String>,
}

impl UiState {
    /// Fresh UI state showing `route`.
    #[must_use]
    pub fn new(route: RouteId) -> Self {
        Self {
            navigation: NavigationState::new(route),
            conversation: ConversationUi::default(),
            sessions: SessionBrowserUi::default(),
            approvals: ListUi::default(),
            help: ListUi::default(),
            overlays: OverlayState::default(),
            notifications: NotificationState::default(),
            theme: ThemeId::DARK.into(),
            terminal: TerminalUi::default(),
            prefs: UiPrefs::default(),
            last_refresh: None,
            extensions: BTreeMap::new(),
            failed_extensions: Vec::new(),
        }
    }
}
