//! Agent-hub methods: the daemon-wide feed (`feed.*`), seen markers
//! (`session.mark_seen`) and per-principal hub preferences
//! (`hub.preferences.*`). See `docs/api/requests.md` and ADR 0020.

use serde::{Deserialize, Serialize};

use crate::dto::{Attention, FeedEntry, FeedEntryKind, HubPreferences};
use crate::ids::{SessionId, SubscriptionId};

/// Which feed entries a subscriber wants. Visibility (sessions the caller
/// may observe, and the caller's own principal entries) always applies on
/// top.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedFilter {
    /// Only sessions whose workspace working directory is this path or below
    /// it (component-wise: `/a/b` matches `/a/b/c`, not `/a/bc`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_path_prefix: Option<String>,
    /// Only these kinds (empty: all).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<FeedEntryKind>,
    /// Only these sessions (empty: all; at most 256).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub session_ids: Vec<SessionId>,
}

/// Params of `feed.subscribe`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedSubscribeParams {
    /// Resume after this feed sequence (exclusive). Absent: live only, from
    /// the current head. `0`: replay the whole retained feed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_feed_sequence: Option<u64>,
    /// Filter.
    #[serde(default)]
    pub filter: FeedFilter,
}

/// Result of `feed.subscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedSubscribeResult {
    /// Use with `feed.unsubscribe`; carried by every `feed.notify`.
    pub subscription_id: SubscriptionId,
    /// Coverage starts after this feed sequence.
    pub after_feed_sequence: u64,
    /// Replay batches cover up to here; live batches follow.
    pub replayed_through: u64,
}

/// Params of `feed.unsubscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedUnsubscribeParams {
    /// The feed subscription.
    pub subscription_id: SubscriptionId,
}

/// Result of `feed.unsubscribe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedUnsubscribeResult {
    /// False when no such feed subscription existed on this connection.
    pub unsubscribed: bool,
}

/// Params of `feed.replay` (pull model, every transport).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedReplayParams {
    /// Read after this feed sequence (exclusive); absent or `0`: from the
    /// start of the retained feed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_feed_sequence: Option<u64>,
    /// Most entries to return (default 100, at most 500).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Filter.
    #[serde(default)]
    pub filter: FeedFilter,
}

/// Result of `feed.replay`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedReplayResult {
    /// Visible entries, ascending.
    pub entries: Vec<FeedEntry>,
    /// Resume cursor: pass as `after_feed_sequence` next time.
    pub through_feed_sequence: u64,
    /// Feed head when the page was read.
    pub head_feed_sequence: u64,
    /// More entries exist up to the head.
    pub has_more: bool,
}

/// Params of `session.mark_seen`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMarkSeenParams {
    /// Session.
    pub session_id: SessionId,
    /// Seen up to this event sequence (default: the session head). Markers
    /// never move back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u64>,
}

/// Result of `session.mark_seen`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMarkSeenResult {
    /// Session.
    pub session_id: SessionId,
    /// The stored marker.
    pub seen_sequence: u64,
    /// The caller's attention after the call.
    pub attention: Attention,
}

/// Result of `hub.preferences.get` / `hub.preferences.set`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubPreferencesResult {
    /// The preferences (defaults when never set).
    pub preferences: HubPreferences,
    /// Revision (`0` when never set).
    pub revision: u64,
}

/// Params of `hub.preferences.set`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubPreferencesSetParams {
    /// The complete new preferences (replace, not merge).
    pub preferences: HubPreferences,
    /// Compare-and-set guard (`0`: never set); a stale value is
    /// `session_conflict`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}
