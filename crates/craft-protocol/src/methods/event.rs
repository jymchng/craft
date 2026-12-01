//! `event.*` methods (the subscription handshake lives in
//! [`crate::events`] and is exposed as `session.subscribe`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::dto::SessionSnapshot;
use crate::events::{EventEnvelope, EventFilter};
use crate::ids::SessionId;
use crate::pagination::{PageInfo, PageRequest, SortDirection};

/// Params of `event.list`: query the durable log with filters and opaque
/// cursors. Use `event.replay` for sequence-based gap recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventListParams {
    /// Session.
    pub session_id: SessionId,
    /// Filter by type pattern and turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<EventFilter>,
    /// Only events at or after this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<DateTime<Utc>>,
    /// Only events before this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<DateTime<Utc>>,
    /// Order by sequence (default ascending).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<SortDirection>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `event.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventListResult {
    /// Events in the requested order.
    pub events: Vec<EventEnvelope>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `event.snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventSnapshotParams {
    /// Session.
    pub session_id: SessionId,
    /// Maximum number of most recent turns to include.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
    /// Maximum number of most recent items to include.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_items: Option<u32>,
}

/// Result of `event.snapshot`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventSnapshotResult {
    /// The snapshot; subscribe with `after_sequence = snapshot.last_event_sequence`.
    pub snapshot: SessionSnapshot,
}
