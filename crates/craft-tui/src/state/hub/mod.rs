//! The agent hub: UI state and the pure projection of sessions into groups
//! (`docs/tui/agent-hub-research.md` §10).
//!
//! The hub is a board of every session this principal can see. Nothing here
//! is authoritative: groups are *derived* from facts that the server reports
//! ([`rows`]):
//!
//! * the execution state (`Session::status`),
//! * the principal's attention (`Session::attention`: `needs_input`,
//!   `needs_approval`, `failed`, `completed_unseen`; computed by the daemon,
//!   identical in every client of the principal),
//! * the pending decisions (pending approvals, `permission.list` across
//!   sessions),
//! * attachments (`Session::attached_clients`, shown as a badge, never a
//!   state),
//!
//! plus the principal's hub preferences (pins, manual order, folded groups;
//! `hub.preferences.*`, see [`feed`]). Against a server without the hub
//! store the hub falls back to client-local "seen" markers
//! (`HubUi::seen`) and preferences that last for this process only.
//!
//! Owner: the hub screen (selection, input, peek, filter, rename, local
//! preference edits) and the dispatcher's hub handlers (feed, preferences,
//! seen markers, the `←` flow).

pub mod feed;
#[cfg(test)]
mod feed_tests;
mod rows;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use craft_protocol::dto::{SessionTreeNode, TranscriptEntry};
use craft_protocol::ids::{ProjectId, SessionId, WorkspaceId};

pub use feed::{FeedMode, HubFeed, HubPrefs, PrefEdit};
pub use rows::{
    AgeLabel, HubCounts, HubLine, HubRow, MAX_ANIMATED_ROWS, age_label, animated_rows,
    attention_count, counts, format_age, group_of, is_fresh, plan, rows, rows_of, selected_line,
    under_path, visible_window,
};

use crate::components::editor::Editor;

/// Sessions whose peek data is kept.
pub const MAX_PEEK_ENTRIES: usize = 8;
/// Pinned sessions remembered (the daemon's bound).
pub const MAX_PINS: usize = feed::MAX_PINNED;
/// Sessions with a "seen" marker remembered.
pub const MAX_SEEN: usize = 2_000;
/// Waiting sessions whose approvals are listed per poll against a server
/// without the cross-session `permission.list` (legacy polling only).
pub const MAX_APPROVAL_LISTS: usize = 32;
/// Shortest dispatch text accepted (shorter input is kept with a hint).
pub const MIN_DISPATCH_CHARS: usize = 3;
/// How long the first `Left` on an empty composer waits for the second one
/// (research §2: the reference interface's window).
pub const LEFT_WINDOW_MS: i64 = 3_000;
/// How long the first stop press waits for the second (archive) press.
pub const STOP_WINDOW_MS: i64 = 2_000;
/// Longest wait between two polls after repeated failures.
pub const MAX_POLL_BACKOFF_SECS: i64 = 30;
/// Poll interval while the terminal window is not focused.
pub const UNFOCUSED_POLL_SECS: i64 = 10;

/// The groups of the hub, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HubGroup {
    /// Sessions the user pinned, whatever their state.
    Pinned,
    /// Waiting for a decision or an answer, or failed/interrupted and not
    /// yet seen by this client.
    NeedsYou,
    /// Doing or about to do work.
    Running,
    /// Failed and already seen.
    Failed,
    /// Ready for a next prompt.
    Idle,
}

impl HubGroup {
    /// Every group, in display order.
    pub const ALL: [Self; 5] = [
        Self::Pinned,
        Self::NeedsYou,
        Self::Running,
        Self::Failed,
        Self::Idle,
    ];

    /// Header text.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Pinned => "Pinned",
            Self::NeedsYou => "Needs you",
            Self::Running => "Running",
            Self::Failed => "Failed",
            Self::Idle => "Idle",
        }
    }

    /// Lower-case word used in counts and filters.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Pinned => "pinned",
            Self::NeedsYou => "need you",
            Self::Running => "running",
            Self::Failed => "failed",
            Self::Idle => "idle",
        }
    }

    /// Stable key of the group in the principal's preferences
    /// (`collapsed_groups`).
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Pinned => "pinned",
            Self::NeedsYou => "needs_you",
            Self::Running => "running",
            Self::Failed => "failed",
            Self::Idle => "idle",
        }
    }

    /// One-line description shown under the header in the empty state.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Pinned => "Sessions you pinned stay on top",
            Self::NeedsYou => "Sessions waiting for an approval or an answer land here",
            Self::Running => "Sessions at work keep running when no client is attached",
            Self::Failed => "Failed sessions you have already looked at",
            Self::Idle => "Finished sessions wait here for a next prompt",
        }
    }
}

/// How the hub was reached: it decides what `Esc` at its root does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HubOrigin {
    /// `craft agents` (or a restored route): `Esc` leaves the TUI.
    #[default]
    Direct,
    /// `←` from a conversation: `Esc` returns to it.
    Conversation,
}

/// What a line of the hub list is, as a stable identity for the selection
/// (the selection follows a row when it moves between groups).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HubKey {
    /// A group header.
    Header(HubGroup),
    /// A session row.
    Row(SessionId),
    /// The `… N more` row of a folded group.
    More,
}

/// What the peek panel shows about one session, from the server.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HubPeekData {
    /// The session.
    pub session_id: Option<SessionId>,
    /// The most recent transcript entries (`transcript.get latest`).
    pub entries: Vec<TranscriptEntry>,
    /// `Session::last_event_sequence` the entries were fetched at.
    pub fetched_at_sequence: Option<u64>,
    /// The session with its child sessions (`session.tree`).
    pub tree: Option<SessionTreeNode>,
    /// The transcript could not be read (reason).
    pub unavailable: Option<String>,
}

/// Presentation and client-local state of the hub.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct HubUi {
    /// The dispatch input (has the focus when the hub opens).
    pub input: Editor,
    /// Selected line, by identity.
    pub selected: Option<HubKey>,
    /// Filter text (client-side over the loaded rows).
    pub filter: String,
    /// The filter field has the focus.
    pub filtering: bool,
    /// The peek panel is open.
    pub peek: bool,
    /// The principal's preferences: pins, manual order, folded groups.
    pub prefs: HubPrefs,
    /// The daemon-wide feed: mode and cursor.
    pub feed: HubFeed,
    /// Only sessions whose workspace directory is this path or below it
    /// (`craft agents --workspace`; the feed's `workspace_path_prefix`).
    pub workspace_prefix: Option<String>,
    /// The hub was shown at least once (the terminal title follows it from
    /// then on).
    pub shown: bool,
    /// The session the user left with `←` (marked `came from`).
    pub came_from: Option<SessionId>,
    /// How the hub was reached.
    pub origin: HubOrigin,
    /// A first stop press on this session waits for the second one until then.
    pub stop_armed: Option<(SessionId, DateTime<Utc>)>,
    /// The title being edited in place.
    pub rename: Option<(SessionId, String)>,
    /// Parents whose child sessions are listed under them.
    pub expanded: BTreeSet<SessionId>,
    /// The idle group is shown in full (scrolling) instead of folded.
    pub idle_unfolded: bool,
    /// When the hub last polled.
    pub last_poll: Option<DateTime<Utc>>,
    /// Consecutive failed polls (back-off).
    pub poll_failures: u32,
    /// Last event sequence this client has seen, per session (client-local;
    /// only used when the server reports no attention).
    pub seen: BTreeMap<SessionId, u64>,
    /// The first session list was used as the "seen" baseline.
    pub baseline: bool,
    /// Sessions dispatched from the hub whose first turn is on its way.
    pub starting: BTreeSet<SessionId>,
    /// A first `Left` on an empty composer waits for the second until then.
    pub left_armed: Option<DateTime<Utc>>,
    /// Workspace of dispatched sessions (the one the hub was reached from).
    pub workspace: Option<WorkspaceId>,
    /// Project of dispatched sessions.
    pub project: Option<ProjectId>,
}

impl Default for HubUi {
    fn default() -> Self {
        Self {
            input: Editor::default(),
            selected: None,
            filter: String::new(),
            filtering: false,
            peek: false,
            prefs: HubPrefs::default(),
            feed: HubFeed::default(),
            workspace_prefix: None,
            shown: false,
            came_from: None,
            origin: HubOrigin::Direct,
            stop_armed: None,
            rename: None,
            expanded: BTreeSet::new(),
            idle_unfolded: false,
            last_poll: None,
            poll_failures: 0,
            seen: BTreeMap::new(),
            baseline: false,
            starting: BTreeSet::new(),
            left_armed: None,
            workspace: None,
            project: None,
        }
    }
}

impl HubUi {
    /// The selected session, if a row is selected.
    #[must_use]
    pub fn selected_session(&self) -> Option<&SessionId> {
        match &self.selected {
            Some(HubKey::Row(id)) => Some(id),
            _ => None,
        }
    }

    /// Whether `session` is pinned.
    #[must_use]
    pub fn is_pinned(&self, session: &SessionId) -> bool {
        self.prefs.is_pinned(session)
    }

    /// The pinned sessions, in pin order.
    #[must_use]
    pub fn pins(&self) -> &[SessionId] {
        &self.prefs.current.pinned
    }

    /// Pins or unpins `session` (a preference edit the dispatcher saves).
    /// Returns whether it is pinned afterwards.
    pub fn toggle_pin(&mut self, session: &SessionId) -> bool {
        let pinned = !self.is_pinned(session);
        self.prefs.edit(PrefEdit::Pin(session.clone(), pinned));
        pinned
    }

    /// Whether `group` is folded.
    #[must_use]
    pub fn is_collapsed(&self, group: HubGroup) -> bool {
        self.prefs.is_collapsed(group)
    }

    /// Folds or unfolds `group` (a preference edit the dispatcher saves).
    pub fn toggle_collapsed(&mut self, group: HubGroup) {
        let collapsed = !self.is_collapsed(group);
        self.prefs
            .edit(PrefEdit::Collapse(group.key().to_owned(), collapsed));
    }

    /// Records that this client has seen `session` up to `sequence`.
    pub fn mark_seen(&mut self, session: &SessionId, sequence: u64) {
        let entry = self.seen.entry(session.clone()).or_insert(0);
        *entry = (*entry).max(sequence);
        if self.seen.len() > MAX_SEEN
            && let Some(first) = self.seen.keys().next().cloned()
        {
            self.seen.remove(&first);
        }
    }

    /// Whether a filter is in effect.
    #[must_use]
    pub fn filtered(&self) -> bool {
        !self.filter.trim().is_empty()
    }

    /// The poll interval for the current failure count and focus.
    #[must_use]
    pub fn poll_interval_secs(&self, base: i64, focused: bool) -> i64 {
        let base = if focused {
            base.max(1)
        } else {
            base.max(UNFOCUSED_POLL_SECS)
        };
        let factor = 1_i64 << self.poll_failures.min(5);
        base.saturating_mul(factor)
            .min(MAX_POLL_BACKOFF_SECS.max(base))
    }
}
