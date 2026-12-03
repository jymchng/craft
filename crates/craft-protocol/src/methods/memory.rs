//! `memory.*` methods: agentic memory (WP12, `docs/api/requests.md`).
//!
//! Every method names a **context**: `session_id`, `workspace_id` or
//! `project_id` (at most one), or none. The context decides which scopes the
//! call may touch and the access it needs, checked on every call:
//!
//! | Context | Read needs | Write needs | Scopes |
//! |---|---|---|---|
//! | none | authenticated | authenticated | `user` (the caller's own) |
//! | `project_id` | project access | project owner or editor | `user`, `project` |
//! | `workspace_id` | access to its project | owner or editor of its project | `user`, `project`, `workspace` |
//! | `session_id` | session observer | session editor | `user`, the session's `project` and `workspace`, the session and its ancestors |
//!
//! An entry is addressed by `memory_id`, or by `name` with an optional
//! `scope` kind (the first match in the order `user`, `project`, `workspace`,
//! `session`, `agent`). An entry outside the context's scopes is
//! `not_found`.

use serde::{Deserialize, Serialize};

use super::is_false;
use crate::dto::{
    Memory, MemoryChange, MemoryFileDto, MemoryLinkRelation, MemoryRevisionInfo, MemoryScopeKind,
    MemorySummary, MemoryType,
};
use crate::ids::{MemoryId, ProjectId, SessionId, WorkspaceId};
use crate::pagination::{PageInfo, PageRequest};

/// The context of a memory call (at most one member).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryContextParams {
    /// A session: its project, workspace, itself and its ancestors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// A workspace: its project and itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    /// A project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
}

/// Which entry a call addresses: `memory_id`, or `name` (plus an optional
/// `scope` kind).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryTargetParams {
    /// By id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_id: Option<MemoryId>,
    /// By name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// With `name`: restrict to one scope kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<MemoryScopeKind>,
}

wire_enum!(
    /// Status filter of `memory.list`.
    MemoryStatusFilter {
        /// Active entries (default).
        Active => "active",
        /// Tombstones.
        Deleted => "deleted",
        /// Both.
        Any => "any",
    }
);

fn default_status() -> MemoryStatusFilter {
    MemoryStatusFilter::Active
}

/// Params of `memory.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryListParams {
    /// Context.
    #[serde(flatten)]
    pub context: MemoryContextParams,
    /// Scope kinds to include (default: every scope of the context).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<MemoryScopeKind>,
    /// Types to include (default: all).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<MemoryType>,
    /// Status filter (default `active`).
    #[serde(default = "default_status")]
    pub status: MemoryStatusFilter,
    /// Pagination (creation order).
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `memory.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryListResult {
    /// Entries without bodies.
    pub items: Vec<MemorySummary>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `memory.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryGetParams {
    /// Context.
    #[serde(flatten)]
    pub context: MemoryContextParams,
    /// Entry.
    #[serde(flatten)]
    pub target: MemoryTargetParams,
    /// A past revision (default: the current one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
}

/// Result of methods returning one entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryResult {
    /// The entry.
    pub memory: Memory,
}

/// An explicit edge in `memory.save`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLinkParam {
    /// Target name.
    pub to: String,
    /// Kind (default `related`).
    #[serde(default = "default_relation")]
    pub relation: MemoryLinkRelation,
}

fn default_relation() -> MemoryLinkRelation {
    MemoryLinkRelation::Related
}

/// Params of `memory.save`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySaveParams {
    /// Context.
    #[serde(flatten)]
    pub context: MemoryContextParams,
    /// Slug name (`[a-z0-9-]{1,64}`).
    pub name: String,
    /// Type.
    #[serde(rename = "type")]
    pub memory_type: MemoryType,
    /// One-line hook (at most 200 characters).
    pub description: String,
    /// Markdown body (at most 16 KiB).
    pub body: String,
    /// Scope kind (default: `user` for `type: user`, `project` otherwise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<MemoryScopeKind>,
    /// Explicit edges.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<MemoryLinkParam>,
}

/// Result of `memory.save`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySaveResult {
    /// The new entry.
    pub memory: Memory,
    /// Advice when the scope's index is near or over its caps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_guidance: Option<String>,
}

/// Replace one unique occurrence in the body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryStrReplace {
    /// Text that occurs exactly once.
    pub old: String,
    /// Replacement.
    pub new: String,
}

/// Insert text after a line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryInsert {
    /// Line number (0 inserts at the top).
    pub line: u32,
    /// Text.
    pub text: String,
}

/// Params of `memory.update` (patch semantics; at most one body edit).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryUpdateParams {
    /// Context.
    #[serde(flatten)]
    pub context: MemoryContextParams,
    /// Entry.
    #[serde(flatten)]
    pub target: MemoryTargetParams,
    /// Precondition (`session_conflict` / `revision_conflict` on mismatch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u32>,
    /// New name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_name: Option<String>,
    /// New description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// New body (replaces it whole).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Replace one unique occurrence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub str_replace: Option<MemoryStrReplace>,
    /// Insert text after a line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insert: Option<MemoryInsert>,
}

/// Params of `memory.delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryDeleteParams {
    /// Context.
    #[serde(flatten)]
    pub context: MemoryContextParams,
    /// Entry.
    #[serde(flatten)]
    pub target: MemoryTargetParams,
    /// Precondition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u32>,
    /// Why (kept in the history; at most 200 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Params of `memory.restore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRestoreParams {
    /// Context.
    #[serde(flatten)]
    pub context: MemoryContextParams,
    /// Entry (a deleted entry is found by name too).
    #[serde(flatten)]
    pub target: MemoryTargetParams,
    /// The revision whose content becomes current again.
    pub from_revision: u32,
    /// Precondition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u32>,
}

/// Params of `memory.revisions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRevisionsParams {
    /// Context.
    #[serde(flatten)]
    pub context: MemoryContextParams,
    /// Entry.
    #[serde(flatten)]
    pub target: MemoryTargetParams,
}

/// Result of `memory.revisions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRevisionsResult {
    /// Revisions, oldest first.
    pub items: Vec<MemoryRevisionInfo>,
}

/// Params of `memory.link`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLinkParams {
    /// Context.
    #[serde(flatten)]
    pub context: MemoryContextParams,
    /// The entry the edge starts at.
    #[serde(flatten)]
    pub target: MemoryTargetParams,
    /// Target name (it may not exist yet).
    pub to: String,
    /// Kind (default `related`).
    #[serde(default = "default_relation")]
    pub relation: MemoryLinkRelation,
    /// Remove the edge instead of adding it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub remove: bool,
}

fn default_change_limit() -> u32 {
    100
}

/// Params of `memory.changes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryChangesParams {
    /// Context.
    #[serde(flatten)]
    pub context: MemoryContextParams,
    /// Cursor: changes after this sequence (0 for the start).
    #[serde(default)]
    pub since: u64,
    /// Page size (1 to 500, default 100).
    #[serde(default = "default_change_limit")]
    pub limit: u32,
}

/// Result of `memory.changes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryChangesResult {
    /// Changes of the context's scopes after `since`, in order.
    pub changes: Vec<MemoryChange>,
    /// The cursor for the next call.
    pub next_since: u64,
    /// The feed head observed.
    pub head: u64,
    /// More changes follow immediately.
    pub has_more: bool,
}

fn default_export_scope() -> MemoryScopeKind {
    MemoryScopeKind::Project
}

/// Params of `memory.export`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryExportParams {
    /// Context.
    #[serde(flatten)]
    pub context: MemoryContextParams,
    /// The one scope to export (default `project`).
    #[serde(default = "default_export_scope")]
    pub scope: MemoryScopeKind,
}

/// Result of `memory.export`: the Claude Code layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryExportResult {
    /// `MEMORY.md` first, then one file per active entry in name order.
    pub files: Vec<MemoryFileDto>,
}

wire_enum!(
    /// What `memory.import` does with a name that is already active.
    MemoryImportConflict {
        /// Keep the existing entry (default).
        Skip => "skip",
        /// Overwrite its description and body.
        Update => "update",
    }
);

fn default_conflict() -> MemoryImportConflict {
    MemoryImportConflict::Skip
}

/// Params of `memory.import`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryImportParams {
    /// Context.
    #[serde(flatten)]
    pub context: MemoryContextParams,
    /// Files of the layout (`MEMORY.md` is accepted and ignored).
    pub files: Vec<MemoryFileDto>,
    /// Target scope for every file (default: `user` for `type: user`,
    /// `project` otherwise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<MemoryScopeKind>,
    /// Name clashes (default `skip`).
    #[serde(default = "default_conflict")]
    pub on_conflict: MemoryImportConflict,
}

wire_enum!(
    /// What happened to one imported file.
    MemoryImportOutcome {
        /// A new entry.
        Created => "created",
        /// A new revision of an existing entry.
        Updated => "updated",
        /// The existing entry already had this content.
        Unchanged => "unchanged",
        /// Not imported (index file, name clash, duplicate).
        Skipped => "skipped",
        /// Refused (parse error, secret, size, scope).
        Failed => "failed",
    }
);

/// The result of one imported file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryImportItem {
    /// File name.
    pub path: String,
    /// Outcome.
    pub outcome: MemoryImportOutcome,
    /// Entry created, updated or clashing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_id: Option<MemoryId>,
    /// Its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Why it was skipped or refused (never quotes file content).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Result of `memory.import`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryImportResult {
    /// One item per file, in request order.
    pub items: Vec<MemoryImportItem>,
    /// Entries created.
    pub created: u32,
    /// Entries updated.
    pub updated: u32,
    /// Files skipped or unchanged.
    pub skipped: u32,
    /// Files refused.
    pub failed: u32,
}
