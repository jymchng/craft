//! UI state: transient presentation and interaction state (PRD 06 §3.1).
//!
//! [`UiState`] is divided into focused sub-states, one per concern, each with
//! an explicit owner (the dispatcher handler or the screen named in its doc).
//! None of it is authoritative: losing it loses a cursor position, never a
//! message. Sub-states live here rather than inside screens so that context
//! is preserved when the user navigates away and back (§10.3).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use chrono::{DateTime, Duration, Utc};
use craft_protocol::dto::ExecutionMode;
use craft_protocol::ids::{ApprovalId, SessionId, TurnId};

use super::ring::RingBuffer;
use crate::actions::TuiAction;
use crate::animation::AnimationState;
use crate::commands::CommandId;
use crate::commands::keybindings::KeyChord;
use crate::components::editor::{Editor, HistoryScope};
use crate::components::transcript::RenderCache;
use crate::navigation::{NavigationState, RouteId};
use crate::state::hub::HubUi;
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
/// Transcript items whose expansion was toggled, remembered per session.
pub const MAX_EXPANDED: usize = 256;
/// Collapsed pastes kept for one draft.
pub const MAX_PASTES: usize = 16;
/// Sessions remembered for "back" after opening a child session.
pub const MAX_SESSION_STACK: usize = 16;
/// Commands remembered as recently used.
pub const MAX_RECENT_COMMANDS: usize = 8;
/// Characters accepted by a one-line text field (search, form fields).
pub const MAX_FIELD_CHARS: usize = 200;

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
///
/// Lifetimes follow the severity: information and success leave after
/// `ttl_secs`, warnings after `warn_secs`, and errors stay until they are
/// dismissed (Esc, or sending the next message). Everything is also kept in
/// the log, which `/status` shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationState {
    /// Toasts currently shown.
    pub toasts: RingBuffer<Notice>,
    /// Everything raised recently, newest last (nothing disappears silently).
    pub log: RingBuffer<Notice>,
    /// Seconds an information or success toast stays visible.
    pub ttl_secs: i64,
    /// Seconds a warning stays visible.
    pub warn_secs: i64,
}

impl Default for NotificationState {
    fn default() -> Self {
        Self {
            toasts: RingBuffer::new(MAX_TOASTS),
            log: RingBuffer::new(MAX_NOTICE_LOG),
            ttl_secs: 4,
            warn_secs: 6,
        }
    }
}

impl NotificationState {
    fn notice(
        level: NoticeLevel,
        text: impl Into<String>,
        now: DateTime<Utc>,
        lifetime: Option<Duration>,
    ) -> Notice {
        let mut text: String = text.into();
        if text.chars().count() > 300 {
            text = text.chars().take(297).collect();
            text.push_str("...");
        }
        Notice {
            level,
            text,
            at: now,
            // Without a lifetime the notice stays until it is dismissed.
            expires_at: lifetime.map_or(DateTime::<Utc>::MAX_UTC, |lifetime| now + lifetime),
        }
    }

    /// How long a toast of `level` stays (`None`: until dismissed).
    #[must_use]
    pub fn lifetime(&self, level: NoticeLevel) -> Option<Duration> {
        match level {
            NoticeLevel::Info | NoticeLevel::Success => {
                Some(Duration::seconds(self.ttl_secs.max(1)))
            }
            NoticeLevel::Warn => Some(Duration::seconds(self.warn_secs.max(self.ttl_secs).max(1))),
            NoticeLevel::Error => None,
        }
    }

    /// Raises a notification: a toast plus a log entry.
    pub fn push(&mut self, level: NoticeLevel, text: impl Into<String>, now: DateTime<Utc>) {
        let notice = Self::notice(level, text, now, self.lifetime(level));
        self.log.push(notice.clone());
        self.toasts.push(notice);
    }

    /// Shows a short-lived hint (for example "press again to leave") for
    /// exactly `lifetime`. Hints are not logged.
    pub fn push_hint(&mut self, text: impl Into<String>, now: DateTime<Utc>, lifetime: Duration) {
        let notice = Self::notice(NoticeLevel::Info, text, now, Some(lifetime));
        self.toasts.push(notice);
    }

    /// Records a notification in the log without showing a toast (repeated
    /// background failures).
    pub fn log_only(&mut self, level: NoticeLevel, text: impl Into<String>, now: DateTime<Utc>) {
        let notice = Self::notice(level, text, now, self.lifetime(level));
        self.log.push(notice);
    }

    /// Drops expired toasts.
    pub fn expire(&mut self, now: DateTime<Utc>) {
        self.toasts.retain(|toast| toast.expires_at > now);
    }

    /// Removes the toasts that stay until dismissed (errors). Returns true
    /// when there was one. They remain in the log.
    pub fn dismiss_errors(&mut self) -> bool {
        let before = self.toasts.len();
        self.toasts
            .retain(|toast| toast.level != NoticeLevel::Error);
        self.toasts.len() != before
    }
}

/// An input waiting to be sent as a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedInput {
    /// Idempotency key used for `turn.start` (stable across retries).
    pub key: String,
    /// The message.
    pub text: String,
    /// Skills activated for the turn (`/<skill-name>`).
    pub skills: Vec<craft_protocol::dto::SkillActivation>,
    /// Sequence of the newest conversation item when the input was queued.
    /// The input goes to the running turn once a tool call finishes after
    /// that; [`QueuedInput::AT_TURN_END`] keeps it for the end of the turn.
    pub mark: u64,
    /// The input as it was typed, when it holds collapsed pastes: the
    /// queue shows this and a take back restores it, placeholders included.
    /// `text` is always what is sent.
    pub typed: Option<TypedDraft>,
}

/// A draft as typed: placeholders in the text, their content beside it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TypedDraft {
    /// The text with `[Pasted text #N +L lines]` placeholders.
    pub text: String,
    /// The collapsed pastes the placeholders stand for, by number.
    pub pastes: Vec<(u32, String)>,
}

impl TypedDraft {
    /// The text with every placeholder replaced by its content.
    #[must_use]
    pub fn expanded(&self) -> String {
        expand_placeholders(&self.text, &self.pastes)
    }
}

impl QueuedInput {
    /// What the queue shows and a take back restores: the input as typed.
    #[must_use]
    pub fn shown(&self) -> &str {
        self.typed.as_ref().map_or(&self.text, |typed| &typed.text)
    }

    /// A [`QueuedInput::mark`] that no tool call can pass: the input waits
    /// for the end of the turn.
    pub const AT_TURN_END: u64 = u64::MAX;
}

/// The parked presentation state of a session that is not open: what comes
/// back when the user returns to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParkedSession {
    /// The session.
    pub session: SessionId,
    /// The composer text.
    pub draft: String,
    /// Composer cursor as `(row, column)`.
    pub cursor: (usize, usize),
    /// Lines scrolled up from the newest content.
    pub scroll: usize,
    /// Transcript line count the scroll offset refers to.
    pub scroll_total: usize,
    /// Collapsed pastes referenced by the draft.
    pub pastes: Vec<(u32, String)>,
    /// Items whose expansion was toggled.
    pub expanded: BTreeSet<String>,
    /// The detailed view was on.
    pub detailed: bool,
}

/// The completion popup above the composer. Owner: the conversation screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompletionUi {
    /// Selected candidate.
    pub selected: usize,
    /// The composer text for which the user closed the popup; it stays
    /// closed until the text changes.
    pub dismissed: Option<String>,
}

/// Reverse history search (Ctrl+R). Owner: the conversation screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HistorySearch {
    /// What is searched for.
    pub query: String,
    /// Matches to skip (each further Ctrl+R goes one match back).
    pub skip: usize,
    /// The draft to restore when the search is cancelled.
    pub saved: String,
    /// Which inputs are searched (Ctrl+S cycles).
    pub scope: HistoryScope,
}

/// A draft put aside with Ctrl+S, with what makes it whole again.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StashedDraft {
    /// The composer text.
    pub text: String,
    /// Cursor as `(row, column)`.
    pub cursor: (usize, usize),
    /// Collapsed pastes the text refers to.
    pub pastes: Vec<(u32, String)>,
}

/// Search in the transcript (Ctrl+F). Owner: the conversation screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TranscriptSearch {
    /// What is searched for (case-insensitive).
    pub query: String,
    /// The current match: block id and line within the block.
    pub hit: Option<(String, usize)>,
    /// Matches found for the query when it was last applied.
    pub matches: usize,
}

/// The approval prompt. Owner: the dispatcher's approval handlers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ApprovalPromptUi {
    /// The approval the selection and comment belong to.
    pub approval: Option<ApprovalId>,
    /// Focused option.
    pub selected: usize,
    /// Optional comment sent with the decision.
    pub comment: String,
    /// The comment field has the focus.
    pub commenting: bool,
    /// Decisions are ignored until then: the prompt appeared while the user
    /// was typing, and a key meant for the message must not decide it.
    pub guarded_until: Option<DateTime<Utc>>,
}

/// Conversation presentation state. Owner: the conversation handlers of the
/// dispatcher.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConversationUi {
    /// The composer model.
    pub composer: Editor,
    /// Inputs typed while a turn was active. They are sent to the running
    /// turn when its tool calls finish, else together when it ends.
    pub queue: VecDeque<QueuedInput>,
    /// The input whose `turn.start` is in flight.
    pub sending: Option<QueuedInput>,
    /// Automatic sending is paused after a failed submission.
    pub queue_paused: bool,
    /// Lines scrolled up from the newest content (0 follows the tail).
    pub scroll: usize,
    /// Transcript line count when `scroll` was last set. New content below a
    /// scrolled-up view grows the total, and the difference keeps the view
    /// where it was.
    pub scroll_total: usize,
    /// Items the session had when the user left the tail (for "N new").
    pub seen_items: u64,
    /// Approvals whose dialog the user dismissed (they stay pending).
    pub dismissed: Vec<ApprovalId>,
    /// Parked state of sessions that are not open, most recent last.
    pub drafts: Vec<ParkedSession>,
    /// The focused transcript item (by block id), if the user is browsing.
    pub focus: Option<String>,
    /// Items whose expansion differs from the default.
    pub expanded: BTreeSet<String>,
    /// Bumped whenever `expanded`, `detailed` or `focus` changes.
    pub view_revision: u64,
    /// Detailed view: every item expanded, hidden items shown.
    pub detailed: bool,
    /// Completion popup.
    pub completion: CompletionUi,
    /// Reverse history search, when active.
    pub search: Option<HistorySearch>,
    /// Large pastes shown as placeholders in the composer, by number.
    pub pastes: Vec<(u32, String)>,
    /// The draft being submitted, as typed, when it holds collapsed pastes.
    /// Set by the submission and taken by the send that follows it, which
    /// keeps it with the input if that is queued.
    pub submitted: Option<TypedDraft>,
    /// Number of the next collapsed paste.
    pub next_paste: u32,
    /// Approval prompt selection and comment.
    pub prompt: ApprovalPromptUi,
    /// Until when a second Ctrl+C leaves the TUI.
    pub quit_armed: Option<DateTime<Utc>>,
    /// Until when a second Esc on an empty composer opens the rewind picker.
    pub rewind_armed: Option<DateTime<Utc>>,
    /// Until when a second Esc clears the draft.
    pub clear_armed: Option<DateTime<Utc>>,
    /// The turn this client interrupted last: the next Up on an empty
    /// composer gives its prompt back (Claude Code's Up after an
    /// interrupt; spec cell E4). Only valid while it is the session's
    /// newest turn.
    pub interrupted: Option<TurnId>,
    /// The prefix key of a two-key binding was pressed: the next key is
    /// looked up in the `composer-prefix` scope.
    pub key_prefix: bool,
    /// Sessions to return to (`/back`) after opening a child session.
    pub session_stack: Vec<SessionId>,
    /// A message to send as soon as a session created by this TUI is open.
    pub pending_initial: Option<String>,
    /// The draft put aside with Ctrl+S (kept across sessions, like the
    /// history).
    pub stash: Option<StashedDraft>,
    /// The `?` shortcuts panel is shown under the composer.
    pub shortcuts: bool,
    /// Search in the transcript, when active.
    pub transcript_search: Option<TranscriptSearch>,
    /// Vim editing state of the composer (`None`: plain editing).
    pub vim: Option<crate::components::vim::Vim>,
}

impl ConversationUi {
    /// Number of inputs not yet accepted by the server.
    #[must_use]
    pub fn unsent(&self) -> usize {
        self.queue.len() + usize::from(self.sending.is_some())
    }

    /// The parked draft of `session`, if any.
    #[must_use]
    pub fn draft_of(&self, session: &SessionId) -> Option<&str> {
        self.drafts
            .iter()
            .find(|parked| &parked.session == session)
            .map(|parked| parked.draft.as_str())
    }

    /// Parks the presentation state of `session` (draft, cursor, scroll,
    /// expansions) and resets the per-session state. The queue is dropped:
    /// it belongs to the session that is being left.
    pub fn park(&mut self, session: &SessionId) {
        let draft = self.composer.text();
        self.drafts.retain(|parked| &parked.session != session);
        let worth_keeping = !draft.trim().is_empty()
            || self.scroll > 0
            || !self.expanded.is_empty()
            || self.detailed;
        if worth_keeping {
            self.drafts.push(ParkedSession {
                session: session.clone(),
                draft,
                cursor: self.composer.cursor(),
                scroll: self.scroll,
                scroll_total: self.scroll_total,
                pastes: std::mem::take(&mut self.pastes),
                expanded: std::mem::take(&mut self.expanded),
                detailed: self.detailed,
            });
            if self.drafts.len() > MAX_DRAFTS {
                self.drafts.remove(0);
            }
        }
        self.composer.clear();
        self.queue.clear();
        self.sending = None;
        self.submitted = None;
        self.interrupted = None;
        self.queue_paused = false;
        self.scroll = 0;
        self.scroll_total = 0;
        self.seen_items = 0;
        self.dismissed.clear();
        self.focus = None;
        self.expanded.clear();
        self.detailed = false;
        self.completion = CompletionUi::default();
        self.search = None;
        self.pastes.clear();
        self.prompt = ApprovalPromptUi::default();
        self.view_revision = self.view_revision.wrapping_add(1);
    }

    /// Restores what was parked for `session`, if anything.
    pub fn unpark(&mut self, session: &SessionId) {
        if let Some(index) = self.drafts.iter().position(|p| &p.session == session) {
            let parked = self.drafts.remove(index);
            self.composer.set_text(&parked.draft);
            self.composer.set_cursor(parked.cursor.0, parked.cursor.1);
            self.scroll = parked.scroll;
            self.scroll_total = parked.scroll_total;
            self.pastes = parked.pastes;
            self.expanded = parked.expanded;
            self.detailed = parked.detailed;
            self.view_revision = self.view_revision.wrapping_add(1);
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

    /// Flips the expansion of a transcript item.
    pub fn toggle_expanded(&mut self, id: &str) {
        if !self.expanded.remove(id) {
            if self.expanded.len() >= MAX_EXPANDED {
                self.expanded.pop_first();
            }
            self.expanded.insert(id.to_owned());
        }
        self.view_revision = self.view_revision.wrapping_add(1);
    }

    /// Puts an input that could not be sent back into the composer: as it
    /// was typed, collapsed pastes included, when that form is known and
    /// its pastes fit; otherwise as plain text. Nothing typed is lost.
    pub fn give_back(&mut self, text: &str, typed: Option<TypedDraft>) {
        match typed {
            Some(typed) if self.pastes.len() + typed.pastes.len() <= MAX_PASTES => {
                self.pastes.extend(typed.pastes);
                self.composer.set_text(&typed.text);
            }
            _ => self.composer.set_text(text),
        }
    }

    /// Replaces the placeholders of collapsed pastes in `text` by their
    /// content.
    #[must_use]
    pub fn expand_pastes(&self, text: &str) -> String {
        expand_placeholders(text, &self.pastes)
    }
}

fn expand_placeholders(text: &str, pastes: &[(u32, String)]) -> String {
    let mut out = text.to_owned();
    for (number, content) in pastes {
        let lines = content.lines().count();
        out = out.replace(&paste_placeholder(*number, lines), content);
    }
    out
}

/// The placeholder shown in the composer for collapsed paste `number`
/// (Claude Code's wording).
#[must_use]
pub fn paste_placeholder(number: u32, lines: usize) -> String {
    format!("[Pasted text #{number} +{lines} lines]")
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
    /// Which sessions are listed.
    pub filter: SessionFilter,
}

/// Which sessions the browser lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionFilter {
    /// Every session, most recent first.
    #[default]
    Recent,
    /// Sessions doing or about to do work.
    Active,
    /// Sessions waiting for an approval or for input.
    Waiting,
    /// Sessions in background or scheduled execution mode.
    Background,
}

impl SessionFilter {
    /// Every filter, in tab order.
    pub const ALL: [Self; 4] = [Self::Recent, Self::Active, Self::Waiting, Self::Background];

    /// Tab label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::Active => "active",
            Self::Waiting => "waiting",
            Self::Background => "background",
        }
    }

    /// The filter `step` tabs further (wrapping).
    #[must_use]
    pub fn cycle(self, step: isize) -> Self {
        let index = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        let len = Self::ALL.len() as isize;
        let next = (index as isize + step).rem_euclid(len);
        Self::ALL[usize::try_from(next).unwrap_or(0)]
    }
}

/// Command palette presentation state. Owner: the palette screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PaletteUi {
    /// What the user typed.
    pub query: String,
    /// Selected row.
    pub selected: usize,
}

/// Which list of the tasks overlay has the focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TasksTab {
    /// Managed processes of the session.
    #[default]
    Processes,
    /// Child agents and their sessions.
    Agents,
}

/// Tasks overlay presentation state. Owner: the tasks screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TasksUi {
    /// Focused list.
    pub tab: TasksTab,
    /// Selected row of the focused list.
    pub selected: usize,
}

/// New-session form presentation state. Owner: the new-session screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewSessionUi {
    /// Focused field.
    pub field: usize,
    /// Session title.
    pub title: String,
    /// Index into the known workspaces plus one (0 is "no workspace").
    pub workspace: usize,
    /// Project id typed by hand (used when no workspace is chosen).
    pub project: String,
    /// Background instead of foreground execution.
    pub background: bool,
    /// First message, sent once the session is open.
    pub message: String,
}

impl NewSessionUi {
    /// The execution mode selected in the form.
    #[must_use]
    pub const fn mode(&self) -> ExecutionMode {
        if self.background {
            ExecutionMode::Background
        } else {
            ExecutionMode::Foreground
        }
    }
}

/// Which page of the information overlay is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InfoTab {
    /// Connection, session and recent notifications.
    #[default]
    Status,
    /// The effective TUI configuration.
    Config,
}

/// Information overlay presentation state. Owner: the info screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InfoUi {
    /// Shown page.
    pub tab: InfoTab,
    /// First visible line.
    pub scroll: usize,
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
    /// The rewind picker (`/rewind`, Esc Esc).
    Rewind(Box<crate::screens::rewind::RewindPicker>),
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
#[allow(clippy::struct_excessive_bools)]
pub struct UiPrefs {
    /// Ring the terminal bell on warnings and errors.
    pub bell: bool,
    /// Seconds between background refreshes of sessions and approvals.
    pub refresh_secs: i64,
    /// Avoid spinners and other animation.
    pub reduced_motion: bool,
    /// Render assistant messages as Markdown.
    pub markdown: bool,
    /// Highlight fenced code blocks.
    pub highlighting: bool,
    /// Show tool output expanded by default.
    pub expand_tools: bool,
    /// Output lines shown for a collapsed tool result.
    pub preview_lines: u16,
    /// Widest text column of the transcript.
    pub measure: u16,
    /// Most rows the composer may take (0: a third of the screen).
    pub composer_rows: u16,
    /// Pastes with more lines than this are collapsed to a placeholder.
    pub paste_lines: u16,
    /// Shift+Enter is reported distinctly by this terminal.
    pub shift_enter: bool,
    /// Seconds between two polls of the agent hub while it is visible.
    pub hub_refresh_secs: i64,
    /// `Left` twice on an empty composer leaves to the agent hub.
    pub left_opens_hub: bool,
    /// The key of the detailed view (Ctrl+O), named in "+N lines (ctrl+o to
    /// expand)" hints; `None` when the user unbound it.
    pub expand_key: Option<KeyChord>,
    /// The host keeps a prompt history store: remembered inputs are handed
    /// to it as effects.
    pub persist_history: bool,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            bell: false,
            refresh_secs: 5,
            reduced_motion: false,
            markdown: true,
            highlighting: true,
            expand_tools: false,
            preview_lines: 3,
            measure: 100,
            composer_rows: 0,
            paste_lines: 8,
            shift_enter: false,
            hub_refresh_secs: 2,
            left_opens_hub: true,
            expand_key: Some(KeyChord::ctrl(crossterm::event::KeyCode::Char('o'))),
            persist_history: false,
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
    /// Command palette.
    pub palette: PaletteUi,
    /// Tasks overlay (processes and child agents).
    pub tasks: TasksUi,
    /// New-session form.
    pub new_session: NewSessionUi,
    /// Status and configuration overlay.
    pub info: InfoUi,
    /// The agent hub.
    pub hub: HubUi,
    /// Model picker, diff, context and usage overlays, `@` listing debounce.
    pub controls: super::controls::ControlsUi,
    /// Permission mode changes, `/permissions` and `/skills`.
    pub permissions: super::permissions::PermissionsUi,
    /// Agent panel focus, tasks dialog, agent detail, the viewed child.
    pub subagents: super::subagents::SubagentsUi,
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
    /// Status-line segments to show, in order (see `layouts::status`).
    pub status_segments: Vec<String>,
    /// Commands run from the palette or as slash commands, most recent first.
    pub recent_commands: Vec<CommandId>,
    /// The effective configuration as `(setting, value)` rows for `/config`.
    pub config_view: Vec<(String, String)>,
    /// The animation clock and mode.
    pub animation: AnimationState,
    /// Render memo (wrapped transcript lines, highlighting results).
    pub render: RenderCache,
    /// Something visible changed since the last frame. Set by the dispatcher,
    /// cleared by the event loop when it draws.
    pub redraw: bool,
}

impl UiState {
    /// Remembers `command` as recently used.
    pub fn note_command(&mut self, command: &CommandId) {
        self.recent_commands.retain(|c| c != command);
        self.recent_commands.insert(0, command.clone());
        self.recent_commands.truncate(MAX_RECENT_COMMANDS);
    }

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
            palette: PaletteUi::default(),
            tasks: TasksUi::default(),
            new_session: NewSessionUi::default(),
            info: InfoUi::default(),
            hub: HubUi::default(),
            controls: super::controls::ControlsUi::default(),
            permissions: super::permissions::PermissionsUi::default(),
            subagents: super::subagents::SubagentsUi::default(),
            status_segments: Vec::new(),
            recent_commands: Vec::new(),
            config_view: Vec::new(),
            animation: AnimationState::default(),
            render: RenderCache::default(),
            redraw: true,
        }
    }
}
