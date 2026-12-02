//! Agent-hub resources: per-principal attention, the daemon-kept activity
//! line, the usage aggregate, title provenance, feed entries and hub
//! preferences (`docs/tui/agent-hub-research.md` §10.12).
//!
//! Every field these types add to [`Session`](super::Session) and
//! [`SessionSummary`](super::SessionSummary) is optional and omitted when the
//! daemon has no hub store, so older clients and older servers interoperate.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::SessionStatus;
use crate::ids::{ApprovalId, SessionId, TurnId};

wire_enum!(
    /// What a principal is wanted for on a session. Computed per principal by
    /// the daemon; every client sees the same value.
    Attention {
        /// Nothing.
        None => "none",
        /// The session waits for user input.
        NeedsInput => "needs_input",
        /// The session waits for a permission decision.
        NeedsApproval => "needs_approval",
        /// The session failed and this principal has not marked it seen since.
        Failed => "failed",
        /// The session completed and this principal has not marked it seen since.
        CompletedUnseen => "completed_unseen",
    }
);

impl Default for Attention {
    fn default() -> Self {
        Self::None
    }
}

wire_enum!(
    /// What the activity line describes.
    ActivityKind {
        /// The model is producing output.
        Responding => "responding",
        /// A tool is running.
        Tool => "tool",
        /// Waiting for a permission decision.
        WaitingForApproval => "waiting_for_approval",
        /// Waiting for user input.
        WaitingForInput => "waiting_for_input",
        /// The runtime is being recovered.
        Recovering => "recovering",
        /// The last turn completed.
        Done => "done",
        /// The last turn failed.
        Failed => "failed",
        /// The last turn was interrupted.
        Interrupted => "interrupted",
        /// The last turn was cancelled.
        Cancelled => "cancelled",
    }
);

wire_enum!(
    /// Where a session title came from.
    TitleSource {
        /// Set by a person (or unknown, for sessions older than this field).
        User => "user",
        /// The creator gave no title; the placeholder is shown.
        Placeholder => "placeholder",
        /// Suggested by the daemon from the first user message.
        Suggested => "suggested",
    }
);

/// The daemon-kept one-line activity of a session. Literal, lower-case,
/// single line, at most 120 characters; derived from event payloads with no
/// model call (tool input summaries are untrusted and stripped of control
/// characters).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionActivity {
    /// What the line describes.
    pub kind: ActivityKind,
    /// The line, e.g. `running fs.read: src/lib.rs` or
    /// `waiting for approval: run cargo test`.
    pub text: String,
    /// When it was observed (server clock).
    pub at: DateTime<Utc>,
}

/// Token and cost aggregate of a session's completed turns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionUsageSummary {
    /// Prompt tokens.
    #[serde(default)]
    pub input_tokens: u64,
    /// Completion tokens.
    #[serde(default)]
    pub output_tokens: u64,
    /// Prompt tokens served from cache.
    #[serde(default)]
    pub cached_input_tokens: u64,
    /// Reasoning tokens.
    #[serde(default)]
    pub reasoning_tokens: u64,
    /// Cost in micro-USD.
    #[serde(default)]
    pub cost_micros: u64,
    /// Completed turns counted.
    #[serde(default)]
    pub turns: u64,
}

wire_enum!(
    /// What a feed entry reports.
    FeedEntryKind {
        /// `session.created`.
        SessionCreated => "session_created",
        /// `session.status.changed`.
        SessionStatus => "session_status",
        /// The title changed (`session.updated`).
        SessionUpdated => "session_updated",
        /// `session.archived`.
        SessionArchived => "session_archived",
        /// `turn.started`.
        TurnStarted => "turn_started",
        /// A turn ended (`outcome`: completed, failed, interrupted, cancelled).
        TurnEnded => "turn_ended",
        /// `permission.requested`.
        PermissionRequested => "permission_requested",
        /// A permission was decided (`outcome`: approved, rejected, expired).
        PermissionDecided => "permission_decided",
        /// `agent.spawned`.
        AgentSpawned => "agent_spawned",
        /// A child agent ended (`outcome`: completed, failed).
        AgentCompleted => "agent_completed",
        /// The activity line changed (tool start/finish, recovery).
        Activity => "activity",
        /// This principal's attention for the session changed (`session.mark_seen`).
        Attention => "attention",
        /// This principal's hub preferences changed (re-read `hub.preferences.get`).
        Preferences => "preferences",
    }
);

/// One entry of the daemon-wide feed (`feed.notify`, `feed.replay`).
///
/// `feed_sequence` is store-wide and strictly increasing in commit order; it
/// may have holes (retention, entries the caller cannot see). Clients apply
/// entries in order and keep the highest `through_feed_sequence` they
/// processed as their cursor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedEntry {
    /// Store-wide position.
    pub feed_sequence: u64,
    /// What the entry reports.
    pub kind: FeedEntryKind,
    /// Session (absent for `preferences`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Session event the entry summarises (absent for principal entries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_sequence: Option<u64>,
    /// When the fact happened (server clock).
    pub occurred_at: DateTime<Utc>,
    /// New session status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<SessionStatus>,
    /// Previous session status (`session_status`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_status: Option<SessionStatus>,
    /// Attention implied at this point. On session entries it ignores seen
    /// markers set later; `attention` entries (per principal) supersede it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<Attention>,
    /// Turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Outcome word.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// Approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<ApprovalId>,
    /// Child session (`agent_*`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_session_id: Option<SessionId>,
    /// Activity line after this entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<SessionActivity>,
    /// Usage aggregate after this entry (`turn_ended`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<SessionUsageSummary>,
    /// Title (`session_created`, `session_updated`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Seen marker (`attention`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_sequence: Option<u64>,
    /// Preferences revision (`preferences`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}

wire_enum!(
    /// How the hub groups rows.
    HubGroupMode {
        /// By attention and status.
        Status => "status",
        /// By workspace.
        Workspace => "workspace",
    }
);

impl Default for HubGroupMode {
    fn default() -> Self {
        Self::Status
    }
}

/// A principal's hub preferences, shared by every client of that principal.
///
/// Bounds: `pinned` at most 100 and `order` at most 1000 unique session ids;
/// `collapsed_groups` at most 32 unique keys of 1-64 characters `[a-z0-9_:.-]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubPreferences {
    /// Pinned sessions, in pin order.
    #[serde(default)]
    pub pinned: Vec<SessionId>,
    /// Manual order (earlier first).
    #[serde(default)]
    pub order: Vec<SessionId>,
    /// Grouping.
    #[serde(default)]
    pub group_mode: HubGroupMode,
    /// Collapsed group keys.
    #[serde(default)]
    pub collapsed_groups: Vec<String>,
}
