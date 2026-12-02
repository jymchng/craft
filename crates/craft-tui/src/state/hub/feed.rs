//! The hub's live data: the daemon-wide feed cursor and the per-principal
//! hub preferences (ADR 0022, `docs/architecture/event-architecture.md`
//! §12).
//!
//! Nothing here performs I/O. The dispatcher (`dispatch::hub_feed`) drives
//! the requests; this module holds the state they need and the pure
//! reduction of feed entries into the application cache, so both are tested
//! without a server.
//!
//! * **Feed.** While the hub is visible one `feed.subscribe` delivers replay
//!   then live batches; [`HubFeed::cursor`] is the highest
//!   `through_feed_sequence` applied and survives hiding the hub, so showing
//!   it again resumes from there. Over a transport that cannot push the hub
//!   pulls `feed.replay` with the same cursor ([`FeedMode::Pull`]); a server
//!   without the feed keeps the phase 0 polling ([`FeedMode::Legacy`]).
//! * **Preferences.** Pins, manual order and folded groups belong to the
//!   principal (`hub.preferences.*`), shared by every client. Local changes
//!   apply at once ([`HubPrefs::current`]) and are kept as [`PrefEdit`]s
//!   until the server accepted them: a compare-and-set conflict re-reads the
//!   preferences and replays the edits on top of the newer revision, so
//!   neither this client's change nor the other client's is lost.

use chrono::{DateTime, Utc};
use craft_protocol::dto::{
    Attention, FeedEntry, FeedEntryKind, HubPreferences, Session, SessionStatus,
};
use craft_protocol::ids::SessionId;

use super::HubGroup;
use crate::client::RequestId;
use crate::state::ApplicationCache;

/// Most pinned sessions the daemon keeps.
pub const MAX_PINNED: usize = 100;
/// Most sessions with a manual position the daemon keeps.
pub const MAX_ORDER: usize = 1_000;
/// Most folded group keys the daemon keeps.
pub const MAX_COLLAPSED: usize = 32;
/// Entries asked per `feed.replay` page (the server's maximum).
pub const PULL_LIMIT: u32 = 500;
/// Compare-and-set retries of one preference change before giving up.
pub const MAX_PREF_RETRIES: u32 = 3;

/// How the hub learns about changes, decided by what the server offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FeedMode {
    /// Not tried yet: the next show subscribes.
    #[default]
    Unknown,
    /// `feed.subscribe`: replay, then live pushes (no polling).
    Push,
    /// The transport cannot push: `feed.replay` with the cursor on the poll
    /// cadence.
    Pull,
    /// The server has no feed: `session.list` and per-session
    /// `permission.list` polling (phase 0).
    Legacy,
}

/// The feed state of the hub.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HubFeed {
    /// Push, pull or legacy polling.
    pub mode: FeedMode,
    /// Highest `through_feed_sequence` applied. Kept while the hub is
    /// hidden: showing it again resumes after it.
    pub cursor: Option<u64>,
    /// The `feed.subscribe` request whose batches are applied (`Some` while
    /// subscribing or subscribed); batches of any other generation are stale.
    pub generation: Option<RequestId>,
    /// Replay finished; batches are live.
    pub live: bool,
    /// When the last `feed.replay` page was asked for (pull mode).
    pub last_pull: Option<DateTime<Utc>>,
    /// A session entry arrived for a session the cache does not know, or a
    /// title changed: the session list is read again once (coalesced).
    pub sessions_again: bool,
    /// An approval was requested that the cache does not know: the
    /// cross-session `permission.list` is read again once (coalesced).
    pub approvals_again: bool,
    /// Times the feed was resumed after `resync_required` or a local lag.
    pub resyncs: u32,
    /// Times the hub reloaded everything because its cursor expired.
    pub reloads: u32,
}

impl HubFeed {
    /// Whether the hub currently receives pushed batches.
    #[must_use]
    pub const fn subscribed(&self) -> bool {
        self.generation.is_some()
    }

    /// Whether the session list and approvals are kept current by the feed,
    /// so periodic list polling is unnecessary.
    #[must_use]
    pub const fn keeps_current(&self) -> bool {
        match self.mode {
            FeedMode::Push => self.generation.is_some() && self.live,
            FeedMode::Pull => self.cursor.is_some(),
            FeedMode::Unknown | FeedMode::Legacy => false,
        }
    }
}

/// One change of the hub preferences made by this client, replayed on top
/// of a newer revision after a compare-and-set conflict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrefEdit {
    /// Pin (`true`) or unpin a session.
    Pin(SessionId, bool),
    /// The pinned sessions in this order (the others keep their place after
    /// them).
    PinOrder(Vec<SessionId>),
    /// The rows of one group in this manual order.
    Order(Vec<SessionId>),
    /// Fold (`true`) or unfold a group (by its key).
    Collapse(String, bool),
}

fn reorder(list: &mut Vec<SessionId>, sequence: &[SessionId]) {
    let present: Vec<SessionId> = sequence
        .iter()
        .filter(|id| list.contains(id))
        .cloned()
        .collect();
    list.retain(|id| !present.contains(id));
    let mut out = present;
    out.append(list);
    *list = out;
}

impl PrefEdit {
    /// Applies the edit to `prefs`, keeping the daemon's bounds.
    pub fn apply(&self, prefs: &mut HubPreferences) {
        match self {
            Self::Pin(id, true) => {
                if !prefs.pinned.contains(id) {
                    prefs.pinned.push(id.clone());
                }
                if prefs.pinned.len() > MAX_PINNED {
                    prefs.pinned.remove(0);
                }
            }
            Self::Pin(id, false) => prefs.pinned.retain(|p| p != id),
            Self::PinOrder(sequence) => reorder(&mut prefs.pinned, sequence),
            Self::Order(sequence) => {
                prefs.order.retain(|id| !sequence.contains(id));
                prefs.order.extend(sequence.iter().cloned());
                let excess = prefs.order.len().saturating_sub(MAX_ORDER);
                prefs.order.drain(..excess);
            }
            Self::Collapse(key, true) => {
                if !prefs.collapsed_groups.contains(key) {
                    prefs.collapsed_groups.push(key.clone());
                }
                if prefs.collapsed_groups.len() > MAX_COLLAPSED {
                    prefs.collapsed_groups.remove(0);
                }
            }
            Self::Collapse(key, false) => prefs.collapsed_groups.retain(|k| k != key),
        }
    }
}

/// The principal's hub preferences as this client knows them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HubPrefs {
    /// What the hub shows: the server's preferences with the unsaved edits
    /// applied.
    pub current: HubPreferences,
    /// The server's preferences at [`Self::revision`].
    pub base: HubPreferences,
    /// Revision of [`Self::base`] (`0`: never set).
    pub revision: u64,
    /// Local edits the server has not accepted yet, oldest first.
    pub edits: Vec<PrefEdit>,
    /// Edits included in the `hub.preferences.set` in flight (`Some` while
    /// one is in flight).
    pub saving: Option<usize>,
    /// The preferences were read from the server at least once.
    pub loaded: bool,
    /// `None`: not asked yet; `Some(false)`: the server keeps no
    /// preferences, changes last for this TUI process only.
    pub supported: Option<bool>,
    /// A newer revision exists on the server (another client changed it):
    /// read it when nothing is in flight.
    pub stale: bool,
    /// Consecutive compare-and-set conflicts of the current change.
    pub conflicts: u32,
}

impl HubPrefs {
    /// Records a local edit: applied at once, sent by the dispatcher.
    pub fn edit(&mut self, edit: PrefEdit) {
        edit.apply(&mut self.current);
        self.edits.push(edit);
    }

    /// The server's preferences at `revision` arrived (`get`, `set` or the
    /// answer to a conflict): rebuild [`Self::current`] from them and the
    /// edits still unsaved. `accepted` edits were part of the accepted set.
    pub fn accept(&mut self, base: HubPreferences, revision: u64, accepted: usize) {
        let accepted = accepted.min(self.edits.len());
        self.edits.drain(..accepted);
        if revision >= self.revision || !self.loaded {
            self.base = base;
            self.revision = revision;
        }
        self.loaded = true;
        self.supported = Some(true);
        self.saving = None;
        let mut current = self.base.clone();
        for edit in &self.edits {
            edit.apply(&mut current);
        }
        self.current = current;
    }

    /// Whether the edits wait for a `hub.preferences.set`.
    #[must_use]
    pub fn unsaved(&self) -> bool {
        !self.edits.is_empty()
    }

    /// Whether `session` is pinned.
    #[must_use]
    pub fn is_pinned(&self, session: &SessionId) -> bool {
        self.current.pinned.contains(session)
    }

    /// Position of `session` in the pin order.
    #[must_use]
    pub fn pin_position(&self, session: &SessionId) -> Option<usize> {
        self.current.pinned.iter().position(|p| p == session)
    }

    /// Position of `session` in the manual order.
    #[must_use]
    pub fn order_position(&self, session: &SessionId) -> Option<usize> {
        self.current.order.iter().position(|p| p == session)
    }

    /// Whether `group` is folded.
    #[must_use]
    pub fn is_collapsed(&self, group: HubGroup) -> bool {
        self.current
            .collapsed_groups
            .iter()
            .any(|k| k == group.key())
    }
}

/// What applying feed entries asks the dispatcher to do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FeedFollowUp {
    /// Read the session list once (an unknown session, a changed title).
    pub sessions: bool,
    /// Read the cross-session approvals once (an unknown approval).
    pub approvals: bool,
    /// The preferences changed on the server at this revision.
    pub preferences: Option<u64>,
    /// Something visible changed.
    pub changed: bool,
}

impl FeedFollowUp {
    fn merge(&mut self, other: Self) {
        self.sessions |= other.sessions;
        self.approvals |= other.approvals;
        self.preferences = self.preferences.max(other.preferences);
        self.changed |= other.changed;
    }
}

/// The attention a session entry implies for this principal: failures and
/// completions this principal already marked seen are no longer news.
fn effective_attention(
    attention: Attention,
    seen: Option<u64>,
    event_sequence: Option<u64>,
) -> Attention {
    match attention {
        Attention::Failed | Attention::CompletedUnseen
            if seen.is_some() && seen >= event_sequence =>
        {
            Attention::None
        }
        other => other,
    }
}

fn session_mut<'a>(app: &'a mut ApplicationCache, id: &SessionId) -> Option<&'a mut Session> {
    app.sessions.iter_mut().find(|s| &s.id == id)
}

/// Applies one feed entry to the cache. Entries at or below the session's
/// `last_event_sequence` are already reflected (the list was read after
/// them) and only refresh what cannot go backwards.
#[must_use]
pub fn apply_entry(app: &mut ApplicationCache, entry: &FeedEntry) -> FeedFollowUp {
    let mut follow = FeedFollowUp::default();
    if entry.kind == FeedEntryKind::Preferences {
        follow.preferences = entry.revision;
        return follow;
    }
    // A decided approval leaves the cache whatever the order of arrival.
    if entry.kind == FeedEntryKind::PermissionDecided
        && let Some(approval) = &entry.approval_id
    {
        let before = app.approvals.len();
        app.approvals.retain(|a| &a.id != approval);
        follow.changed |= app.approvals.len() != before;
    }
    if entry.kind == FeedEntryKind::PermissionRequested
        && let Some(approval) = &entry.approval_id
        && !app.approvals.iter().any(|a| &a.id == approval)
    {
        follow.approvals = true;
    }
    let Some(session_id) = &entry.session_id else {
        return follow;
    };
    let unknown_child = entry
        .child_session_id
        .as_ref()
        .is_some_and(|child| !app.sessions.iter().any(|s| &s.id == child));
    let Some(session) = session_mut(app, session_id) else {
        // A session this cache has not listed (created elsewhere, or beyond
        // the loaded pages): read the list once.
        follow.sessions = entry.kind != FeedEntryKind::Attention;
        return follow;
    };
    if entry.kind == FeedEntryKind::Attention {
        let attention = entry.attention.unwrap_or_default();
        follow.changed |= session.attention != Some(attention);
        session.attention = Some(attention);
        if entry.seen_sequence > session.seen_sequence {
            session.seen_sequence = entry.seen_sequence;
        }
        return follow;
    }
    let fresh = entry
        .event_sequence
        .is_none_or(|sequence| sequence > session.last_event_sequence);
    if !fresh {
        return follow;
    }
    follow.changed = true;
    if let Some(sequence) = entry.event_sequence {
        session.last_event_sequence = sequence;
    }
    session.updated_at = session.updated_at.max(entry.occurred_at);
    if let Some(status) = entry.status {
        session.status = status;
        if matches!(
            status,
            SessionStatus::Completed | SessionStatus::Failed | SessionStatus::Interrupted
        ) && session.completed_at.is_none()
        {
            session.completed_at = Some(entry.occurred_at);
        }
    }
    if let Some(attention) = entry.attention {
        session.attention = Some(effective_attention(
            attention,
            session.seen_sequence,
            entry.event_sequence,
        ));
    }
    if let Some(activity) = &entry.activity {
        session.activity = Some(activity.clone());
        session.last_activity_at = Some(entry.occurred_at);
    }
    if let Some(usage) = entry.usage {
        session.usage = Some(usage);
    }
    match entry.kind {
        FeedEntryKind::TurnStarted => {
            session.current_turn_id.clone_from(&entry.turn_id);
            session.last_activity_at = Some(entry.occurred_at);
        }
        FeedEntryKind::TurnEnded => {
            if session.current_turn_id == entry.turn_id {
                session.current_turn_id = None;
            }
        }
        FeedEntryKind::SessionArchived => session.status = SessionStatus::Archived,
        FeedEntryKind::SessionUpdated => {
            if let Some(title) = &entry.title {
                session.title.clone_from(title);
            }
            // Who titled it (a person or the daemon) is on the session only.
            follow.sessions = true;
        }
        FeedEntryKind::AgentSpawned => follow.sessions |= unknown_child,
        _ => {}
    }
    follow
}

/// Applies a batch of entries in order.
#[must_use]
pub fn apply_entries(app: &mut ApplicationCache, entries: &[FeedEntry]) -> FeedFollowUp {
    let mut follow = FeedFollowUp::default();
    for entry in entries {
        follow.merge(apply_entry(app, entry));
    }
    follow
}
