//! Checkpoints (PRD §7.5).
//!
//! A checkpoint captures enough runtime state to resume work after a failure.
//! It is **not** a replacement for the event log: the log remains the source
//! of truth and a checkpoint records the sequence it corresponds to.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ids::{CheckpointId, RuntimeId, SessionId, TurnId};
use crate::sequence::{Generation, Sequence};

/// The boundary at which a checkpoint was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointKind {
    /// Before executing a turn.
    BeforeTurn,
    /// After receiving a model response.
    AfterModelResponse,
    /// Before executing a tool.
    BeforeTool,
    /// After a tool completed.
    AfterTool,
    /// After a permission was resolved.
    AfterPermissionResolution,
    /// After the turn completed.
    AfterTurn,
}

/// A recovery checkpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Identity.
    pub id: CheckpointId,
    /// Session.
    pub session_id: SessionId,
    /// Runtime that took it.
    #[serde(default)]
    pub runtime_id: Option<RuntimeId>,
    /// Runtime generation at that time.
    #[serde(default)]
    pub generation: Option<Generation>,
    /// Turn in progress.
    #[serde(default)]
    pub turn_id: Option<TurnId>,
    /// Boundary kind.
    pub kind: CheckpointKind,
    /// Last event sequence reflected in the checkpoint. Recovery replays
    /// events after this sequence.
    #[serde(default)]
    pub last_event_sequence: Option<Sequence>,
    /// Opaque, versioned runtime state. Must not contain secrets.
    #[serde(default)]
    pub state: serde_json::Value,
    /// Creation time.
    pub created_at: DateTime<Utc>,
}

impl Checkpoint {
    /// Create a checkpoint.
    #[must_use]
    pub fn new(
        session_id: SessionId,
        kind: CheckpointKind,
        last_event_sequence: Option<Sequence>,
        state: serde_json::Value,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            id: CheckpointId::new(),
            session_id,
            runtime_id: None,
            generation: None,
            turn_id: None,
            kind,
            last_event_sequence,
            state,
            created_at: now,
        }
    }

    /// Whether this checkpoint is at least as recent as `other` in event-log
    /// terms (by sequence, ties broken by creation time).
    #[must_use]
    pub fn is_at_least_as_recent_as(&self, other: &Checkpoint) -> bool {
        (self.last_event_sequence, self.created_at) >= (other.last_event_sequence, other.created_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;
    use chrono::Duration;

    #[test]
    fn recency_uses_sequence_first() {
        let s = SessionId::new();
        let a = Checkpoint::new(
            s,
            CheckpointKind::BeforeTurn,
            Some(Sequence::new(5).unwrap()),
            serde_json::json!({}),
            test_epoch() + Duration::seconds(100),
        );
        let b = Checkpoint::new(
            s,
            CheckpointKind::AfterTurn,
            Some(Sequence::new(9).unwrap()),
            serde_json::json!({}),
            test_epoch(),
        );
        assert!(b.is_at_least_as_recent_as(&a));
        assert!(!a.is_at_least_as_recent_as(&b));
        let none = Checkpoint::new(
            s,
            CheckpointKind::BeforeTurn,
            None,
            serde_json::json!(null),
            test_epoch(),
        );
        assert!(a.is_at_least_as_recent_as(&none));
    }

    #[test]
    fn serde_roundtrip() {
        let c = Checkpoint::new(
            SessionId::new(),
            CheckpointKind::AfterTool,
            Some(Sequence::FIRST),
            serde_json::json!({"cursor": 3}),
            test_epoch(),
        );
        let j = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Checkpoint>(&j).unwrap(), c);
    }
}
