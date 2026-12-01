//! The storage abstraction.

use std::collections::HashSet;
use std::pin::Pin;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::ids::ArtifactId;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::ArtifactError;
use crate::types::{
    ArtifactRef, ArtifactStat, ByteRange, DeleteOutcome, GcStats, OrphanReport, PutMeta,
};

/// Streaming reader returned by [`ArtifactBackend::open`].
pub type ArtifactReader = Pin<Box<dyn AsyncRead + Send>>;

/// Largest range [`ArtifactBackend::read`] returns in memory. Anything bigger
/// must be consumed through [`ArtifactBackend::open`].
pub const MAX_INLINE_READ: u64 = 64 * 1024 * 1024;

/// Content-addressed blob storage for artifacts.
///
/// Implementations: [`LocalFsArtifactStore`](crate::LocalFsArtifactStore).
/// Remote object storage (S3-compatible) can be added behind the same trait;
/// nothing in the trait assumes a filesystem.
///
/// # Semantics every backend must provide
///
/// * **Content addressing and dedup.** Identical bytes are stored once;
///   each `put` still registers its own [`ArtifactId`].
/// * **Atomic visibility.** An object is either fully stored or not visible.
/// * **Streaming with a size limit.** `put` never buffers the whole payload.
/// * **Explicit deletion.** `delete` removes one registration, and the object
///   only when no other registration remains.
/// * **Orphans are found, not guessed.** [`find_orphans`](Self::find_orphans)
///   compares registrations with the set of ids the database says are live;
///   [`remove_orphans`](Self::remove_orphans) only acts on a report.
///
/// Deleting here removes this store's copy only. It cannot erase backups,
/// exports, caches or telemetry that already received the data; see
/// `docs/architecture/artifact-storage.md` for the erasure strategy.
#[async_trait]
pub trait ArtifactBackend: Send + Sync + std::fmt::Debug {
    /// Store the bytes from `reader`, hashing while streaming.
    async fn put(
        &self,
        meta: PutMeta,
        reader: &mut (dyn AsyncRead + Send + Unpin),
    ) -> Result<ArtifactRef, ArtifactError>;

    /// Open a (range of an) object for streaming.
    async fn open(
        &self,
        artifact: &ArtifactRef,
        range: ByteRange,
    ) -> Result<ArtifactReader, ArtifactError>;

    /// Size and owner count of the object behind `artifact`.
    async fn stat(&self, artifact: &ArtifactRef) -> Result<ArtifactStat, ArtifactError>;

    /// Whether the object and this artifact's registration both exist.
    async fn exists(&self, artifact: &ArtifactRef) -> Result<bool, ArtifactError>;

    /// Remove this artifact's registration, and the object if it was the last
    /// one. Idempotent.
    async fn delete(&self, artifact: &ArtifactRef) -> Result<DeleteOutcome, ArtifactError>;

    /// Registrations whose id is not in `live` and that were created before
    /// `created_before` (a grace period protecting artifacts whose database
    /// row is not committed yet), plus objects nobody registered.
    async fn find_orphans(
        &self,
        live: &HashSet<ArtifactId>,
        created_before: DateTime<Utc>,
    ) -> Result<OrphanReport, ArtifactError>;

    /// Remove what `report` lists, re-checking each entry first.
    async fn remove_orphans(&self, report: &OrphanReport) -> Result<GcStats, ArtifactError>;

    /// Store a byte slice.
    async fn put_bytes(&self, meta: PutMeta, bytes: &[u8]) -> Result<ArtifactRef, ArtifactError> {
        let mut r = bytes;
        self.put(meta, &mut r).await
    }

    /// Read a bounded range into memory (at most [`MAX_INLINE_READ`] bytes).
    async fn read(
        &self,
        artifact: &ArtifactRef,
        range: ByteRange,
    ) -> Result<Vec<u8>, ArtifactError> {
        let (_, len) = range.resolve(artifact.size)?;
        if len > MAX_INLINE_READ {
            return Err(ArtifactError::TooLarge {
                limit: MAX_INLINE_READ,
            });
        }
        let mut reader = self.open(artifact, range).await?;
        let cap = usize::try_from(len.min(1024 * 1024)).unwrap_or(1024 * 1024);
        let mut out = Vec::with_capacity(cap);
        reader
            .read_to_end(&mut out)
            .await
            .map_err(|e| crate::local::map_io(e, &artifact.sha256))?;
        Ok(out)
    }
}
