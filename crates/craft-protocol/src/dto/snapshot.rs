use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{
    AgentNode, ApprovalRequest, Attachment, Item, Process, Runtime, Session, Turn,
    default_schema_version,
};

/// A materialized view of a session at `last_event_sequence` (PRD §8.6).
///
/// A client that loads a snapshot and then subscribes with
/// `after_sequence = last_event_sequence` reconstructs exactly the live state
/// without replaying the full history. Snapshots are the recovery path when a
/// cursor has expired (`-32008`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Session metadata and status.
    pub session: Session,
    /// Sequence of the last event reflected in this snapshot.
    pub last_event_sequence: u64,
    /// Turns (bounded; see `turns_truncated`).
    #[serde(default)]
    pub turns: Vec<Turn>,
    /// Relevant items, typically those of the most recent turns.
    #[serde(default)]
    pub items: Vec<Item>,
    /// True when older turns/items were omitted; page them with `turn.list` /
    /// `item.list`.
    #[serde(default)]
    pub history_truncated: bool,
    /// The active runtime, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<Runtime>,
    /// Pending approvals.
    #[serde(default)]
    pub pending_approvals: Vec<ApprovalRequest>,
    /// Active child agents.
    #[serde(default)]
    pub active_agents: Vec<AgentNode>,
    /// Active managed processes.
    #[serde(default)]
    pub active_processes: Vec<Process>,
    /// Current attachments (presence at the session level).
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    /// When the snapshot was generated.
    pub generated_at: DateTime<Utc>,
}
