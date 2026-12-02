//! # craft-domain
//!
//! The **pure domain layer** of craft: identifiers, entities, state machines,
//! the versioned event model and authorization rules. It has no I/O, no async
//! runtime, no storage and no transport: just data types and the invariants
//! that protect them. Every other crate (storage, protocol, runtime, server,
//! clients) builds on these types, so nothing here may depend on any of them.
//!
//! ## Module map
//!
//! | Module | Contents |
//! |---|---|
//! | [`ids`] | UUIDv7 newtype identifiers with prefixed string forms (`ses_...`) |
//! | [`names`] | Validated name identifiers: [`AgentId`](names::AgentId), [`ModelId`](names::ModelId), ... |
//! | [`sequence`] | [`Sequence`], [`Generation`], [`Ordinal`], [`SequenceCounter`](sequence::SequenceCounter) |
//! | [`state`] | Explicit transition tables ([`StateMachine`](state::StateMachine)) for every lifecycle |
//! | [`entities`] | Session, Turn, Item, Runtime, Attachment, Worker, leases, approvals, ... |
//! | [`events`] | Versioned event envelope, catalog, typed payloads, cursors, gap detection |
//! | [`authz`] | [`Operation`](authz::Operation) and [`AccessLevel::allows`](authz::AccessLevel::allows) |
//! | [`hierarchy`] | Delegation depth/fan-out limits |
//! | [`idempotency`] | [`IdempotencyKey`](idempotency::IdempotencyKey) |
//! | [`clock`] | [`Clock`](clock::Clock), [`SystemClock`](clock::SystemClock), [`FixedClock`](clock::FixedClock), [`ManualClock`](clock::ManualClock) |
//! | [`trace`] | W3C-compatible [`TraceId`](trace::TraceId) / [`SpanId`](trace::SpanId) |
//! | [`errors`] | [`DomainError`] taxonomy |
//!
//! ## Invariants this crate enforces
//!
//! 1. **Three lifecycles stay separate.** A [`Session`](entities::Session) is
//!    durable and independent of any [`Runtime`](entities::Runtime) or
//!    [`Attachment`](entities::Attachment). Session *execution status*,
//!    *archival* (`archived_at`) and *attachment state* are orthogonal;
//!    "Background" is an [`ExecutionMode`](entities::ExecutionMode) plus
//!    attachment state, never a status.
//! 2. **No implicit transitions.** Every status change goes through an explicit
//!    table and returns [`TransitionError`](errors::TransitionError) when
//!    invalid. Self-transitions are not implicit. Expired approvals can never
//!    become approved.
//! 3. **Stale writers are fenced.** Runtime [`Generation`] and
//!    [`ExecutionLease`](entities::ExecutionLease) fencing tokens identify the
//!    single worker entitled to act; everything else is rejected.
//! 4. **Per-session event order is gapless.** [`Sequence`] numbers start at 1
//!    and increase by exactly one; consumers detect gaps with
//!    [`events::detect_gap`].
//! 5. **Forward compatible events.** Unknown event types, future schema
//!    versions and unknown fields are carried through without error.
//! 6. **No private reasoning, no secrets.** There is no event or item payload
//!    for raw model reasoning (only safe summaries), and credentials exist only
//!    as [`CredentialReference`](entities::CredentialReference)s.
//! 7. **Time is a parameter.** Domain logic never calls `Utc::now()`; callers
//!    pass timestamps from a [`Clock`](clock::Clock).
//! 8. **Bounded delegation.** Child-session creation is validated against
//!    [`DelegationLimits`](hierarchy::DelegationLimits) (depth, fan-out,
//!    cycles, live descendants). A child is otherwise an equivalent session:
//!    its configuration and budgets are its own, never clamped to the
//!    parent's.
//!
//! See `docs/architecture/domain-model.md`, `session-lifecycle.md` and
//! `event-model.md` for the long-form description.

#![warn(missing_docs)]

pub mod authz;
pub mod clock;
pub mod entities;
pub mod errors;
pub mod events;
pub mod hierarchy;
pub mod idempotency;
pub mod ids;
pub mod names;
pub mod sequence;
pub mod state;
pub mod trace;

pub use errors::{DomainError, DomainResult};
pub use sequence::{Generation, Ordinal, Sequence};
