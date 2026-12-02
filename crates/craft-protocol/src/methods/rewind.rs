//! Checkpoints and rewind (ADR 0021): `session.rewind`,
//! `session.checkpoints.list` and `files.changed`.
//!
//! A *checkpoint* here is a user turn: the state of the workspace files and of
//! the conversation just after (or just before) that turn. Files are restored
//! from pre-images the daemon recorded before every file-mutating tool call;
//! changes made by shell commands are not restorable and the affected turns
//! are flagged.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::is_false;
use crate::dto::TurnStatus;
use crate::ids::{SessionId, TurnId};

wire_enum!(
    /// What `session.rewind` restores.
    RewindMode {
        /// Files only.
        Code => "code",
        /// The conversation only (a non-destructive fork of the session).
        Conversation => "conversation",
        /// Files and conversation.
        Both => "both",
    }
);

wire_enum!(
    /// Which side of the target turn a rewind lands on.
    RewindBoundary {
        /// Keep the target turn; undo every later turn (default).
        After => "after",
        /// Undo the target turn too: the state just before its prompt.
        Before => "before",
    }
);

fn default_boundary() -> RewindBoundary {
    RewindBoundary::After
}

wire_enum!(
    /// What restoring does to one path.
    FileRestoreAction {
        /// Written back with its earlier content.
        Rewritten => "rewritten",
        /// Created after the boundary; removed.
        Deleted => "deleted",
        /// Deleted after the boundary; recreated with its earlier mode.
        Recreated => "recreated",
    }
);

wire_enum!(
    /// Status of one path in a rewind.
    FileRestoreStatus {
        /// Would be restored (dry run, or the rewind was refused).
        Planned => "planned",
        /// Restored.
        Restored => "restored",
        /// Already in its restored state.
        Unchanged => "unchanged",
        /// Changed outside Craft since the snapshot.
        Conflict => "conflict",
        /// The pre-image cannot be restored (size cap, retention, policy).
        NotRestorable => "not_restorable",
        /// Never written: the path is now a symlink or a directory, or unsafe.
        Blocked => "blocked",
        /// Restoring failed.
        Failed => "failed",
    }
);

wire_enum!(
    /// Net change of a file over the reported turns.
    FileChangeKind {
        /// Did not exist before.
        Created => "created",
        /// Existed before and after.
        Modified => "modified",
        /// Existed before, gone after.
        Deleted => "deleted",
    }
);

/// Params of `session.rewind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRewindParams {
    /// Session to rewind.
    pub session_id: SessionId,
    /// Target turn.
    pub to_turn_id: TurnId,
    /// What to restore.
    pub mode: RewindMode,
    /// Side of the target turn (default `after`).
    #[serde(default = "default_boundary")]
    pub boundary: RewindBoundary,
    /// Overwrite files that changed outside Craft since the snapshot.
    #[serde(default, skip_serializing_if = "is_false")]
    pub force: bool,
    /// Interrupt a running turn first instead of failing with
    /// `session_conflict`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub interrupt: bool,
    /// Compute and return the plan without changing anything.
    #[serde(default, skip_serializing_if = "is_false")]
    pub dry_run: bool,
}

/// One path of a rewind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRestore {
    /// Workspace-relative, `/`-separated path.
    pub path: String,
    /// What restoring does (absent when nothing is to be done).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<FileRestoreAction>,
    /// Status.
    pub status: FileRestoreStatus,
    /// Why, for conflicts and refusals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Result of `session.rewind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRewindResult {
    /// The rewind operation (absent for a dry run and for a refusal).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rewind_id: Option<String>,
    /// Whether anything was changed. `false` for a dry run and when conflicts
    /// refused the rewind (send again with `force` to overwrite them).
    pub applied: bool,
    /// The new session that carries the rewound conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_session_id: Option<SessionId>,
    /// Per-path plan or result, newest change first.
    #[serde(default)]
    pub files: Vec<FileRestore>,
    /// Number of conflicting paths.
    #[serde(default)]
    pub conflicts: u32,
    /// An undone turn ran a shell command; its changes are not restored.
    #[serde(default)]
    pub shell_caveat: bool,
    /// The target turn's prompt, for boundary `before` (clients put it back
    /// into their composer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

/// Params of `session.checkpoints.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCheckpointsListParams {
    /// Session.
    pub session_id: SessionId,
}

/// A user turn as a rewind point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnCheckpoint {
    /// Turn.
    pub turn_id: TurnId,
    /// 1-based position in the session.
    pub ordinal: u64,
    /// Turn status.
    pub status: TurnStatus,
    /// Prompt preview (at most 200 characters, one line).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// When the turn was created.
    pub created_at: DateTime<Utc>,
    /// Distinct files changed by the turn's file tools.
    #[serde(default)]
    pub files_changed: u32,
    /// ...of which created.
    #[serde(default)]
    pub files_created: u32,
    /// ...of which deleted.
    #[serde(default)]
    pub files_deleted: u32,
    /// Files whose pre-image cannot be restored.
    #[serde(default)]
    pub not_restorable: u32,
    /// The turn ran a shell command; changes it made are not restorable.
    #[serde(default)]
    pub shell_caveat: bool,
}

/// Result of `session.checkpoints.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCheckpointsListResult {
    /// User turns, oldest first.
    pub items: Vec<TurnCheckpoint>,
}

/// Params of `files.changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesChangedParams {
    /// Session.
    pub session_id: SessionId,
    /// Only this turn (default: the whole session).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
}

/// One changed file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    /// Workspace-relative path.
    pub path: String,
    /// Net change.
    pub change: FileChangeKind,
    /// Turns that changed it, in order.
    pub turn_ids: Vec<TurnId>,
    /// Why it cannot be restored, if it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_restorable: Option<String>,
}

/// Result of `files.changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesChangedResult {
    /// Changed files, sorted by path.
    pub files: Vec<ChangedFile>,
    /// A reported turn ran a shell command (changes may be missing here).
    #[serde(default)]
    pub shell_caveat: bool,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rewind_params_default_to_after_and_omit_false_flags() {
        let p: SessionRewindParams = serde_json::from_value(json!({
            "session_id": "ses_01926f1c-3b7a-7d2e-8c11-5a4b9e0f7d21",
            "to_turn_id": "trn_01926f1c-3b7a-7d2e-8c11-5a4b9e0f7d21",
            "mode": "code",
        }))
        .unwrap();
        assert_eq!(p.boundary, RewindBoundary::After);
        assert!(!p.force && !p.interrupt && !p.dry_run);
        let v = serde_json::to_value(&p).unwrap();
        assert!(v.get("force").is_none());
        assert_eq!(v["boundary"], "after");
    }

    #[test]
    fn unknown_modes_from_newer_servers_are_tolerated() {
        let m: RewindMode = serde_json::from_value(json!("summarize")).unwrap();
        assert_eq!(m, RewindMode::Unknown);
    }
}
