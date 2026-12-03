//! Payloads of the agentic-memory family (WP12): `memory.saved`,
//! `memory.updated`, `memory.deleted`, `memory.restored`, `memory.linked`,
//! `memory.recalled` and `memory.claim_failed`
//! (`docs/architecture/memory.md` §11).
//!
//! Re-exported from [`super::payloads`]; the evolution rules stated there
//! apply unchanged (additive-optional within a version; no secrets).
//!
//! # Metadata only
//!
//! These events record the **act** of a memory change in the session that
//! made it. They carry ids, revisions, the scope, the slug name, the type and
//! change-feed sequences, and **never a description or a body**: memory text
//! is model-written, may derive from untrusted tool output and is fetched
//! through `memory.get` by callers that may read it. An event and the memory
//! revision it names together let a replay rebuild exactly what the session
//! saw: the entry at `(memory_id, revision)` is immutable, and
//! `MemoryRepository::list_as_of(scopes, watermark)` rebuilds the whole index
//! at a change-feed sequence.

use serde::{Deserialize, Serialize};

use crate::entities::{
    ClaimCheckResult, LinkRelation, MemoryActor, MemoryClaim, MemoryEntry, MemoryName, MemoryScope,
    MemoryScopeKind, MemoryType,
};
use crate::ids::{MemoryId, ToolExecutionId};
use crate::names::ToolId;

/// A scope as it appears in events and on the wire: its kind and its owner
/// key ([`MemoryScope::key`]: the owner's prefixed id, or
/// `<owner id>/<agent>` for the agent scope).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MemoryScopeRef {
    /// Kind.
    pub kind: MemoryScopeKind,
    /// Owner key.
    pub id: String,
}

impl From<&MemoryScope> for MemoryScopeRef {
    fn from(scope: &MemoryScope) -> Self {
        Self {
            kind: scope.kind(),
            id: scope.key(),
        }
    }
}

impl MemoryScopeRef {
    /// The concrete scope, when the key is well formed.
    pub fn to_scope(&self) -> Result<MemoryScope, crate::errors::ValidationError> {
        MemoryScope::from_key(self.kind, &self.id)
    }
}

/// `memory.saved`, `memory.updated`, `memory.deleted` and `memory.restored`:
/// one revision of an entry was written by this session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryChangedPayload {
    /// Entry.
    pub memory_id: MemoryId,
    /// The revision the change wrote.
    pub revision: u32,
    /// Scope of the entry.
    pub scope: MemoryScopeRef,
    /// Name after the change (a slug; never free text).
    pub name: MemoryName,
    /// Type after the change.
    #[serde(rename = "type")]
    pub memory_type: MemoryType,
    /// Change-feed sequence of the write. This is the **memory watermark** at
    /// which the change became visible: an index rebuilt with
    /// `list_as_of(scopes, change_seq)` contains this revision.
    pub change_seq: u64,
    /// Who wrote it.
    pub actor: MemoryActor,
    /// Tool execution that wrote it (the model's `memory` tool).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Untrusted-output tools the writing turn had used (the revision may
    /// derive from injected content).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tainted_by: Vec<ToolId>,
    /// For `memory.restored`: the revision whose content was copied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_revision: Option<u32>,
}

impl MemoryChangedPayload {
    /// The payload describing the current revision of `entry`.
    #[must_use]
    pub fn of(entry: &MemoryEntry) -> Self {
        Self {
            memory_id: entry.id,
            revision: entry.revision,
            scope: MemoryScopeRef::from(&entry.scope),
            name: entry.content.name.clone(),
            memory_type: entry.content.memory_type,
            change_seq: entry.change_seq,
            actor: entry.origin.actor,
            tool_execution_id: entry.origin.tool_execution_id,
            tainted_by: entry.origin.tainted_by.clone(),
            from_revision: None,
        }
    }

    /// Set the restore source.
    #[must_use]
    pub const fn restored_from(mut self, revision: u32) -> Self {
        self.from_revision = Some(revision);
        self
    }
}

/// `memory.linked`: an explicit edge was added to or removed from an entry
/// (the change is also a new revision of the entry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLinkedPayload {
    /// The entry the edge starts at.
    pub memory_id: MemoryId,
    /// The revision the change wrote.
    pub revision: u32,
    /// Scope of the entry.
    pub scope: MemoryScopeRef,
    /// Name of the entry.
    pub name: MemoryName,
    /// The linked name (it may not exist yet).
    pub to: MemoryName,
    /// Kind of edge.
    pub relation: LinkRelation,
    /// `true` when the edge was added, `false` when it was removed.
    pub added: bool,
    /// Change-feed sequence of the write (the memory watermark).
    pub change_seq: u64,
    /// Who wrote it.
    pub actor: MemoryActor,
}

/// How a recall was triggered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRecallTrigger {
    /// The model asked (`memory view` / `memory search`).
    Tool,
    /// The deterministic auto-recall before a turn.
    Auto,
}

/// One recalled entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryRecallHit {
    /// Entry.
    pub memory_id: MemoryId,
    /// The revision whose body was placed in the prompt.
    pub revision: u32,
    /// Ranker score (only comparable within one recall; `0` when unranked).
    #[serde(default)]
    pub score: f64,
}

/// `memory.recalled`: memory bodies were placed into this session's model
/// request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryRecalledPayload {
    /// Tool or automatic recall.
    pub trigger: MemoryRecallTrigger,
    /// The entries, best first.
    pub hits: Vec<MemoryRecallHit>,
    /// The change-feed head the recall read at: replay rebuilds the same
    /// selection with `list_as_of(scopes, memory_watermark)`.
    pub memory_watermark: u64,
}

/// `memory.claim_failed`: a path or symbol a memory asserts was not found
/// when the entry was recalled or verified. The entry is not changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryClaimFailedPayload {
    /// Entry.
    pub memory_id: MemoryId,
    /// The revision whose claim was checked.
    pub revision: u32,
    /// Name of the entry.
    pub name: MemoryName,
    /// The claim (a workspace-relative path or an identifier, never body
    /// text).
    pub claim: MemoryClaim,
    /// What the check found.
    pub result: ClaimCheckResult,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::ids::ProjectId;

    #[test]
    fn scope_ref_round_trips() {
        let scope = MemoryScope::Project {
            project_id: ProjectId::new(),
        };
        let r = MemoryScopeRef::from(&scope);
        assert_eq!(r.kind, MemoryScopeKind::Project);
        assert_eq!(r.to_scope().unwrap(), scope);
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json["kind"], "project");
    }
}
