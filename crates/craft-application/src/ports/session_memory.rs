//! Memory as the **execution plane** sees it (WP12 T4): the `memory` model
//! tool and the memory context contributors (index, auto-recall) call
//! [`SessionMemory`], never the store.
//!
//! The control plane implements the port
//! ([`SessionMemoryService`](crate::services::SessionMemoryService)) over the
//! [`MemoryService`](super::MemoryService), the [`MemorySearch`] index and the
//! session records; a worker process forwards it over the worker channel. The
//! caller only names its session and tool call ([`MemoryCallContext`]); the
//! scopes it may read and write and the provenance of its writes are resolved
//! by the control plane from durable records, never from model input.
//!
//! Claim checks need the workspace's files, so they run where the turn runs
//! (the [`ClaimProbe`] port, implemented over the workspace executor); their
//! results are recorded through the port
//! ([`MemoryRequest::RecordChecks`]).

use std::fmt::Debug;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::{
    ClaimCheckResult, LinkRelation, MemoryClaim, MemoryClaimCheck, MemoryEntry, MemoryName,
    MemoryScope, MemoryScopeKind, MemoryType,
};
use craft_domain::ids::{ExecutorId, MemoryId, SessionId, ToolExecutionId, TurnId};
use craft_domain::names::AgentId;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::memory::{MemoryPatch, MemorySave, MemoryServiceError, MemoryTarget};
use super::{PortError, PortErrorKind, PortResult};

// ---- search port -------------------------------------------------------------------------------

/// Most hits one search returns.
pub const MAX_SEARCH_LIMIT: u32 = 50;

/// A full-text query over active entries.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MemorySearchQuery {
    /// Scopes to search. **Empty means nothing** (unlike listings): a search
    /// always names the scopes its caller may read.
    pub scopes: Vec<MemoryScope>,
    /// Types to include; empty means all.
    pub types: Vec<MemoryType>,
    /// Terms (`craft_memory::search::query_terms`); a hit matches at least
    /// one. Stores drop terms that are not plain lowercase alphanumerics.
    pub terms: Vec<String>,
    /// Most hits (clamped to `1..=MAX_SEARCH_LIMIT`).
    pub limit: u32,
}

/// One ranked hit.
#[derive(Debug, Clone, PartialEq)]
pub struct MemorySearchHit {
    /// The entry (current, active).
    pub entry: MemoryEntry,
    /// Relevance; higher is better. Only comparable within one answer.
    pub score: f64,
}

/// Full-text search over the name, description and body of **active**
/// entries (SQLite FTS5, migration 0021, and an equivalent in-memory ranker).
///
/// Contract: hits are ordered by score (descending), then most recently
/// modified, then id, so an answer is a pure function of the stored state;
/// deleted entries never match; entries outside `scopes` never match.
#[async_trait]
pub trait MemorySearch: Send + Sync {
    /// Ranked hits for `query`.
    async fn search(&self, query: &MemorySearchQuery) -> PortResult<Vec<MemorySearchHit>>;
}

/// Clamp a search limit.
#[must_use]
pub fn clamp_search_limit(limit: u32) -> u32 {
    limit.clamp(1, MAX_SEARCH_LIMIT)
}

/// Order hits by the [`MemorySearch`] contract (score descending, then most
/// recently modified, then id).
pub fn sort_hits(hits: &mut [MemorySearchHit]) {
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.entry.modified_at.cmp(&a.entry.modified_at))
            .then_with(|| a.entry.id.cmp(&b.entry.id))
    });
}

// ---- claim probe -------------------------------------------------------------------------------

/// The workspace a claim is checked in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryWorkspace {
    /// Root as the executor sees it.
    pub root: String,
    /// Executor that owns it.
    pub executor_id: ExecutorId,
}

/// Checks path and symbol claims against a workspace, **read-only** and
/// bounded (implemented over the workspace executor by `craft-tools`).
#[async_trait]
pub trait ClaimProbe: Send + Sync + Debug {
    /// One result per claim, in order. Never fails: a check that cannot run
    /// is [`ClaimCheckResult::Unchecked`].
    async fn check(
        &self,
        workspace: &MemoryWorkspace,
        claims: &[MemoryClaim],
    ) -> Vec<ClaimCheckResult>;
}

// ---- the session port --------------------------------------------------------------------------

/// Who calls: the session and, for the tool, the durable tool call. Built by
/// the runtime from its assignment, never from model input; the control plane
/// checks it against durable records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryCallContext {
    /// Session.
    pub session_id: SessionId,
    /// Agent running the turn (agent-scope resolution, WP12 T5).
    #[serde(default)]
    pub agent_id: Option<AgentId>,
    /// Turn.
    #[serde(default)]
    pub turn_id: Option<TurnId>,
    /// The `memory` tool call (required for writes: provenance).
    #[serde(default)]
    pub tool_execution_id: Option<ToolExecutionId>,
}

impl MemoryCallContext {
    /// A context for a session read (contributors).
    #[must_use]
    pub const fn session(session_id: SessionId) -> Self {
        Self {
            session_id,
            agent_id: None,
            turn_id: None,
            tool_execution_id: None,
        }
    }
}

/// One line of the memory index, as the contributor renders it (no body).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedMemory {
    /// Entry.
    pub id: MemoryId,
    /// Name.
    pub name: MemoryName,
    /// Type.
    #[serde(rename = "type")]
    pub memory_type: MemoryType,
    /// Scope.
    pub scope: MemoryScope,
    /// Last modification.
    pub modified_at: DateTime<Utc>,
    /// One-line hook.
    pub description: String,
    /// Why the entry is suspect (a failed claim check), if it is.
    #[serde(default)]
    pub suspect: Option<String>,
}

impl IndexedMemory {
    /// The index line of `entry`.
    #[must_use]
    pub fn of(entry: &MemoryEntry, suspect: Option<String>) -> Self {
        Self {
            id: entry.id,
            name: entry.content.name.clone(),
            memory_type: entry.content.memory_type,
            scope: entry.scope.clone(),
            modified_at: entry.modified_at,
            description: entry.content.description.clone(),
            suspect,
        }
    }
}

/// The index of a session: every active entry of its applicable scopes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryIndexSnapshot {
    /// Entries (unordered; the renderer orders them).
    pub entries: Vec<IndexedMemory>,
    /// Change-feed head the snapshot reflects (the replay watermark).
    pub head: u64,
}

/// An entry with its latest claim checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedMemory {
    /// The entry (or the requested revision of it).
    pub entry: MemoryEntry,
    /// Latest checks of the current revision's claims.
    pub checks: Vec<MemoryClaimCheck>,
    /// Why it is suspect, from `checks`.
    #[serde(default)]
    pub suspect: Option<String>,
    /// Names of active entries that link to it.
    #[serde(default)]
    pub backlinks: Vec<MemoryName>,
}

/// A search or recall hit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryHit {
    /// The entry.
    pub entry: MemoryEntry,
    /// Relevance (higher is better).
    pub score: f64,
    /// The body line that matched (or the first line).
    pub snippet: String,
    /// Why it is suspect, from the latest recorded checks.
    #[serde(default)]
    pub suspect: Option<String>,
}

/// The result of a save.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySaveOutcome {
    /// The new entry.
    pub entry: MemoryEntry,
    /// Similar active entries (at most three): the model should update one of
    /// them instead when it records the same fact.
    pub near_duplicates: Vec<MemoryEntry>,
    /// Index pressure guidance (merge or shorten entries), when near a cap.
    #[serde(default)]
    pub index_guidance: Option<String>,
}

/// A call. Every variant resolves the caller's scopes from the session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum MemoryRequest {
    /// The session's index.
    Index,
    /// One entry (or one revision of it) with its recorded checks.
    View {
        /// Entry.
        target: MemoryTarget,
        /// A past revision.
        #[serde(default)]
        revision: Option<u32>,
    },
    /// Full-text search.
    Search {
        /// Free text.
        query: String,
        /// Restrict to one scope kind.
        #[serde(default)]
        scope: Option<MemoryScopeKind>,
        /// Restrict to types.
        #[serde(default)]
        types: Vec<MemoryType>,
        /// Most hits.
        limit: u32,
    },
    /// Create (model actor).
    Save {
        /// What to save.
        save: MemorySave,
    },
    /// Patch.
    Update {
        /// What to change.
        patch: MemoryPatch,
    },
    /// Tombstone.
    Delete {
        /// Entry.
        target: MemoryTarget,
        /// Precondition.
        #[serde(default)]
        expected_revision: Option<u32>,
        /// Why.
        #[serde(default)]
        reason: Option<String>,
    },
    /// Add or remove an explicit edge.
    Link {
        /// From.
        from: MemoryTarget,
        /// To (may not exist yet).
        to: MemoryName,
        /// Relation.
        relation: LinkRelation,
        /// Add (`true`) or remove.
        add: bool,
    },
    /// Record claim checks made by the execution plane; optionally mark the
    /// entry verified (the model confirmed it).
    RecordChecks {
        /// Entry.
        memory_id: MemoryId,
        /// Revision the checks apply to.
        revision: u32,
        /// Checks.
        checks: Vec<MemoryClaimCheck>,
        /// Set `verified_at`.
        #[serde(default)]
        mark_verified: bool,
    },
    /// Deterministic auto-recall: the most relevant bodies for `text`.
    Recall {
        /// Latest user message.
        text: String,
        /// Most entries.
        max_entries: u32,
    },
}

impl MemoryRequest {
    /// Stable name (logs, metrics); never carries content.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Index => "index",
            Self::View { .. } => "view",
            Self::Search { .. } => "search",
            Self::Save { .. } => "save",
            Self::Update { .. } => "update",
            Self::Delete { .. } => "delete",
            Self::Link { .. } => "link",
            Self::RecordChecks { .. } => "record_checks",
            Self::Recall { .. } => "recall",
        }
    }

    /// Whether the call writes (needs the tool call for provenance).
    #[must_use]
    pub const fn is_write(&self) -> bool {
        matches!(
            self,
            Self::Save { .. } | Self::Update { .. } | Self::Delete { .. } | Self::Link { .. }
        )
    }
}

/// The answer to a [`MemoryRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum MemoryResponse {
    /// `Index`.
    Index(MemoryIndexSnapshot),
    /// `View` and `RecordChecks`.
    Checked(CheckedMemory),
    /// `Search` and `Recall`.
    Hits {
        /// Ranked hits.
        hits: Vec<MemoryHit>,
    },
    /// `Save`.
    Saved(MemorySaveOutcome),
    /// `Update`, `Delete`, `Link`.
    Entry(MemoryEntry),
}

/// Failure of a [`SessionMemory`] call, in terms the tool can show the model.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum SessionMemoryError {
    /// No such entry in the session's scopes.
    #[error("memory not found: {message}")]
    NotFound {
        /// What was looked up.
        message: String,
    },
    /// An active entry with that name exists.
    #[error("a memory named {name} already exists")]
    AlreadyExists {
        /// Name.
        name: MemoryName,
        /// The existing entry and similar ones.
        near_duplicates: Vec<MemoryEntry>,
    },
    /// The expected revision is stale.
    #[error("revision conflict: expected {expected}, current is {}", current.revision)]
    RevisionConflict {
        /// Expected.
        expected: u32,
        /// The entry now.
        current: Box<MemoryEntry>,
    },
    /// Refused input.
    #[error("invalid memory input: {message}")]
    Invalid {
        /// Why (never quotes a refused value).
        message: String,
    },
    /// A size or rate limit.
    #[error("memory limit exceeded: {what} (limit {limit})")]
    LimitExceeded {
        /// Which.
        what: String,
        /// Value.
        limit: u64,
    },
    /// The session may not use that scope.
    #[error("access to memory scope denied")]
    Forbidden,
    /// Memory is off.
    #[error("memory is disabled")]
    Disabled,
    /// Storage or channel failure.
    #[error("memory is unavailable: {message}")]
    Unavailable {
        /// Why.
        message: String,
    },
}

impl SessionMemoryError {
    /// Shorthand.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid {
            message: message.into(),
        }
    }

    /// Shorthand.
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable {
            message: message.into(),
        }
    }

    /// Stable code for the tool result.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotFound { .. } => "memory.not_found",
            Self::AlreadyExists { .. } => "memory.already_exists",
            Self::RevisionConflict { .. } => "memory.revision_conflict",
            Self::Invalid { .. } => "memory.invalid",
            Self::LimitExceeded { .. } => "memory.limit_exceeded",
            Self::Forbidden => "memory.forbidden",
            Self::Disabled => "memory.disabled",
            Self::Unavailable { .. } => "memory.unavailable",
        }
    }
}

impl From<PortError> for SessionMemoryError {
    fn from(e: PortError) -> Self {
        match e.kind() {
            PortErrorKind::NotFound => Self::NotFound {
                message: e.to_string(),
            },
            PortErrorKind::Constraint => Self::invalid(e.to_string()),
            _ => Self::unavailable(e.to_string()),
        }
    }
}

impl From<MemoryServiceError> for SessionMemoryError {
    fn from(e: MemoryServiceError) -> Self {
        match e {
            MemoryServiceError::NotFound(message) => Self::NotFound { message },
            MemoryServiceError::AlreadyExists {
                name,
                near_duplicates,
            } => Self::AlreadyExists {
                name,
                near_duplicates,
            },
            MemoryServiceError::RevisionConflict { expected, current } => {
                Self::RevisionConflict { expected, current }
            }
            MemoryServiceError::Invalid(message) => Self::Invalid { message },
            MemoryServiceError::LimitExceeded { what, limit } => {
                Self::LimitExceeded { what, limit }
            }
            MemoryServiceError::Forbidden => Self::Forbidden,
            MemoryServiceError::Disabled => Self::Disabled,
            MemoryServiceError::Resync(r) => Self::unavailable(format!(
                "memory change cursor must be resynchronised from {}",
                r.resync_from
            )),
            MemoryServiceError::Port(p) => p.into(),
        }
    }
}

/// The memory operations of one session (see the module docs).
#[async_trait]
pub trait SessionMemory: Send + Sync + Debug {
    /// Serve one call.
    async fn call(
        &self,
        ctx: &MemoryCallContext,
        request: MemoryRequest,
    ) -> Result<MemoryResponse, SessionMemoryError>;
}

/// Unexpected answer shape (a bug or a version skew on the worker channel).
#[must_use]
pub fn unexpected_memory_response(request: &str) -> SessionMemoryError {
    SessionMemoryError::unavailable(format!(
        "unexpected answer to memory `{request}` (version skew?)"
    ))
}

/// Shorthand used by implementations: a port result as a memory result.
pub fn memory_port<T>(r: PortResult<T>) -> Result<T, SessionMemoryError> {
    r.map_err(SessionMemoryError::from)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn requests_round_trip_and_name_themselves() {
        let r = MemoryRequest::Search {
            query: "release".into(),
            scope: Some(MemoryScopeKind::Project),
            types: vec![MemoryType::Project],
            limit: 5,
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["op"], "search");
        let back: MemoryRequest = serde_json::from_value(v).unwrap();
        assert_eq!(back, r);
        assert_eq!(r.name(), "search");
        assert!(!r.is_write());
        assert!(
            MemoryRequest::Delete {
                target: MemoryTarget::Name {
                    name: MemoryName::new("a").unwrap(),
                    scope: None
                },
                expected_revision: None,
                reason: None
            }
            .is_write()
        );
    }

    #[test]
    fn errors_map_and_round_trip() {
        let e: SessionMemoryError = MemoryServiceError::Forbidden.into();
        assert_eq!(e.code(), "memory.forbidden");
        let e: SessionMemoryError = PortError::not_found("memory", "x").into();
        assert_eq!(e.code(), "memory.not_found");
        let v = serde_json::to_value(&e).unwrap();
        let back: SessionMemoryError = serde_json::from_value(v).unwrap();
        assert_eq!(back, e);
    }
}
