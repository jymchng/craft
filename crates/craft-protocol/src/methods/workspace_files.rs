//! Read-only views of a session's workspace: `workspace.list_files`,
//! `workspace.status` and `workspace.diff`.
//!
//! All three are addressed by `session_id` and need **observer** access to the
//! session: they show the workspace the session works in. The daemon answers
//! them through the workspace's executor and its path policy (sensitive paths
//! such as `.env` or private keys are never listed or diffed), never by reading
//! the host file system from the server.

use serde::{Deserialize, Serialize};

use crate::ids::SessionId;
use crate::pagination::{PageInfo, PageRequest};

/// Params of `workspace.list_files`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceListFilesParams {
    /// Session whose workspace is listed.
    pub session_id: SessionId,
    /// Only paths starting with this `/`-separated prefix (relative to the
    /// workspace root). Matching is case-sensitive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// Only paths matching this glob: `*` and `?` stay within one path
    /// segment, `**` spans segments (`src/**/*.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glob: Option<String>,
    /// Match `glob` ignoring ASCII and Unicode case (`*readme*` finds
    /// `README.md`). Default `false`; `prefix` stays case-sensitive.
    #[serde(default, skip_serializing_if = "crate::methods::is_false")]
    pub case_insensitive: bool,
    /// Also list directories (derived from the listed files). Default: files
    /// only.
    #[serde(default, skip_serializing_if = "crate::methods::is_false")]
    pub include_directories: bool,
    /// Pagination (sorted by path; the cursor is bound to the same filter).
    #[serde(flatten)]
    pub page: PageRequest,
}

wire_enum!(
    /// Kind of a listed workspace entry.
    WorkspaceEntryKind {
        /// Regular file.
        File => "file",
        /// Directory.
        Directory => "directory",
        /// Symbolic link (never followed).
        Symlink => "symlink",
    }
);

wire_enum!(
    /// How a listing was produced.
    FileListingSource {
        /// `git ls-files`: tracked plus untracked, non-ignored files
        /// (`.gitignore`, `.git/info/exclude` and the global excludes apply).
        Git => "git",
        /// A bounded directory walk (the workspace is not a git repository).
        Walk => "walk",
    }
);

/// One listed entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileEntry {
    /// `/`-separated path relative to the workspace root.
    pub path: String,
    /// Kind.
    pub kind: WorkspaceEntryKind,
    /// Size in bytes, when the listing source reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

/// Result of `workspace.list_files`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceListFilesResult {
    /// Entries of this page, sorted by path.
    pub items: Vec<WorkspaceFileEntry>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
    /// How the listing was produced.
    pub source: FileListingSource,
    /// The workspace holds more files than the daemon scans per request; some
    /// paths are missing. Narrow the `prefix` to see them.
    #[serde(default, skip_serializing_if = "crate::methods::is_false")]
    pub truncated: bool,
}

/// Params of `workspace.status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceStatusParams {
    /// Session whose workspace is inspected.
    pub session_id: SessionId,
}

wire_enum!(
    /// How a file differs from `HEAD`.
    WorkspaceChangeKind {
        /// New file (staged).
        Added => "added",
        /// Content changed.
        Modified => "modified",
        /// Removed.
        Deleted => "deleted",
        /// Moved (`original_path` is set).
        Renamed => "renamed",
        /// Copied (`original_path` is set).
        Copied => "copied",
        /// File type changed (for example file to symlink).
        TypeChanged => "type_changed",
        /// Not tracked by git and not ignored.
        Untracked => "untracked",
        /// Merge conflict.
        Conflicted => "conflicted",
    }
);

/// One changed file in `workspace.status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileStatus {
    /// Path relative to the workspace root.
    pub path: String,
    /// Previous path for renames and copies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_path: Option<String>,
    /// Overall change.
    pub change: WorkspaceChangeKind,
    /// The change (or part of it) is staged in the index.
    #[serde(default, skip_serializing_if = "crate::methods::is_false")]
    pub staged: bool,
    /// The working tree differs from the index.
    #[serde(default, skip_serializing_if = "crate::methods::is_false")]
    pub unstaged: bool,
}

/// Result of `workspace.status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceStatusResult {
    /// Checked-out branch (absent when detached).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// `HEAD` commit (absent on an unborn branch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// Upstream branch, when configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    /// Commits ahead of the upstream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ahead: Option<u32>,
    /// Commits behind the upstream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind: Option<u32>,
    /// No changed or untracked files.
    pub clean: bool,
    /// Changed files, sorted by path.
    #[serde(default)]
    pub files: Vec<WorkspaceFileStatus>,
}

/// Params of `workspace.diff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceDiffParams {
    /// Session whose workspace is diffed.
    pub session_id: SessionId,
    /// Restrict to these workspace-relative paths (default: everything).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Include untracked files as additions (default `true`).
    #[serde(default = "default_true")]
    pub include_untracked: bool,
    /// Maximum bytes of diff text per file (server default 64 KiB, clamped to
    /// 256 KiB). Longer diffs are cut and flagged `truncated`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes_per_file: Option<u64>,
}

fn default_true() -> bool {
    true
}

/// One file of `workspace.diff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileDiff {
    /// Path relative to the workspace root.
    pub path: String,
    /// Previous path for renames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_path: Option<String>,
    /// Change.
    pub change: WorkspaceChangeKind,
    /// Added lines (absent for binary files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additions: Option<u64>,
    /// Deleted lines (absent for binary files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<u64>,
    /// Binary content: no text diff.
    #[serde(default, skip_serializing_if = "crate::methods::is_false")]
    pub binary: bool,
    /// Unified diff text of this file (secrets redacted). Absent for binary
    /// files and when the total size budget was exhausted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// `diff` was cut at the size cap (or omitted for lack of budget).
    #[serde(default, skip_serializing_if = "crate::methods::is_false")]
    pub truncated: bool,
}

/// Result of `workspace.diff`: the working tree (staged and unstaged changes,
/// plus untracked files when asked) against `HEAD`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceDiffResult {
    /// What the diff compares against: a commit id, or `empty` on an unborn
    /// branch.
    pub base: String,
    /// Changed files, sorted by path.
    #[serde(default)]
    pub files: Vec<WorkspaceFileDiff>,
    /// Total added lines (binary files excluded).
    pub additions: u64,
    /// Total deleted lines (binary files excluded).
    pub deletions: u64,
    /// Some file text was cut or omitted because of the size caps.
    #[serde(default, skip_serializing_if = "crate::methods::is_false")]
    pub truncated: bool,
}
