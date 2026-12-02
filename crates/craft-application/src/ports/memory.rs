//! Agentic memory ports (WP12): the [`MemoryRepository`] every store
//! implements and the [`MemoryService`] the memory service implements (T3) and
//! the model-facing tool and context contributors consume (T4).
//!
//! See `docs/architecture/memory.md` for the model and the guarantees.
//!
//! # Repository contract (checked by `contract::memory` on every backend)
//!
//! 1. **Revisions.** `create` writes revision 1; every content or status change
//!    adds exactly one revision; revisions are immutable and never deleted by
//!    these methods (purge is a separate, owner-only operation of a later task).
//! 2. **Optimistic concurrency.** `expected_revision: Some(r)` succeeds only if
//!    the entry is at `r`, atomically with the write; `None` writes on top of
//!    whatever is current. Of N concurrent writers that expect the same
//!    revision exactly one succeeds; the others get [`PortError::Conflict`].
//! 3. **Names.** At most one **active** entry per `(scope, name)`. A clash is
//!    [`PortError::AlreadyExists`] (`entity = "memory"`, `id` = the name). A
//!    deleted entry frees its name.
//! 4. **Change feed.** Every successful write appends one [`MemoryChange`]
//!    with a global sequence greater than every earlier one, in the same
//!    transaction as the write. The entry's and the revision's `change_seq`
//!    equal that sequence.
//! 5. **Cursors.** [`MemoryRepository::changes`] with `since` in
//!    `[floor, head]` returns the retained changes after `since` in order.
//!    Outside that range it returns [`MemoryChanges::Resync`] (never an
//!    empty page that would silently skip): below the floor the history was
//!    pruned (`cursor_expired`), above the head the cursor is from another
//!    timeline or forged (`cursor_invalid`). A resync names `resync_from`, the
//!    head at the time of the answer.
//! 6. **Failed calls change nothing.**

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::{
    ApplicableScopes, LinkRelation, MemoryChange, MemoryClaimCheck, MemoryContent, MemoryEntry,
    MemoryName, MemoryOrigin, MemoryRevision, MemoryScope, MemoryScopeKind, MemoryStatus,
    MemoryType,
};
use craft_domain::ids::MemoryId;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{Page, PageRequest, PortError, PortResult};

/// Entity name used in [`PortError`]s of the memory ports.
pub const MEMORY_ENTITY: &str = "memory";

/// Create revision 1 of a new entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMemory {
    /// Identity (callers generate it; a reused id is `AlreadyExists`).
    pub id: MemoryId,
    /// Scope (fixed for the entry's life).
    pub scope: MemoryScope,
    /// Content, already prepared (`craft_memory::prepare`).
    pub content: MemoryContent,
    /// Writer.
    pub origin: MemoryOrigin,
    /// Write time.
    pub at: DateTime<Utc>,
}

/// Replace the content of an active entry (a rename is a content change).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryUpdate {
    /// Entry.
    pub id: MemoryId,
    /// Precondition; `None` writes on top of the current revision.
    pub expected_revision: Option<u32>,
    /// New content.
    pub content: MemoryContent,
    /// Writer.
    pub origin: MemoryOrigin,
    /// Write time.
    pub at: DateTime<Utc>,
}

/// Tombstone an active entry (the content is kept in the tombstone revision).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryDelete {
    /// Entry.
    pub id: MemoryId,
    /// Precondition.
    pub expected_revision: Option<u32>,
    /// Writer.
    pub origin: MemoryOrigin,
    /// Why (shown in history; never secret-bearing).
    pub reason: Option<String>,
    /// Write time.
    pub at: DateTime<Utc>,
}

/// Write a new active revision copying the content of `from_revision`
/// (undo, or undelete when the entry is a tombstone). History is never
/// rewritten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRestore {
    /// Entry.
    pub id: MemoryId,
    /// Revision whose content is copied.
    pub from_revision: u32,
    /// Precondition.
    pub expected_revision: Option<u32>,
    /// Writer.
    pub origin: MemoryOrigin,
    /// Write time.
    pub at: DateTime<Utc>,
}

/// Which statuses a listing returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MemoryStatusFilter {
    /// Active entries only.
    #[default]
    Active,
    /// Tombstones only.
    Deleted,
    /// Both.
    Any,
}

impl MemoryStatusFilter {
    /// Whether `status` passes.
    #[must_use]
    pub const fn accepts(self, status: MemoryStatus) -> bool {
        matches!(
            (self, status),
            (Self::Any, _)
                | (Self::Active, MemoryStatus::Active)
                | (Self::Deleted, MemoryStatus::Deleted)
        )
    }
}

/// Filter of [`MemoryRepository::list`]. Results are ordered by id
/// (creation order); pages continue after the last id.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MemoryQuery {
    /// Scopes to include; **empty means every scope** (callers that serve a
    /// principal must pass the scopes it may read).
    pub scopes: Vec<MemoryScope>,
    /// Types to include; empty means all.
    pub types: Vec<MemoryType>,
    /// Status filter.
    pub status: MemoryStatusFilter,
}

impl MemoryQuery {
    /// Active entries of `scopes`.
    #[must_use]
    pub fn active_in(scopes: Vec<MemoryScope>) -> Self {
        Self {
            scopes,
            ..Self::default()
        }
    }

    /// Whether `entry` passes the filter.
    #[must_use]
    pub fn matches(&self, entry: &MemoryEntry) -> bool {
        (self.scopes.is_empty() || self.scopes.contains(&entry.scope))
            && (self.types.is_empty() || self.types.contains(&entry.content.memory_type))
            && self.status.accepts(entry.status)
    }
}

/// Filter of the change feed. Cursors are global regardless of the filter.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MemoryChangeFilter {
    /// Scopes to include; empty means every scope.
    pub scopes: Vec<MemoryScope>,
}

impl MemoryChangeFilter {
    /// Whether `change` passes.
    #[must_use]
    pub fn matches(&self, change: &MemoryChange) -> bool {
        self.scopes.is_empty() || self.scopes.contains(&change.scope)
    }
}

/// The retained window of the change feed. Changes with
/// `floor < seq <= head` are retained; a cursor is valid when
/// `floor <= since <= head`. An empty feed has `floor = head = 0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MemoryFeedBounds {
    /// Highest pruned sequence (0 when nothing was pruned).
    pub floor: u64,
    /// Highest assigned sequence (0 when nothing was written).
    pub head: u64,
}

/// A page of the change feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryChangePage {
    /// Matching changes after the cursor, in sequence order.
    pub changes: Vec<MemoryChange>,
    /// The cursor to pass next: the last returned sequence when the page is
    /// full, otherwise the head observed by this read (so a filtered consumer
    /// advances past changes it does not see).
    pub next_since: u64,
    /// Head observed by this read.
    pub head: u64,
    /// Whether more changes may follow immediately (the page was full).
    pub has_more: bool,
}

/// Why a cursor cannot be served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorProblem {
    /// The history after the cursor was pruned (`cursor_expired`).
    Expired,
    /// The cursor is ahead of the head (`cursor_invalid`).
    Invalid,
}

/// The answer to a cursor that cannot be served: re-list current state, then
/// continue the feed from `resync_from`. Consumers apply changes idempotently
/// by `(memory_id, revision)`, so changes that a fresh listing already
/// reflects are harmless when they arrive again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryResync {
    /// Why.
    pub problem: CursorProblem,
    /// The cursor that was presented.
    pub since: u64,
    /// The bounds at the time of the answer.
    pub bounds: MemoryFeedBounds,
    /// Where to continue after re-listing (the head).
    pub resync_from: u64,
}

/// Result of [`MemoryRepository::changes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryChanges {
    /// The cursor was valid.
    Page(MemoryChangePage),
    /// The cursor must be resynchronised.
    Resync(MemoryResync),
}

impl MemoryChanges {
    /// Classify `since` against `bounds`: `None` when the cursor is valid.
    #[must_use]
    pub const fn check_cursor(since: u64, bounds: MemoryFeedBounds) -> Option<MemoryResync> {
        let problem = if since < bounds.floor {
            CursorProblem::Expired
        } else if since > bounds.head {
            CursorProblem::Invalid
        } else {
            return None;
        };
        Some(MemoryResync {
            problem,
            since,
            bounds,
            resync_from: bounds.head,
        })
    }

    /// The page, or the resync answer as an error.
    pub fn into_page(self) -> Result<MemoryChangePage, MemoryResync> {
        match self {
            Self::Page(p) => Ok(p),
            Self::Resync(r) => Err(r),
        }
    }
}

/// Durable storage of memory entries, their revisions, claim checks and the
/// global change feed. See the module docs for the contract.
#[async_trait]
pub trait MemoryRepository: Send + Sync {
    /// Write revision 1 (change `created`).
    async fn create(&self, new: NewMemory) -> PortResult<MemoryEntry>;

    /// Write a content revision of an active entry (change `updated`). A
    /// tombstone is `Conflict` (restore it first).
    async fn update(&self, update: MemoryUpdate) -> PortResult<MemoryEntry>;

    /// Write a tombstone revision (change `deleted`). Deleting a tombstone is
    /// `Conflict`.
    async fn delete(&self, delete: MemoryDelete) -> PortResult<MemoryEntry>;

    /// Write an active revision copying `from_revision` (change `restored`).
    /// `NotFound` for an unknown revision; `AlreadyExists` when another
    /// active entry took the name meanwhile.
    async fn restore(&self, restore: MemoryRestore) -> PortResult<MemoryEntry>;

    /// Set `verified_at` without a new revision (change `verified`); the
    /// entry must be at `expected_revision`.
    async fn mark_verified(
        &self,
        id: &MemoryId,
        expected_revision: u32,
        at: DateTime<Utc>,
    ) -> PortResult<MemoryEntry>;

    /// The current state of an entry, active or not.
    async fn get(&self, id: &MemoryId) -> PortResult<MemoryEntry>;

    /// The active entry named `name` in `scope`, if any.
    async fn find_active(
        &self,
        scope: &MemoryScope,
        name: &MemoryName,
    ) -> PortResult<Option<MemoryEntry>>;

    /// Entries matching `query`, ordered by id.
    async fn list(&self, query: &MemoryQuery, page: &PageRequest) -> PortResult<Page<MemoryEntry>>;

    /// The entries of `scopes` (all scopes when empty) that were **active as
    /// of** change sequence `watermark`, each at the latest revision with
    /// `change_seq <= watermark`. Rebuilds the memory index a past turn saw
    /// (`verified_at` is not historical and is `None`).
    async fn list_as_of(
        &self,
        scopes: &[MemoryScope],
        watermark: u64,
    ) -> PortResult<Vec<MemoryEntry>>;

    /// One revision.
    async fn revision(&self, id: &MemoryId, revision: u32) -> PortResult<MemoryRevision>;

    /// Every revision of an entry, oldest first.
    async fn revisions(&self, id: &MemoryId) -> PortResult<Vec<MemoryRevision>>;

    /// Active entries of `scopes` whose current content links to `name`.
    async fn backlinks(
        &self,
        scopes: &[MemoryScope],
        name: &MemoryName,
    ) -> PortResult<Vec<MemoryEntry>>;

    /// Record the latest check of claims of `revision`. Checks of claims the
    /// revision does not have are `Constraint`; a check for an older revision
    /// than the current one is ignored (`Ok`), so a slow verifier cannot
    /// annotate newer content.
    async fn record_claim_checks(
        &self,
        id: &MemoryId,
        revision: u32,
        checks: Vec<MemoryClaimCheck>,
    ) -> PortResult<()>;

    /// The latest checks of the current revision's claims (claims never
    /// checked are absent).
    async fn claim_checks(&self, id: &MemoryId) -> PortResult<Vec<MemoryClaimCheck>>;

    /// Changes after `since` that match `filter`, at most `limit` (clamped to
    /// 1..=500).
    async fn changes(
        &self,
        since: u64,
        filter: &MemoryChangeFilter,
        limit: u32,
    ) -> PortResult<MemoryChanges>;

    /// The retained window of the feed.
    async fn feed_bounds(&self) -> PortResult<MemoryFeedBounds>;

    /// Drop changes with `seq <= through` (clamped to the head) and raise the
    /// floor; revisions are untouched. Returns the new bounds. Lowering the
    /// floor is a no-op.
    async fn prune_changes(&self, through: u64) -> PortResult<MemoryFeedBounds>;
}

/// Clamp a change-feed page size.
#[must_use]
pub fn clamp_change_limit(limit: u32) -> usize {
    limit.clamp(1, 500) as usize
}

/// The `AlreadyExists` error for a name clash.
#[must_use]
pub fn memory_name_taken(name: &MemoryName) -> PortError {
    PortError::already_exists(MEMORY_ENTITY, name)
}

/// The `Conflict` error for a failed revision precondition.
#[must_use]
pub fn memory_revision_conflict(expected: u32, actual: u32) -> PortError {
    PortError::conflict(
        MEMORY_ENTITY,
        format!("revision {expected}"),
        format!("revision {actual}"),
    )
}

/// The `Conflict` error for a write that needs a different status.
#[must_use]
pub fn memory_status_conflict(expected: MemoryStatus, actual: MemoryStatus) -> PortError {
    PortError::conflict(MEMORY_ENTITY, expected.as_str(), actual.as_str())
}

// ---- service port ----------------------------------------------------------------------------

/// Who is calling the memory service: provenance for writes and the scopes
/// the caller may resolve. Built by the control plane from the session (model
/// tool) or the authenticated principal (clients); never from model input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryCaller {
    /// Provenance of writes.
    pub origin: MemoryOrigin,
    /// Scopes the caller reads and may write.
    pub scopes: ApplicableScopes,
}

/// How a caller names an entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryTarget {
    /// By id.
    Id(MemoryId),
    /// By name; with no scope kind, the first match in precedence order of the
    /// caller's scopes.
    Name {
        /// Name.
        name: MemoryName,
        /// Restrict to one scope kind.
        scope: Option<MemoryScopeKind>,
    },
}

/// A save (`memory save`, `memory.save`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySave {
    /// Name.
    pub name: MemoryName,
    /// Type.
    pub memory_type: MemoryType,
    /// One-line hook.
    pub description: String,
    /// Body.
    pub body: String,
    /// Scope kind; `None` means the type's default
    /// ([`MemoryType::default_scope_kind`]).
    pub scope: Option<MemoryScopeKind>,
    /// Explicit edges.
    pub links: Vec<(MemoryName, LinkRelation)>,
}

/// An edit of an entry's body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyEdit {
    /// Replace the whole body.
    Replace(String),
    /// Replace the unique occurrence of `old` with `new`.
    StrReplace {
        /// Text to find (must occur exactly once).
        old: String,
        /// Replacement.
        new: String,
    },
    /// Insert `text` after line `line` (0 inserts at the top).
    Insert {
        /// Line number.
        line: usize,
        /// Text.
        text: String,
    },
}

/// An update (`memory update`, `memory.update`): patch semantics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryPatch {
    /// Entry.
    pub target: MemoryTarget,
    /// Precondition.
    pub expected_revision: Option<u32>,
    /// New name.
    pub name: Option<MemoryName>,
    /// New description.
    pub description: Option<String>,
    /// Body edit.
    pub body: Option<BodyEdit>,
}

/// Result of a save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemorySaved {
    /// The new entry.
    pub entry: MemoryEntry,
    /// Index guidance when the scope's index is near or over its caps.
    pub index_guidance: Option<String>,
}

/// An entry with its claim checks and the reasons it is suspect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryView {
    /// The entry (or the requested revision of it).
    pub entry: MemoryEntry,
    /// Latest claim checks.
    pub claim_checks: Vec<MemoryClaimCheck>,
}

/// Failure of a memory service call, in terms clients and the tool can act on.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MemoryServiceError {
    /// No such entry in the caller's scopes.
    #[error("memory not found: {0}")]
    NotFound(String),
    /// An active entry with that name exists; `near_duplicates` lists similar
    /// entries the caller may want to update instead.
    #[error("a memory named {name} already exists")]
    AlreadyExists {
        /// The clashing name.
        name: MemoryName,
        /// The existing entry and similar ones.
        near_duplicates: Vec<MemoryEntry>,
    },
    /// The expected revision is stale; `current` is the entry now.
    #[error("revision conflict: expected {expected}, current is {}", current.revision)]
    RevisionConflict {
        /// What the caller expected.
        expected: u32,
        /// The current entry.
        current: Box<MemoryEntry>,
    },
    /// The input was refused (sanitiser, validation, a missing `old` string).
    #[error("invalid memory input: {0}")]
    Invalid(String),
    /// A size or rate limit would be exceeded.
    #[error("memory limit exceeded: {what} (limit {limit})")]
    LimitExceeded {
        /// Which limit.
        what: String,
        /// Its value.
        limit: u64,
    },
    /// The caller may not use that scope.
    #[error("access to memory scope denied")]
    Forbidden,
    /// Memory is disabled for this user, project or session.
    #[error("memory is disabled")]
    Disabled,
    /// A change-feed cursor must be resynchronised.
    #[error("memory change cursor must be resynchronised from {}", .0.resync_from)]
    Resync(MemoryResync),
    /// A storage failure.
    #[error(transparent)]
    Port(#[from] PortError),
}

/// The memory service (implemented by WP12 T3; consumed by the `memory` tool,
/// the context contributors and the protocol handlers). Every method checks
/// that the scopes it touches are in `caller.scopes`.
#[async_trait]
pub trait MemoryService: Send + Sync {
    /// Active entries of every applicable scope (the index source).
    async fn index(&self, caller: &MemoryCaller) -> Result<Vec<MemoryEntry>, MemoryServiceError>;

    /// One entry (optionally at a past revision) with its claim checks.
    async fn view(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
        revision: Option<u32>,
    ) -> Result<MemoryView, MemoryServiceError>;

    /// Create an entry.
    async fn save(
        &self,
        caller: &MemoryCaller,
        save: MemorySave,
    ) -> Result<MemorySaved, MemoryServiceError>;

    /// Patch an entry.
    async fn update(
        &self,
        caller: &MemoryCaller,
        patch: MemoryPatch,
    ) -> Result<MemoryEntry, MemoryServiceError>;

    /// Tombstone an entry.
    async fn delete(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
        expected_revision: Option<u32>,
        reason: Option<String>,
    ) -> Result<MemoryEntry, MemoryServiceError>;

    /// Restore an older revision (or undelete).
    async fn restore(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
        from_revision: u32,
        expected_revision: Option<u32>,
    ) -> Result<MemoryEntry, MemoryServiceError>;

    /// Add (`add = true`) or remove an explicit edge.
    async fn link(
        &self,
        caller: &MemoryCaller,
        from: &MemoryTarget,
        to: MemoryName,
        relation: LinkRelation,
        add: bool,
    ) -> Result<MemoryEntry, MemoryServiceError>;

    /// Revisions of an entry, oldest first.
    async fn revisions(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
    ) -> Result<Vec<MemoryRevision>, MemoryServiceError>;

    /// Changes of the caller's scopes after `since`.
    async fn changes(
        &self,
        caller: &MemoryCaller,
        since: u64,
        limit: u32,
    ) -> Result<MemoryChangePage, MemoryServiceError>;

    /// Record that memory bodies were placed in the model request of the
    /// caller's session (`memory.recalled`, metadata only). The default does
    /// nothing; the daemon's service appends the session event.
    async fn record_recall(
        &self,
        caller: &MemoryCaller,
        recall: MemoryRecall,
    ) -> Result<(), MemoryServiceError> {
        let _ = (caller, recall);
        Ok(())
    }

    /// Record failed claim checks of a recalled or verified entry
    /// (`memory.claim_failed`, one event per failed claim). The default does
    /// nothing.
    async fn record_claim_failures(
        &self,
        caller: &MemoryCaller,
        entry: &MemoryEntry,
        checks: &[MemoryClaimCheck],
    ) -> Result<(), MemoryServiceError> {
        let _ = (caller, entry, checks);
        Ok(())
    }
}

/// What a recall placed in a model request (see
/// [`MemoryService::record_recall`]).
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryRecall {
    /// Tool or automatic recall.
    pub trigger: craft_domain::events::payloads::MemoryRecallTrigger,
    /// `(entry, revision, score)`, best first.
    pub hits: Vec<(MemoryId, u32, f64)>,
    /// The change-feed head the recall read at.
    pub watermark: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_classification() {
        let b = MemoryFeedBounds { floor: 3, head: 9 };
        assert_eq!(MemoryChanges::check_cursor(3, b), None);
        assert_eq!(MemoryChanges::check_cursor(9, b), None);
        let e = MemoryChanges::check_cursor(2, b).unwrap_or_else(|| unreachable!());
        assert_eq!((e.problem, e.resync_from), (CursorProblem::Expired, 9));
        let i = MemoryChanges::check_cursor(10, b).unwrap_or_else(|| unreachable!());
        assert_eq!(i.problem, CursorProblem::Invalid);
        assert_eq!(
            MemoryChanges::check_cursor(0, MemoryFeedBounds::default()),
            None
        );
        assert_eq!(clamp_change_limit(0), 1);
        assert_eq!(clamp_change_limit(9999), 500);
    }
}
