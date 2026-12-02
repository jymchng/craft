//! Durable state of the agent hub: the daemon-wide feed, the per-session
//! projection (activity line, usage aggregate, status sequence), the
//! per-principal seen markers and the per-principal hub preferences.
//!
//! This port is deliberately **separate** from [`Ports`](crate::services::Ports):
//! it is a projection and a per-principal store, never a source of truth for
//! session state, and workers never use it. The composition root hands it to
//! [`Services::with_hub_state`](crate::services::Services::with_hub_state).
//!
//! # Feed ordering (ADR 0018)
//!
//! Every feed entry receives a **store-wide** `feed_sequence` when it is
//! committed: strictly increasing in commit order, never reused, never
//! renumbered. Unlike the per-session event `sequence` it may have holes
//! (an entry pruned by retention, an id taken by a rolled-back write); a
//! reader never relies on contiguity, it re-reads `(last, seen]` from the
//! store when a live entry skips ahead.
//!
//! # Contract
//!
//! 1. [`HubStateStore::project`] is **idempotent per session**: it applies the
//!    state and appends the entries only when `through` is above the stored
//!    `projected_sequence`, all in one atomic step; otherwise it changes
//!    nothing and returns no entries. Re-delivery by the at-least-once outbox
//!    relay therefore never double-counts usage or duplicates feed entries.
//! 2. [`HubStateStore::read_feed`] returns entries with
//!    `after < feed_sequence <= through`, ascending, at most `limit`.
//! 3. [`HubStateStore::mark_seen`] is monotonic: the stored marker is the
//!    maximum of every sequence ever marked.
//! 4. [`HubStateStore::put_preferences`] is a compare-and-set on the revision
//!    when `expected` is given.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::ApprovalRequest;
use craft_domain::ids::{ApprovalId, ProjectId, SessionId, TurnId, UserId};
use craft_domain::sequence::Sequence;
use craft_domain::state::{ApprovalStatus, SessionStatus};
use serde::{Deserialize, Serialize};

use super::error::PortResult;

/// `entity` used by feed cursor errors.
pub const FEED_CURSOR_ENTITY: &str = "feed_cursor";

/// What a feed entry reports. Only hub-relevant facts are projected; deltas,
/// items and tool output never reach the feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedKind {
    /// `session.created`.
    SessionCreated,
    /// `session.status.changed`.
    SessionStatus,
    /// `session.updated` that changed the title.
    SessionUpdated,
    /// `session.archived`.
    SessionArchived,
    /// `turn.started`.
    TurnStarted,
    /// `turn.completed`, `turn.failed`, `turn.interrupted`, `turn.cancelled`.
    TurnEnded,
    /// `permission.requested`.
    PermissionRequested,
    /// `permission.approved`, `permission.rejected`, `permission.expired`.
    PermissionDecided,
    /// `agent.spawned`.
    AgentSpawned,
    /// `agent.completed`, `agent.failed`.
    AgentCompleted,
    /// The daemon-kept activity line changed (tool start/finish, recovery).
    Activity,
    /// The principal's attention for a session changed (`session.mark_seen`).
    /// Principal-scoped.
    Attention,
    /// The principal's hub preferences changed. Principal-scoped, no session.
    Preferences,
}

impl FeedKind {
    /// Stable wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SessionCreated => "session_created",
            Self::SessionStatus => "session_status",
            Self::SessionUpdated => "session_updated",
            Self::SessionArchived => "session_archived",
            Self::TurnStarted => "turn_started",
            Self::TurnEnded => "turn_ended",
            Self::PermissionRequested => "permission_requested",
            Self::PermissionDecided => "permission_decided",
            Self::AgentSpawned => "agent_spawned",
            Self::AgentCompleted => "agent_completed",
            Self::Activity => "activity",
            Self::Attention => "attention",
            Self::Preferences => "preferences",
        }
    }

    /// Parse a wire name.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|k| k.as_str() == s)
    }

    /// Every kind.
    pub const ALL: [Self; 13] = [
        Self::SessionCreated,
        Self::SessionStatus,
        Self::SessionUpdated,
        Self::SessionArchived,
        Self::TurnStarted,
        Self::TurnEnded,
        Self::PermissionRequested,
        Self::PermissionDecided,
        Self::AgentSpawned,
        Self::AgentCompleted,
        Self::Activity,
        Self::Attention,
        Self::Preferences,
    ];
}

/// Per-principal attention state of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Attention {
    /// Nothing is wanted from this principal.
    #[default]
    None,
    /// The session waits for user input.
    NeedsInput,
    /// The session waits for a permission decision.
    NeedsApproval,
    /// The session failed and this principal has not seen it since.
    Failed,
    /// The session completed and this principal has not seen it since.
    CompletedUnseen,
}

impl Attention {
    /// Stable wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::NeedsInput => "needs_input",
            Self::NeedsApproval => "needs_approval",
            Self::Failed => "failed",
            Self::CompletedUnseen => "completed_unseen",
        }
    }

    /// The attention a principal has for a session in `status`, which entered
    /// that status at `status_sequence`, given the principal's seen marker.
    ///
    /// * waiting states need someone whatever was seen;
    /// * `failed` / `completed` need attention until the principal marked the
    ///   session seen at or after the sequence where it entered the status;
    /// * a session whose status sequence is unknown (projected before the hub
    ///   state existed) is treated as seen, so an upgrade never floods every
    ///   old session into the attention list.
    #[must_use]
    pub fn derive(
        status: SessionStatus,
        status_sequence: Option<Sequence>,
        seen: Option<Sequence>,
    ) -> Self {
        let unseen = status_sequence.is_some_and(|s| seen.is_none_or(|m| m < s));
        match status {
            SessionStatus::WaitingForApproval => Self::NeedsApproval,
            SessionStatus::WaitingForInput => Self::NeedsInput,
            SessionStatus::Failed if unseen => Self::Failed,
            SessionStatus::Completed if unseen => Self::CompletedUnseen,
            _ => Self::None,
        }
    }
}

/// What the activity line describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    /// The model is producing output.
    Responding,
    /// A tool is running.
    Tool,
    /// Waiting for a permission decision.
    WaitingForApproval,
    /// Waiting for user input.
    WaitingForInput,
    /// The runtime is being recovered.
    Recovering,
    /// The last turn completed.
    Done,
    /// The last turn failed.
    Failed,
    /// The last turn was interrupted.
    Interrupted,
    /// The last turn was cancelled.
    Cancelled,
}

impl ActivityKind {
    /// Stable wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Responding => "responding",
            Self::Tool => "tool",
            Self::WaitingForApproval => "waiting_for_approval",
            Self::WaitingForInput => "waiting_for_input",
            Self::Recovering => "recovering",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::Cancelled => "cancelled",
        }
    }
}

/// The daemon-kept one-line activity of a session (no model call).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionActivity {
    /// What the line describes.
    pub kind: ActivityKind,
    /// Literal, lower-case, single line, at most
    /// [`MAX_ACTIVITY_CHARS`](crate::services::overview::MAX_ACTIVITY_CHARS)
    /// characters. Derived from untrusted tool input summaries: control
    /// characters are removed.
    pub text: String,
    /// When it was observed (event time).
    pub at: DateTime<Utc>,
}

/// Token and cost aggregate of a session's completed turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SessionUsage {
    /// Prompt tokens.
    pub input_tokens: u64,
    /// Completion tokens.
    pub output_tokens: u64,
    /// Prompt tokens served from cache.
    pub cached_input_tokens: u64,
    /// Reasoning tokens.
    pub reasoning_tokens: u64,
    /// Cost in micro-USD.
    pub cost_micros: u64,
    /// Completed turns counted.
    pub turns: u64,
}

/// The hub projection of one session.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SessionHubState {
    /// Highest event sequence projected (idempotency guard).
    pub projected_sequence: Option<Sequence>,
    /// Sequence of the last `session.status.changed` projected.
    pub status_sequence: Option<Sequence>,
    /// Current activity line.
    pub activity: Option<SessionActivity>,
    /// Usage aggregate.
    pub usage: SessionUsage,
}

/// Who may see a feed entry and which workspace it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FeedScope {
    /// Session owner (visibility by ownership).
    pub owner_id: Option<UserId>,
    /// Session project (visibility by project grants).
    pub project_id: Option<ProjectId>,
    /// Working directory of the session's workspace (path-prefix filter).
    pub workspace_path: Option<String>,
    /// Only this principal may see the entry (attention, preferences).
    pub principal_id: Option<UserId>,
}

/// Kind-specific facts of a feed entry. Every field is optional; which are
/// set depends on [`FeedKind`] (documented in `docs/api/events.md`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FeedData {
    /// New session status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<SessionStatus>,
    /// Previous session status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_status: Option<SessionStatus>,
    /// Attention implied at this point of the timeline (for the session's
    /// owner, ignoring seen markers that were set later; principal-scoped
    /// `attention` entries supersede it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<Attention>,
    /// Turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Outcome word (`completed`, `failed`, `interrupted`, `cancelled`,
    /// `approved`, `rejected`, `expired`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// Approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<ApprovalId>,
    /// Child session (agent entries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_session_id: Option<SessionId>,
    /// Activity line after this entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<SessionActivity>,
    /// Usage aggregate after this entry (`turn_ended`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<SessionUsage>,
    /// Session title (`session_created`, `session_updated`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Seen marker (`attention`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_sequence: Option<Sequence>,
    /// Preferences revision (`preferences`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}

/// A feed entry before it is committed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFeedEntry {
    /// Session the entry is about (`None` for `preferences`).
    pub session_id: Option<SessionId>,
    /// Event the entry was projected from (`None` for principal entries).
    pub event_sequence: Option<Sequence>,
    /// What it reports.
    pub kind: FeedKind,
    /// Visibility and workspace.
    pub scope: FeedScope,
    /// Facts.
    pub data: FeedData,
    /// When the underlying fact happened.
    pub occurred_at: DateTime<Utc>,
}

/// A committed feed entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedEntry {
    /// Store-wide position (ADR 0018).
    pub feed_sequence: u64,
    /// The entry.
    pub entry: NewFeedEntry,
}

/// Retained range of the feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FeedBounds {
    /// Lowest retained `feed_sequence` (`None`: nothing retained).
    pub earliest: Option<u64>,
    /// Highest `feed_sequence` ever committed (`None`: never written). Never
    /// decreases, even when retention removed every row.
    pub head: Option<u64>,
}

/// A principal's seen marker for one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeenMarker {
    /// Session.
    pub session_id: SessionId,
    /// Highest sequence the principal marked seen.
    pub sequence: Sequence,
    /// When it was last advanced.
    pub at: DateTime<Utc>,
}

/// Stored hub preferences of one principal (validated by the service).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPreferences {
    /// JSON document.
    pub doc: String,
    /// Revision, starting at 1.
    pub revision: u64,
    /// Last write.
    pub updated_at: DateTime<Utc>,
}

/// The hub's durable store. See the [module documentation](self).
#[async_trait]
pub trait HubStateStore: Send + Sync {
    /// Projection of `session` (`None` if nothing was projected yet).
    async fn session_state(&self, session: &SessionId) -> PortResult<Option<SessionHubState>>;

    /// Projections of several sessions (missing ones are omitted).
    async fn session_states(
        &self,
        sessions: &[SessionId],
    ) -> PortResult<Vec<(SessionId, SessionHubState)>>;

    /// Store `state` (whose `projected_sequence` must be `Some(through)`) and
    /// append `entries`, atomically, if `through` is above the stored
    /// `projected_sequence`. Returns the committed entries in order (empty
    /// when the range was already projected).
    async fn project(
        &self,
        session: &SessionId,
        through: Sequence,
        state: SessionHubState,
        entries: Vec<NewFeedEntry>,
    ) -> PortResult<Vec<FeedEntry>>;

    /// Append principal entries (attention, preferences) outside a projection.
    async fn append_feed(&self, entries: Vec<NewFeedEntry>) -> PortResult<Vec<FeedEntry>>;

    /// Entries with `after < feed_sequence <= through`, ascending, at most
    /// `limit`.
    async fn read_feed(
        &self,
        after: Option<u64>,
        through: Option<u64>,
        limit: u32,
    ) -> PortResult<Vec<FeedEntry>>;

    /// Retained range and head.
    async fn feed_bounds(&self) -> PortResult<FeedBounds>;

    /// Remove every entry with `feed_sequence <= through` (retention). Returns
    /// how many were removed. Cursors below the new floor become expired.
    async fn prune_feed(&self, through: u64) -> PortResult<u64>;

    /// Advance `user`'s seen marker of `session` to at least `sequence`.
    /// Returns the stored marker.
    async fn mark_seen(
        &self,
        user: &UserId,
        session: &SessionId,
        sequence: Sequence,
        at: DateTime<Utc>,
    ) -> PortResult<SeenMarker>;

    /// `user`'s markers for `sessions` (sessions never marked are omitted).
    async fn seen_markers(
        &self,
        user: &UserId,
        sessions: &[SessionId],
    ) -> PortResult<Vec<SeenMarker>>;

    /// `user`'s hub preferences.
    async fn preferences(&self, user: &UserId) -> PortResult<Option<StoredPreferences>>;

    /// Replace `user`'s preferences. With `expected = Some(r)` the stored
    /// revision must be `r` (`Some(0)`: none stored yet), else `Conflict`.
    async fn put_preferences(
        &self,
        user: &UserId,
        doc: String,
        expected: Option<u64>,
        at: DateTime<Utc>,
    ) -> PortResult<StoredPreferences>;

    /// Approval requests of **every** session with one of `statuses` (all
    /// when empty), ordered by `(created_at, id)` ascending, strictly after
    /// the keyset `after`, at most `limit`. The caller filters visibility.
    async fn list_approvals(
        &self,
        statuses: &[ApprovalStatus],
        after: Option<(DateTime<Utc>, ApprovalId)>,
        limit: u32,
    ) -> PortResult<Vec<ApprovalRequest>>;
}

/// The error for a feed cursor below the retained range.
#[must_use]
pub fn feed_cursor_expired(after: u64, earliest: u64) -> super::PortError {
    super::PortError::Conflict {
        entity: FEED_CURSOR_ENTITY,
        expected: format!("feed retained from {earliest}"),
        actual: format!("cursor after {after}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq(n: u64) -> Sequence {
        Sequence::new(n).expect("valid")
    }

    #[test]
    fn attention_rules() {
        use SessionStatus as S;
        assert_eq!(
            Attention::derive(S::WaitingForApproval, None, None),
            Attention::NeedsApproval
        );
        assert_eq!(
            Attention::derive(S::WaitingForInput, Some(seq(3)), Some(seq(9))),
            Attention::NeedsInput
        );
        assert_eq!(
            Attention::derive(S::Completed, Some(seq(5)), None),
            Attention::CompletedUnseen
        );
        assert_eq!(
            Attention::derive(S::Completed, Some(seq(5)), Some(seq(4))),
            Attention::CompletedUnseen
        );
        assert_eq!(
            Attention::derive(S::Completed, Some(seq(5)), Some(seq(5))),
            Attention::None
        );
        assert_eq!(
            Attention::derive(S::Failed, Some(seq(5)), None),
            Attention::Failed
        );
        assert_eq!(Attention::derive(S::Failed, None, None), Attention::None);
        assert_eq!(
            Attention::derive(S::Running, Some(seq(5)), None),
            Attention::None
        );
    }

    #[test]
    fn kinds_round_trip() {
        for k in FeedKind::ALL {
            assert_eq!(FeedKind::parse(k.as_str()), Some(k));
            let json = serde_json::to_string(&k).expect("serialize");
            assert_eq!(json, format!("\"{}\"", k.as_str()));
        }
        assert_eq!(FeedKind::parse("nope"), None);
    }
}
