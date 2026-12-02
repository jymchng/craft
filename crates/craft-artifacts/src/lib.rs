//! # craft-artifacts
//!
//! Content-addressed storage for large or binary payloads (diffs, logs,
//! images, raw provider payloads, tool outputs) that must not live in
//! relational rows or the event log.
//!
//! * [`ArtifactBackend`]: the storage trait (streaming `put`, bounded `read`
//!   and `open`, `stat`, `delete`, orphan detection). Remote object storage
//!   implements the same trait.
//! * [`LocalFsArtifactStore`]: sharded `ab/cd/<sha256>` layout, atomic writes
//!   (temp file, `fsync`, rename), deduplication by hash with per-artifact
//!   registrations, verify-on-read, `0600`/`0700` permissions, crash-safe
//!   staging.
//! * [`RedactingWriter`] / [`put_with_policy`]: scrub secrets from text before
//!   it is stored.
//!
//! Paths are only ever built from a validated [`Sha256Hex`] and an
//! `ArtifactId`, so no caller-supplied string can escape the store. Compression
//! is deliberately not implemented; see `docs/architecture/artifact-storage.md`
//! for the decision, the erasure story (`delete` cannot reach backups) and the
//! layout.
//!
//! # Example
//!
//! ```
//! use craft_artifacts::{ArtifactBackend, ByteRange, LocalFsArtifactStore, LocalFsConfig, PutMeta};
//! use craft_domain::clock::test_epoch;
//!
//! # tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
//! let dir = tempfile::tempdir()?;
//! let store = LocalFsArtifactStore::open(dir.path().join("artifacts"), LocalFsConfig::default()).await?;
//!
//! let diff = store
//!     .put_bytes(PutMeta::new("text/x-diff", test_epoch()), b"--- a\n+++ b\n")
//!     .await?;
//! assert_eq!(diff.size, 12);
//!
//! // Identical content is stored once but registered per artifact.
//! let again = store
//!     .put_bytes(PutMeta::new("text/x-diff", test_epoch()), b"--- a\n+++ b\n")
//!     .await?;
//! assert_eq!(diff.sha256, again.sha256);
//! assert_ne!(diff.id, again.id);
//! assert_eq!(store.stat(&diff).await?.owner_count, 2);
//!
//! // Ranged, verified reads.
//! assert_eq!(store.read(&diff, ByteRange::new(0, 5)).await?, b"--- a");
//!
//! // Deleting one owner keeps the object for the other.
//! store.delete(&diff).await?;
//! assert!(store.exists(&again).await?);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! # })?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![warn(missing_docs)]

mod backend;
mod error;
mod local;
mod redact;
mod types;

pub use backend::{ArtifactBackend, ArtifactReader, MAX_INLINE_READ};
pub use error::ArtifactError;
pub use local::{LocalFsArtifactStore, LocalFsConfig};
pub use redact::{
    DEFAULT_MAX_REDACT_BYTES, Redacted, RedactingWriter, RedactionPolicy, is_text_content_type,
    put_with_policy,
};
pub use types::{
    ArtifactRef, ArtifactStat, ByteRange, Compression, DeleteOutcome, GcStats, OrphanArtifact,
    OrphanReport, Owner, PutMeta, Sha256Hex,
};
