//! The unit of work: a state change and its events commit together.
//!
//! # Why a *write batch* rather than an interactive transaction
//!
//! Every state transition in craft is "change some records **and** append the
//! events that describe the change" (ADR 0003, PRD 04 §4.3). The two must be
//! atomic, otherwise a crash leaves either state without history or history
//! without state. Three designs were considered (ADR 0011):
//!
//! 1. **Interactive transaction object** (`begin() -> Tx`, repository handles
//!    bound to `Tx`). Needs a second copy of every repository trait, holds
//!    database connections across `.await` points in service code, and is hard
//!    to make dyn-compatible and backend-neutral.
//! 2. **Closure style** (`run(|tx| async { ... })`). Async closures over
//!    `dyn` traits are not ergonomic in stable Rust and invite long-held
//!    transactions.
//! 3. **Write batch (chosen).** A service *reads* through the normal
//!    repositories, decides, and then submits one [`WriteBatch`] of typed
//!    writes -- each guarded by an optimistic [`Precondition`] -- plus the
//!    events to append. [`UnitOfWork::commit`] applies all of it atomically or
//!    nothing. SQLite/Postgres map this to one `BEGIN IMMEDIATE ... COMMIT`;
//!    the in-memory backend validates and applies under one lock.
//!
//! The batch design keeps transactions short (no I/O between the first and last
//! write), makes the retry loop explicit (a `Conflict` means "re-read and
//! decide again"), and keeps services independent of the backend.
//!
//! Single-record operations that are already atomic by themselves
//! (`SessionRepo::create`, `TurnRepo::acquire_turn_lease`,
//! `ApprovalRepo::decide`, `EventStore::append`) do not need a batch.

use std::collections::BTreeMap;

use async_trait::async_trait;
use craft_domain::entities::{
    ApprovalRequest, Execution, Item, ProviderInvocation, Runtime, Session, ToolExecution, Turn,
};
use craft_domain::events::{Event, NewEvent};
use craft_domain::ids::{ApprovalId, ExecutionId, SessionId, TurnId};
use craft_domain::sequence::Generation;
use craft_domain::state::ApprovalStatus;

use super::error::PortResult;
use super::event_store::AppendOptions;
use super::page::Revision;

/// Optimistic condition on the stored record a write replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Precondition {
    /// Upsert without a check.
    #[default]
    None,
    /// The record must not exist yet (create).
    MustNotExist,
    /// The record must be at exactly this revision (update).
    Revision(Revision),
}

/// One write of a [`WriteBatch`].
#[derive(Debug, Clone)]
pub enum WriteOp {
    /// Create or replace a session. `last_event_sequence` of the supplied value
    /// is ignored: the event store owns it.
    Session {
        /// New state.
        session: Box<Session>,
        /// Condition on the stored record.
        precondition: Precondition,
    },
    /// Create or replace a turn.
    Turn {
        /// New state.
        turn: Box<Turn>,
        /// Condition on the stored record.
        precondition: Precondition,
    },
    /// Create or replace an item (ordinal must stay unique per session).
    Item(Box<Item>),
    /// Create or replace a tool execution.
    ToolExecution(Box<ToolExecution>),
    /// Create or replace an execution.
    Execution(Box<Execution>),
    /// Create or replace a provider invocation attempt.
    ProviderInvocation(Box<ProviderInvocation>),
    /// Replace an approval request; with `expected_status` the write is a
    /// compare-and-set on the status (e.g. `Pending`).
    Approval {
        /// New state.
        approval: Box<ApprovalRequest>,
        /// Required current status, if any.
        expected_status: Option<ApprovalStatus>,
    },
    /// Replace a runtime; with `expected_generation` the write is a
    /// compare-and-set on the generation (fencing).
    Runtime {
        /// New state.
        runtime: Box<Runtime>,
        /// Required current generation, if any.
        expected_generation: Option<Generation>,
    },
    /// Append events (and enqueue them in the outbox).
    AppendEvents {
        /// Session whose log receives the events.
        session_id: SessionId,
        /// Events, sequences are allocated by the store.
        events: Vec<NewEvent>,
        /// Fencing/idempotency/expected-head options.
        options: AppendOptions,
    },
}

/// An ordered set of writes that commit atomically.
#[derive(Debug, Clone, Default)]
pub struct WriteBatch {
    ops: Vec<WriteOp>,
}

impl WriteBatch {
    /// An empty batch.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a raw operation.
    #[must_use]
    pub fn with(mut self, op: WriteOp) -> Self {
        self.ops.push(op);
        self
    }

    /// Create-or-replace a session.
    #[must_use]
    pub fn session(self, session: Session, precondition: Precondition) -> Self {
        self.with(WriteOp::Session {
            session: Box::new(session),
            precondition,
        })
    }

    /// Create-or-replace a turn.
    #[must_use]
    pub fn turn(self, turn: Turn, precondition: Precondition) -> Self {
        self.with(WriteOp::Turn {
            turn: Box::new(turn),
            precondition,
        })
    }

    /// Create-or-replace an item.
    #[must_use]
    pub fn item(self, item: Item) -> Self {
        self.with(WriteOp::Item(Box::new(item)))
    }

    /// Create-or-replace a tool execution.
    #[must_use]
    pub fn tool_execution(self, t: ToolExecution) -> Self {
        self.with(WriteOp::ToolExecution(Box::new(t)))
    }

    /// Create-or-replace an execution.
    #[must_use]
    pub fn execution(self, e: Execution) -> Self {
        self.with(WriteOp::Execution(Box::new(e)))
    }

    /// Create-or-replace a provider invocation.
    #[must_use]
    pub fn provider_invocation(self, p: ProviderInvocation) -> Self {
        self.with(WriteOp::ProviderInvocation(Box::new(p)))
    }

    /// Replace an approval, guarded by its current status.
    #[must_use]
    pub fn approval(
        self,
        approval: ApprovalRequest,
        expected_status: Option<ApprovalStatus>,
    ) -> Self {
        self.with(WriteOp::Approval {
            approval: Box::new(approval),
            expected_status,
        })
    }

    /// Replace a runtime, guarded by its current generation.
    #[must_use]
    pub fn runtime(self, runtime: Runtime, expected_generation: Option<Generation>) -> Self {
        self.with(WriteOp::Runtime {
            runtime: Box::new(runtime),
            expected_generation,
        })
    }

    /// Append events to a session's log.
    #[must_use]
    pub fn append_events(
        self,
        session_id: SessionId,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> Self {
        self.with(WriteOp::AppendEvents {
            session_id,
            events,
            options,
        })
    }

    /// The operations in order.
    #[must_use]
    pub fn ops(&self) -> &[WriteOp] {
        &self.ops
    }

    /// Consume the batch.
    #[must_use]
    pub fn into_ops(self) -> Vec<WriteOp> {
        self.ops
    }

    /// Whether the batch has no operations.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }
}

/// What a successful commit produced.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommitReceipt {
    /// New revision of every session written.
    pub session_revisions: BTreeMap<SessionId, Revision>,
    /// New revision of every turn written.
    pub turn_revisions: BTreeMap<TurnId, Revision>,
    /// Revision of every approval written.
    pub approval_revisions: BTreeMap<ApprovalId, Revision>,
    /// Revision of every execution written.
    pub execution_revisions: BTreeMap<ExecutionId, Revision>,
    /// Persisted events of all `AppendEvents` ops, in op order.
    pub events: Vec<Event>,
}

/// Atomic application of a [`WriteBatch`].
///
/// Contract: either **every** operation (including event appends and outbox
/// rows) is applied, or none is and the first failing precondition is returned
/// ([`PortError::Conflict`](super::PortError::Conflict),
/// [`AlreadyExists`](super::PortError::AlreadyExists), ...). Observers never see
/// a partial commit, and events become visible (and enter the outbox) only
/// together with the state they describe.
#[async_trait]
pub trait UnitOfWork: Send + Sync {
    /// Apply the batch atomically.
    async fn commit(&self, batch: WriteBatch) -> PortResult<CommitReceipt>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_builder_keeps_order() {
        let b = WriteBatch::new();
        assert!(b.is_empty());
        let b = b.append_events(SessionId::new(), vec![], AppendOptions::default());
        assert_eq!(b.ops().len(), 1);
        assert!(matches!(b.ops()[0], WriteOp::AppendEvents { .. }));
        assert_eq!(Precondition::default(), Precondition::None);
    }
}
