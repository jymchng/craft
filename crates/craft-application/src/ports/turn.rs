//! Turns, duplicate-turn protection and the single-active-turn lease.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::{FencingToken, Turn};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{SessionId, TurnId};

use super::error::PortResult;
use super::page::{Page, PageRequest, Revision, Versioned};

/// Outcome of [`TurnRepo::create`].
#[derive(Debug, Clone, PartialEq)]
pub enum CreateTurnOutcome {
    /// A new turn was stored.
    Created(Versioned<Turn>),
    /// The same `(session, idempotency key)` was already used: the original
    /// turn is returned and nothing was written.
    Duplicate(Versioned<Turn>),
}

impl CreateTurnOutcome {
    /// The stored turn, new or original.
    #[must_use]
    pub fn turn(&self) -> &Versioned<Turn> {
        match self {
            Self::Created(t) | Self::Duplicate(t) => t,
        }
    }

    /// Whether a new turn was created.
    #[must_use]
    pub const fn is_created(&self) -> bool {
        matches!(self, Self::Created(_))
    }
}

/// Turns of a session.
///
/// # Concurrency guarantees (PRD 01 §6.6)
///
/// * **No duplicate creation.** `create` is idempotent on
///   `(session_id, idempotency_key)`; two concurrent creates with the same key
///   yield exactly one `Created`. `(session_id, ordinal)` is unique.
/// * **One active turn per session.** [`acquire_turn_lease`](Self::acquire_turn_lease)
///   moves a `Queued` turn to `Running` under the session's valid execution
///   lease, and fails if any other turn of the session is executing
///   (`Running`, `WaitingForApproval`, `WaitingForInput`). Of N concurrent
///   acquisitions for N different turns exactly one succeeds.
#[async_trait]
pub trait TurnRepo: Send + Sync {
    /// Store a new turn. The session must exist. With an idempotency key,
    /// a repeat returns [`CreateTurnOutcome::Duplicate`]. A reused ordinal
    /// without the same key is [`PortError::AlreadyExists`](super::PortError::AlreadyExists).
    async fn create(&self, turn: Turn) -> PortResult<CreateTurnOutcome>;

    /// Fetch with revision.
    async fn get(&self, id: &TurnId) -> PortResult<Versioned<Turn>>;

    /// Find a turn by the idempotency key it was created with.
    async fn find_by_idempotency_key(
        &self,
        session: &SessionId,
        key: &IdempotencyKey,
    ) -> PortResult<Option<Versioned<Turn>>>;

    /// Turns of the session ordered by ordinal.
    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<Versioned<Turn>>>;

    /// The turn that currently occupies the session's execution slot, if any.
    async fn active_turn(&self, session: &SessionId) -> PortResult<Option<Versioned<Turn>>>;

    /// Replace the turn if the stored revision equals `expected`.
    async fn update(&self, turn: Turn, expected: Revision) -> PortResult<Versioned<Turn>>;

    /// Atomically start `turn` under `token`:
    ///
    /// 1. the session's execution lease must validate against `token`
    ///    (session, runtime, generation, worker, not expired) at `now`;
    /// 2. the turn must be `Queued` and belong to `token.session_id`;
    /// 3. no other turn of the session may be executing;
    /// 4. the turn moves to `Running` on `token.runtime_id`, and the session's
    ///    `current_turn_id` is set.
    ///
    /// Any violated condition is a [`PortError::Conflict`](super::PortError::Conflict)
    /// and nothing changes.
    async fn acquire_turn_lease(
        &self,
        turn: &TurnId,
        token: &FencingToken,
        now: DateTime<Utc>,
    ) -> PortResult<Versioned<Turn>>;
}
