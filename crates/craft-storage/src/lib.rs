//! # craft-storage
//!
//! The SQLite (SQLx) implementation of every persistence port defined in `craft-application`
//! (ADR 0006, ADR 0011, ADR 0012). One type, [`SqliteStore`], implements:
//!
//! | Area | Ports |
//! |---|---|
//! | Tenancy | `OrganizationRepo`, `UserRepo`, `ProjectRepo`, `WorkspaceRepo` |
//! | Sessions | `SessionRepo`, `TurnRepo`, `ItemRepo`, `TranscriptStore` |
//! | Execution plane | `RuntimeRepo`, `WorkerRepo`, `LeaseRepo`, `ExecutionRepo`, `ProviderInvocationRepo`, `ToolExecutionRepo`, `ProcessRepo` |
//! | Clients | `ClientRepo`, `AttachmentRepo` |
//! | Permissions | `ApprovalRepo`, `PolicyRepo`, `DelegationRepo` |
//! | History | `EventStore`, `OutboxStore`, `UnitOfWork` |
//! | Recovery and debugging | `CheckpointStore`, `SnapshotStore`, `ReplayStore`, `RedactionStore`, `SpanStore` |
//! | Checkpoints and rewind | `FileSnapshotRepo` (migration 0004, ADR 0021) |
//! | Instruction memory | `InstructionActivationRepo` (migration 0022, WP12) |
//! | Agentic memory | `MemoryRepository` (migration 0020, WP12: entries, revisions, links, claims, change feed) |
//! | Cross-cutting | `UsageRepo`, `ConfigStore`, `IdempotencyStore` |
//! | Credentials | `ApiTokenRepo` (salted digests only; schema version 2) |
//! | Background work | `BackgroundStore` (tasks and wake-up notices; not part of a `WriteBatch`) |
//!
//! Not implemented here, on purpose: `ArtifactStore` is a content-addressed **blob** port whose
//! implementation is `craft-artifacts` (bytes never go into relational rows, PRD 04 9.3); this
//! crate keeps only artifact *metadata* ([`SqliteStore::put_artifact`]). `TelemetrySink`,
//! `WorkerGateway`, `ApprovalSink`, `EventPublisher` and `ProviderUsageSink` are not persistence
//! ports (services compose them from the ones above).
//!
//! ## Guarantees
//!
//! * **Atomic append.** Sequence allocation, event rows, outbox rows and the session's
//!   `last_event_sequence` change in one transaction; sequences are gapless per session.
//! * **Fencing in the same transaction.** A stale worker generation or lease is rejected before
//!   anything is written.
//! * **All-or-nothing batches.** `UnitOfWork::commit` applies a `WriteBatch` in one
//!   `BEGIN IMMEDIATE` transaction.
//! * **Single writer.** Writers queue in-process; readers use a bounded pool and never block
//!   the writer (WAL).
//! * **Typed errors only.** Every failure is a `PortError`; messages never contain SQL, bound
//!   values or stored content.
//!
//! ## Opening a store
//!
//! ```no_run
//! # async fn demo() -> Result<(), craft_storage::StorageError> {
//! use craft_storage::{SqliteStore, StorageConfig};
//! let store = SqliteStore::open(StorageConfig::file("/var/lib/craft/craft.db")).await?;
//! let health = store.health().await?;
//! assert!(health.foreign_keys);
//! store.close().await;
//! # Ok(()) }
//! ```
//!
//! See `docs/architecture/persistence.md` for the schema, transaction boundaries and benchmark
//! results, and `docs/operations/backups.md` for backup and restore.

#![warn(missing_docs)]

mod api_tokens;
mod approvals;
mod background;
mod codec;
mod config;
mod entities;
mod error;
mod events;
mod execution;
mod file_snapshots;
mod hub;
mod instructions;
mod memory;
mod misc;
mod recovery;
mod runtime;
mod sessions;
mod spans;
mod store;
mod stored;
mod turns;
mod uow;

pub use config::{Location, StorageConfig, Synchronous};
pub use error::StorageError;
pub use store::{
    HealthReport, IntegrityReport, SqliteStore, embedded_migrator, latest_schema_version,
};
