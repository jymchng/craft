//! Agentic memory DTOs (WP12, `docs/api/requests.md` "memory.*").
//!
//! A memory **entry** is one fact the model or a person saved: a slug `name`,
//! a `type`, a one-line `description` (the index hook), a Markdown `body`,
//! links and checkable claims. Entries are revisioned; a delete is a
//! tombstone revision, a restore copies an older revision, and history is
//! never rewritten. Memory text is model-written and may derive from
//! untrusted tool output: clients render it as untrusted content.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ids::{MemoryId, SessionId, ToolExecutionId, TurnId};

wire_enum!(
    /// What kind of fact an entry holds.
    MemoryType {
        /// About the user (role, expertise, preferences).
        User => "user",
        /// Guidance the user gave about how to work.
        Feedback => "feedback",
        /// Facts about the project not derivable from the repository.
        Project => "project",
        /// Pointers to external resources.
        Reference => "reference",
    }
);

wire_enum!(
    /// Who shares an entry.
    MemoryScopeKind {
        /// The user, across projects.
        User => "user",
        /// Every session of the project.
        Project => "project",
        /// Sessions of one workspace.
        Workspace => "workspace",
        /// One session and its descendants.
        Session => "session",
        /// Sessions running one agent profile.
        Agent => "agent",
    }
);

wire_enum!(
    /// Status of an entry.
    MemoryStatus {
        /// Indexed and recallable.
        Active => "active",
        /// Tombstone: hidden from the index; history kept; restorable.
        Deleted => "deleted",
    }
);

wire_enum!(
    /// Kind of an edge between entries.
    MemoryLinkRelation {
        /// Related.
        Related => "related",
        /// The source replaces the target.
        Supersedes => "supersedes",
        /// The source contradicts the target.
        Contradicts => "contradicts",
    }
);

wire_enum!(
    /// Where an edge comes from.
    MemoryLinkSource {
        /// A `[[name]]` in the body.
        Body => "body",
        /// `memory.link`.
        Explicit => "explicit",
    }
);

wire_enum!(
    /// Who wrote a revision.
    MemoryActor {
        /// The model, through the `memory` tool.
        Model => "model",
        /// A person, through a client.
        User => "user",
        /// `memory.import`.
        Import => "import",
    }
);

wire_enum!(
    /// What a change did.
    MemoryChangeKind {
        /// Revision 1.
        Created => "created",
        /// Content change.
        Updated => "updated",
        /// Tombstone.
        Deleted => "deleted",
        /// Copy of an older revision (also un-deletes).
        Restored => "restored",
        /// Marked verified (no new revision).
        Verified => "verified",
    }
);

wire_enum!(
    /// Kind of a checkable claim.
    MemoryClaimKind {
        /// A workspace-relative path.
        Path => "path",
        /// An identifier or flag.
        Symbol => "symbol",
    }
);

wire_enum!(
    /// Latest check of a claim.
    MemoryClaimResult {
        /// Found.
        Found => "found",
        /// Not found.
        Missing => "missing",
        /// The path leaves the workspace.
        OutsideWorkspace => "outside_workspace",
        /// Not checked yet.
        Unchecked => "unchecked",
    }
);

/// A concrete scope: its kind and its owner key (the owner's id, or
/// `<owner id>/<agent>` for the agent scope).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MemoryScopeRef {
    /// Kind.
    pub kind: MemoryScopeKind,
    /// Owner key.
    pub id: String,
}

/// Provenance of a revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryOrigin {
    /// Writer.
    pub actor: MemoryActor,
    /// Session that wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Turn that wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Tool execution that wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Untrusted-output tools the writing turn had used: the content may
    /// derive from injected text. Clients flag such revisions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tainted_by: Vec<String>,
}

/// An edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLink {
    /// Target name (it may not exist yet).
    pub to: String,
    /// Kind.
    pub relation: MemoryLinkRelation,
    /// Source.
    pub source: MemoryLinkSource,
}

/// A claim the body makes and its latest check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryClaim {
    /// Kind.
    pub kind: MemoryClaimKind,
    /// The path or identifier.
    pub value: String,
    /// Latest check (absent when never checked).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<MemoryClaimResult>,
    /// When it was checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<DateTime<Utc>>,
}

/// An entry without its body (listings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySummary {
    /// Identity (stable across renames).
    pub memory_id: MemoryId,
    /// Scope (fixed for the entry's life).
    pub scope: MemoryScopeRef,
    /// Slug name, unique among active entries of the scope.
    pub name: String,
    /// Type.
    #[serde(rename = "type")]
    pub memory_type: MemoryType,
    /// One-line hook (untrusted text).
    pub description: String,
    /// Status.
    pub status: MemoryStatus,
    /// Current revision (from 1); `expected_revision` in writes.
    pub revision: u32,
    /// Change-feed sequence of the latest change.
    pub change_seq: u64,
    /// When revision 1 was written.
    pub created_at: DateTime<Utc>,
    /// When the current revision was written.
    pub modified_at: DateTime<Utc>,
    /// When the content was last confirmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_at: Option<DateTime<Utc>>,
    /// Who wrote the current revision.
    pub origin: MemoryOrigin,
}

/// An entry with its body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    /// Everything but the body.
    #[serde(flatten)]
    pub summary: MemorySummary,
    /// Markdown body (untrusted text).
    pub body: String,
    /// Edges.
    #[serde(default)]
    pub links: Vec<MemoryLink>,
    /// Claims with their latest checks.
    #[serde(default)]
    pub claims: Vec<MemoryClaim>,
}

/// One revision in a history listing (no body: fetch it with `memory.get`
/// and `revision`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRevisionInfo {
    /// Entry.
    pub memory_id: MemoryId,
    /// Revision number.
    pub revision: u32,
    /// What produced it.
    pub change: MemoryChangeKind,
    /// Status at this revision.
    pub status: MemoryStatus,
    /// Name at this revision.
    pub name: String,
    /// Type at this revision.
    #[serde(rename = "type")]
    pub memory_type: MemoryType,
    /// Description at this revision.
    pub description: String,
    /// SHA-256 of the content (equal content, equal hash).
    pub content_sha256: String,
    /// Change-feed sequence.
    pub change_seq: u64,
    /// Writer.
    pub origin: MemoryOrigin,
    /// Why (delete reason).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When.
    pub recorded_at: DateTime<Utc>,
}

/// One record of the change feed (never a body).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryChange {
    /// Global, strictly increasing sequence.
    pub seq: u64,
    /// Entry.
    pub memory_id: MemoryId,
    /// Revision after the change.
    pub revision: u32,
    /// Kind.
    pub kind: MemoryChangeKind,
    /// Scope.
    pub scope: MemoryScopeRef,
    /// Name after the change.
    pub name: String,
    /// When.
    pub at: DateTime<Utc>,
}

/// One file of the Claude Code memory layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryFileDto {
    /// File name (`MEMORY.md` or `<name>.md`; never a directory).
    pub path: String,
    /// UTF-8 content.
    pub content: String,
}
