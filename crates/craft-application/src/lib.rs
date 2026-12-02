//! # craft-application
//!
//! The application layer of craft. In this wave it contains the **ports**:
//! the traits that every infrastructure crate (`craft-storage`, provider,
//! execution, ...) implements and every service (session, turn, event,
//! approval, orchestration -- a later wave) consumes, plus the test doubles and
//! contract suites that keep all implementations honest.
//!
//! ## Module map
//!
//! | Module | Contents |
//! |---|---|
//! | [`services`] | the application service layer: sessions, turns, events and subscriptions, approvals, orchestration, recovery, diagnostics |
//! | [`ports`] | repository, event-store, outbox, unit-of-work, blob-store, telemetry and runtime-facing traits, [`PortError`](ports::PortError), pagination |
//! | `memory` (feature `memory`) | complete in-memory implementations of the repository and event-store ports, for tests of services/server/runtime without SQLite |
//! | `contract` (feature `contract-tests`) | backend-independent contract test suites; `craft-storage` runs the same suites against SQLite |
//!
//! ## Architectural rules
//!
//! 1. **Ports are the only way to durable state.** Services depend on
//!    `Arc<dyn Port>`; only the daemon's composition root names concrete
//!    backends (ADR 0007).
//! 2. **State change and events commit together** ([`ports::UnitOfWork`],
//!    [`ports::SessionRepo::create`], ...); there is no code path that persists
//!    state and "later" its events (ADR 0011).
//! 3. **Stale writers are fenced at the store.** [`ports::EventStore::append`]
//!    and the worker gateway validate fencing tokens atomically with the write.
//! 4. **No hidden background work.** Nothing here spawns tasks; relays,
//!    sweepers and supervisors are owned by later crates with explicit
//!    lifecycles.
//! 5. **Telemetry is never required for correctness**
//!    ([`ports::TelemetrySink`] is lossy and non-blocking).
//!
//! See `docs/architecture/component-boundaries.md` and
//! `docs/adr/0011-unit-of-work-and-ports.md`.

#![warn(missing_docs)]

pub mod ports;
pub mod services;

#[cfg(feature = "memory")]
pub mod memory;

#[cfg(feature = "contract-tests")]
pub mod contract;

pub use ports::{PortError, PortResult};
