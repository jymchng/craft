//! In-memory implementations of the ports, for tests.
//!
//! [`MemoryStore`] implements **every** repository port, the [`EventStore`],
//! the [`OutboxStore`], the [`UnitOfWork`], the transcript read model and the
//! [`ArtifactStore`] on one shared, internally synchronized state. Service,
//! server and runtime tests use it instead of SQLite; `craft-storage` must pass
//! the same [contract suites](crate::contract) it passes.
//!
//! Properties (the reason it can stand in for a database in concurrency tests):
//!
//! * One lock guards the whole state, so every operation is atomic and
//!   linearizable. The lock is a `std::sync::Mutex` and is **never held across
//!   an `.await`** (no method awaits while holding it).
//! * Per-session sequence allocation, idempotent append, fencing validation
//!   and outbox enqueue happen inside the same critical section as the append.
//! * Single operations validate first and apply second, so a failed call leaves
//!   the state untouched. [`UnitOfWork::commit`] applies a whole batch to a
//!   clone of the state and swaps it in only if every operation succeeded.
//!
//! It is a *test double*: no persistence, no eviction, and a commit clones the
//! state, which is fine for tests and wrong for production.
//!
//! [`EventStore`]: crate::ports::EventStore
//! [`OutboxStore`]: crate::ports::OutboxStore
//! [`UnitOfWork`]: crate::ports::UnitOfWork
//! [`UnitOfWork::commit`]: crate::ports::UnitOfWork::commit
//! [`ArtifactStore`]: crate::ports::ArtifactStore

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use bytes::Bytes;
use chrono::{DateTime, Utc};
use craft_domain::clock::{Clock, SystemClock};
use craft_domain::events::{Event, NewEvent};
use craft_domain::ids::SessionId;
use craft_domain::sequence::Sequence;

use craft_domain::entities::PartialStreamPolicy;

use crate::ports::{BlobInfo, ContentHash, PageCursor, PageRequest, PortResult, SortDirection};

mod api_tokens;
mod approvals;
mod artifacts;
mod background;
mod events;
mod file_snapshots;
mod hub;
mod instructions;
mod memories;
mod misc;
mod records;
mod runtime;
mod sessions;
mod state;
mod transcript;

pub use file_snapshots::{
    MemoryEntry, MemoryFileSnapshotRepo, MemorySnapshotBlobs, MemoryWorkspaceFiles, sha256_hex,
};
pub use instructions::MemoryInstructionActivations;

use state::State;

pub use background::MemoryBackgroundStore;

/// Blob storage lives apart from the main state so that unit-of-work commits
/// do not clone blobs.
#[derive(Debug, Default)]
struct BlobState {
    blobs: HashMap<ContentHash, (BlobInfo, Bytes)>,
}

#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    blobs: Mutex<BlobState>,
    hub: Mutex<hub::HubMem>,
    /// Agentic memory (WP12); apart from `state` so commits do not clone it.
    memories: Mutex<memories::MemoriesState>,
    clock: Arc<dyn Clock>,
}

/// The in-memory backend. Cheap to clone: clones share the same state.
#[derive(Debug, Clone)]
pub struct MemoryStore {
    shared: Arc<Shared>,
    partial_stream_policy: PartialStreamPolicy,
}

impl Default for MemoryStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryStore {
    /// A store using the system clock.
    #[must_use]
    pub fn new() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }

    /// A store using `clock` for `recorded_at`, lease validation and expiry
    /// (use a [`ManualClock`](craft_domain::clock::ManualClock) in tests).
    #[must_use]
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State::default()),
                blobs: Mutex::new(BlobState::default()),
                hub: Mutex::new(hub::HubMem::default()),
                memories: Mutex::new(memories::MemoriesState::default()),
                clock,
            }),
            partial_stream_policy: PartialStreamPolicy::default(),
        }
    }

    /// Use a different partial-stream persistence policy for the transcript.
    #[must_use]
    pub fn with_partial_stream_policy(mut self, policy: PartialStreamPolicy) -> Self {
        self.partial_stream_policy = policy;
        self
    }

    /// The store's clock reading.
    fn now(&self) -> DateTime<Utc> {
        self.shared.clock.now()
    }

    /// Lock the state. A poisoned lock is recovered: the primitives validate
    /// before mutating, so a panic in a test thread cannot leave a half-applied
    /// operation behind.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_blobs(&self) -> MutexGuard<'_, BlobState> {
        self.shared
            .blobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Events moved to cold storage by `archive_range` (test inspection).
    #[must_use]
    pub fn archived_events(&self, session: &SessionId) -> Vec<Event> {
        self.lock()
            .logs
            .get(session)
            .map(|l| l.archived.clone())
            .unwrap_or_default()
    }

    /// Persisted events of a session in sequence order, ignoring cursor rules
    /// (test inspection).
    #[must_use]
    pub fn all_events(&self, session: &SessionId) -> Vec<Event> {
        self.lock()
            .logs
            .get(session)
            .map(|l| l.hot.clone())
            .unwrap_or_default()
    }

    /// Appends `events` the way a version before ADR 0015 did: every rule of
    /// [`EventStore::append`](crate::ports::EventStore::append) applies except
    /// the durability-class rule, so ephemeral stream types are stored as
    /// sequenced rows. Lets tests build logs that hold such historical rows
    /// (test seeding; production code never calls it).
    ///
    /// # Errors
    ///
    /// Every error of `EventStore::append` except the durability-class one.
    pub fn append_historical(
        &self,
        session: &SessionId,
        events: Vec<NewEvent>,
    ) -> PortResult<Vec<Event>> {
        let now = self.now();
        self.lock().append_historical(session, events, now)
    }

    /// Highest sequence of the session (test inspection).
    #[must_use]
    pub fn head(&self, session: &SessionId) -> Option<Sequence> {
        self.lock().logs.get(session).and_then(|l| l.head)
    }
}

// ---- pagination helper -----------------------------------------------------

const CURSOR_SEP: char = '\u{1f}';

/// Page through `rows` that are already sorted by `(key, id)` in `direction`.
///
/// The cursor is the `(key, id)` of the last returned row; the next page starts
/// strictly after it in sort order. Malformed cursors are rejected.
pub(crate) fn paginate<T>(
    rows: Vec<(String, String, T)>,
    direction: SortDirection,
    page: &PageRequest,
) -> crate::ports::PortResult<crate::ports::Page<T>> {
    let after = match &page.cursor {
        None => None,
        Some(c) => {
            let (k, id) = c.as_str().split_once(CURSOR_SEP).ok_or_else(|| {
                crate::ports::PortError::Constraint("malformed page cursor".to_owned())
            })?;
            Some((k.to_owned(), id.to_owned()))
        }
    };
    let limit = page.effective_limit();
    let mut iter = rows
        .into_iter()
        .filter(|(k, id, _)| match (&after, direction) {
            (None, _) => true,
            (Some((ak, aid)), SortDirection::Ascending) => (k, id) > (ak, aid),
            (Some((ak, aid)), SortDirection::Descending) => (k, id) < (ak, aid),
        });
    let mut items = Vec::new();
    let mut last: Option<(String, String)> = None;
    for (k, id, v) in iter.by_ref().take(limit) {
        last = Some((k, id));
        items.push(v);
    }
    let more = iter.next().is_some();
    let next_cursor = match (more, last) {
        (true, Some((k, id))) => Some(PageCursor::new(format!("{k}{CURSOR_SEP}{id}"))),
        _ => None,
    };
    Ok(crate::ports::Page { items, next_cursor })
}

/// Sortable text form of a timestamp (fixed width, UTC).
pub(crate) fn time_key(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

/// Sortable text form of a counter.
pub(crate) fn num_key(n: u64) -> String {
    format!("{n:020}")
}
