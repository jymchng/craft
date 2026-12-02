//! Payloads of `session.rewound`, `files.restored` and `snapshot.pruned`
//! (ADR 0018). Self-contained: built from the event alone.

use serde::{Deserialize, Serialize};

use crate::ids::{SessionId, TurnId};
use crate::methods::{FileRestoreAction, RewindBoundary, RewindMode};

wire_enum!(
    /// Why file snapshots were pruned.
    SnapshotPruneReason {
        /// The session kept more turns with snapshots than allowed.
        TurnLimit => "turn_limit",
        /// The session's snapshot bytes exceeded the budget.
        ByteLimit => "byte_limit",
    }
);

/// Payload of `session.rewound` (on the source session).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRewoundPayload {
    /// The rewind operation (`rwd_...`).
    pub rewind_id: String,
    /// The target turn.
    pub to_turn_id: TurnId,
    /// Side of the target turn.
    pub boundary: RewindBoundary,
    /// What was rewound.
    pub mode: RewindMode,
    /// The fork carrying the rewound conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_session_id: Option<SessionId>,
    /// Files written back or removed.
    #[serde(default)]
    pub files_restored: u32,
    /// Files changed outside Craft.
    #[serde(default)]
    pub conflicts: u32,
    /// Conflicts were overwritten on request.
    #[serde(default)]
    pub forced: bool,
}

/// One restored path in `files.restored`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoredFile {
    /// Workspace-relative path.
    pub path: String,
    /// What was done.
    pub action: FileRestoreAction,
}

/// Payload of `files.restored`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesRestoredPayload {
    /// The rewind operation.
    pub rewind_id: String,
    /// The target turn.
    pub to_turn_id: TurnId,
    /// Restored paths (at most 200).
    #[serde(default)]
    pub files: Vec<RestoredFile>,
    /// Restored paths not listed.
    #[serde(default)]
    pub omitted: u32,
    /// Paths that could not be restored.
    #[serde(default)]
    pub not_restorable: u32,
    /// Conflicting paths overwritten on request.
    #[serde(default)]
    pub forced_conflicts: u32,
    /// An undone turn ran a shell command; its changes are not restored.
    #[serde(default)]
    pub shell_caveat: bool,
}

/// Payload of `snapshot.pruned`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotPrunedPayload {
    /// Turns whose snapshots were dropped, oldest first.
    pub turn_ids: Vec<TurnId>,
    /// Snapshot records pruned.
    pub snapshots: u32,
    /// Pre-image bytes released.
    pub bytes: u64,
    /// The limit that triggered the pruning.
    pub reason: SnapshotPruneReason,
}
