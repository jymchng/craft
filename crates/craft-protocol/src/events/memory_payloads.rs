//! Payloads of the `memory.*` events (WP12). Self-contained (built from the
//! event alone) and **metadata only**: ids, revisions, the scope, the slug
//! name and change-feed sequences, never a description or a body. Fetch
//! content with `memory.get` (`memory_id`, `revision`).

use serde::{Deserialize, Serialize};

use crate::dto::{
    MemoryActor, MemoryClaimKind, MemoryClaimResult, MemoryLinkRelation, MemoryScopeRef, MemoryType,
};
use crate::ids::{MemoryId, ToolExecutionId};

/// Payload of `memory.saved`, `memory.updated`, `memory.deleted` and
/// `memory.restored`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryChangedPayload {
    /// Entry.
    pub memory_id: MemoryId,
    /// The revision written.
    pub revision: u32,
    /// Scope.
    pub scope: MemoryScopeRef,
    /// Name after the change.
    pub name: String,
    /// Type after the change.
    #[serde(rename = "type")]
    pub memory_type: MemoryType,
    /// Change-feed sequence of the write: the memory watermark at which the
    /// change became visible.
    pub change_seq: u64,
    /// Writer.
    pub actor: MemoryActor,
    /// Tool execution that wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Untrusted-output tools the writing turn had used.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tainted_by: Vec<String>,
    /// `memory.restored`: the revision whose content was copied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_revision: Option<u32>,
}

/// Payload of `memory.linked`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLinkedPayload {
    /// The entry the edge starts at.
    pub memory_id: MemoryId,
    /// The revision written.
    pub revision: u32,
    /// Scope.
    pub scope: MemoryScopeRef,
    /// Name of the entry.
    pub name: String,
    /// Linked name.
    pub to: String,
    /// Kind of edge.
    pub relation: MemoryLinkRelation,
    /// Added (`true`) or removed.
    pub added: bool,
    /// Change-feed sequence of the write.
    pub change_seq: u64,
    /// Writer.
    pub actor: MemoryActor,
}

wire_enum!(
    /// How a recall was triggered.
    MemoryRecallTrigger {
        /// The model asked (`memory view` / `memory search`).
        Tool => "tool",
        /// The automatic recall before a turn.
        Auto => "auto",
    }
);

/// One recalled entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryRecallHit {
    /// Entry.
    pub memory_id: MemoryId,
    /// The revision placed in the prompt.
    pub revision: u32,
    /// Ranker score (comparable only within one recall).
    #[serde(default)]
    pub score: f64,
}

/// Payload of `memory.recalled`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryRecalledPayload {
    /// Tool or automatic.
    pub trigger: MemoryRecallTrigger,
    /// Entries, best first.
    pub hits: Vec<MemoryRecallHit>,
    /// The change-feed head the recall read at.
    pub memory_watermark: u64,
}

/// A claim in `memory.claim_failed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryClaimRef {
    /// Kind.
    pub kind: MemoryClaimKind,
    /// The path or identifier.
    pub value: String,
}

/// Payload of `memory.claim_failed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryClaimFailedPayload {
    /// Entry.
    pub memory_id: MemoryId,
    /// The revision checked.
    pub revision: u32,
    /// Name of the entry.
    pub name: String,
    /// The claim.
    pub claim: MemoryClaimRef,
    /// What the check found.
    pub result: MemoryClaimResult,
}
