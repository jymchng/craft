//! `feed.notify`: batches of the daemon-wide feed (ADR 0020).
//!
//! A `feed.subscribe` produces, in order: batches with `phase = replay`
//! covering `(after_feed_sequence, replayed_through]`, one empty
//! `phase = live` batch marking the switch, then live batches. Coverage is
//! contiguous: `next.after_feed_sequence == previous.through_feed_sequence`,
//! also across entries the caller may not see (they advance coverage without
//! being sent). A client stores `through_feed_sequence` as its cursor and
//! resubscribes with it after a reconnect.

use serde::{Deserialize, Serialize};

use super::SubscriptionPhase;
use crate::dto::FeedEntry;
use crate::ids::SubscriptionId;

/// Method name of the feed notification.
pub const METHOD_FEED_NOTIFY: &str = "feed.notify";

/// Params of `feed.notify`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedBatch {
    /// The feed subscription.
    pub subscription_id: SubscriptionId,
    /// Replay or live.
    pub phase: SubscriptionPhase,
    /// Coverage starts after this feed sequence (exclusive).
    pub after_feed_sequence: u64,
    /// Coverage ends at this feed sequence (inclusive); the resume cursor.
    pub through_feed_sequence: u64,
    /// Visible entries in `(after, through]`, ascending.
    #[serde(default)]
    pub entries: Vec<FeedEntry>,
}
