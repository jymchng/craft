//! Payloads of the checkpoint-and-rewind family: `session.rewound`,
//! `files.restored` and `snapshot.pruned` (ADR 0021,
//! `docs/architecture/checkpoints-and-rewind.md`).
//!
//! Re-exported from [`super::payloads`]; the evolution rules stated there
//! apply unchanged (additive-optional within a version; no secrets). Paths are
//! workspace-relative, `/`-separated, and never contain file content.

use serde::{Deserialize, Serialize};

use crate::ids::{SessionId, TurnId};

/// What a rewind restores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RewindMode {
    /// Files only; the conversation is left as it is.
    Code,
    /// The conversation only (a non-destructive fork); files are left alone.
    Conversation,
    /// Both.
    Both,
}

impl RewindMode {
    /// Whether files are restored.
    #[must_use]
    pub const fn restores_code(self) -> bool {
        matches!(self, Self::Code | Self::Both)
    }

    /// Whether the conversation is rewound.
    #[must_use]
    pub const fn rewinds_conversation(self) -> bool {
        matches!(self, Self::Conversation | Self::Both)
    }

    /// Stable lowercase name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Conversation => "conversation",
            Self::Both => "both",
        }
    }
}

/// Which side of the target turn the rewind lands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RewindBoundary {
    /// Keep the target turn; undo everything after it (the default).
    #[default]
    After,
    /// Undo the target turn too: the state just before its prompt was sent
    /// (Claude Code's "restore to the point before you sent this message").
    Before,
}

impl RewindBoundary {
    /// Stable lowercase name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::After => "after",
            Self::Before => "before",
        }
    }
}

/// `session.rewound` (emitted on the **source** session).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRewoundPayload {
    /// Opaque identifier of the rewind operation (`rwd_...`).
    pub rewind_id: String,
    /// The turn the rewind is relative to.
    pub to_turn_id: TurnId,
    /// Which side of `to_turn_id`.
    #[serde(default)]
    pub boundary: RewindBoundary,
    /// What was rewound.
    pub mode: RewindMode,
    /// The fork that carries the rewound conversation, when the mode includes
    /// the conversation.
    #[serde(default)]
    pub forked_session_id: Option<SessionId>,
    /// Files written back or removed.
    #[serde(default)]
    pub files_restored: u32,
    /// Files changed outside Craft since the snapshot.
    #[serde(default)]
    pub conflicts: u32,
    /// Whether conflicts were overwritten on request.
    #[serde(default)]
    pub forced: bool,
}

/// What happened to one restored path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileRestoreAction {
    /// The file existed before and was written back with its old bytes.
    Rewritten,
    /// The file was created after the boundary and was removed.
    Deleted,
    /// The file was deleted after the boundary and was recreated.
    Recreated,
}

/// One restored path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoredFile {
    /// Workspace-relative path.
    pub path: String,
    /// What was done.
    pub action: FileRestoreAction,
}

/// `files.restored` (emitted on the source session after a code rewind).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesRestoredPayload {
    /// The rewind operation.
    pub rewind_id: String,
    /// The turn the rewind is relative to.
    pub to_turn_id: TurnId,
    /// Restored paths (at most [`FilesRestoredPayload::MAX_LISTED`]).
    #[serde(default)]
    pub files: Vec<RestoredFile>,
    /// Restored paths not listed because of the cap.
    #[serde(default)]
    pub omitted: u32,
    /// Paths that could not be restored (over the size cap, pruned, a
    /// symlink, outside the workspace).
    #[serde(default)]
    pub not_restorable: u32,
    /// Conflicting paths overwritten because the caller forced the rewind.
    #[serde(default)]
    pub forced_conflicts: u32,
    /// The rewind covered a turn that ran a shell command: changes made by
    /// it are not restored.
    #[serde(default)]
    pub shell_caveat: bool,
}

impl FilesRestoredPayload {
    /// Most paths listed in one event.
    pub const MAX_LISTED: usize = 200;
}

/// Why snapshots were pruned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotPruneReason {
    /// The session kept more turns with snapshots than allowed.
    TurnLimit,
    /// The session's snapshot bytes exceeded the budget.
    ByteLimit,
}

/// `snapshot.pruned`: file snapshots of the oldest turns were dropped by
/// retention; those turns can no longer be restored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotPrunedPayload {
    /// Turns whose snapshots were dropped, oldest first.
    pub turn_ids: Vec<TurnId>,
    /// Snapshot records marked pruned.
    pub snapshots: u32,
    /// Pre-image bytes released.
    pub bytes: u64,
    /// The limit that triggered the pruning.
    pub reason: SnapshotPruneReason,
}
