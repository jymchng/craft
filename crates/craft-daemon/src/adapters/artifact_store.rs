//! [`FsArtifactStore`]: the application [`ArtifactStore`] port over
//! `craft-artifacts`' [`LocalFsArtifactStore`].
//!
//! The two models differ. The port is a plain content-addressed blob store
//! (`hash -> bytes`). The backend addresses an object by a full
//! [`ArtifactRef`] (artifact id, hash, size, content type) and tracks one
//! *registration* per artifact id so that orphaned objects can be collected.
//!
//! The adapter bridges them with a small **hash index**: for every blob it
//! stores through the port it keeps `<index>/<aa>/<hash>.json` holding the
//! `ArtifactRef` of the registration it owns. The index is written atomically
//! *after* the object is durable, so a crash in between leaves an object
//! without an index entry: `get` reports it as absent and a later `put` of the
//! same content repairs the entry. Nothing ever points at a missing object.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use craft_application::ports::{
    ArtifactStore, BlobInfo, ByteStream, ContentHash, PortError, PortResult, PutOutcome,
};
use craft_artifacts::{
    ArtifactBackend, ArtifactError, ArtifactRef, ByteRange, LocalFsArtifactStore, LocalFsConfig,
    PutMeta,
};
use futures::{StreamExt, TryStreamExt};
use tokio_util::io::{ReaderStream, StreamReader};

/// Content-addressed artifact storage on the local file system.
#[derive(Debug, Clone)]
pub struct FsArtifactStore {
    backend: Arc<LocalFsArtifactStore>,
    index_root: PathBuf,
}

impl FsArtifactStore {
    /// Open (creating when missing) the store under `root`: objects live in
    /// `root/objects`, the hash index in `root/index`.
    ///
    /// # Errors
    ///
    /// When a directory cannot be created or opened.
    pub async fn open(root: &Path) -> PortResult<Self> {
        let backend = LocalFsArtifactStore::open(root.join("objects"), LocalFsConfig::default())
            .await
            .map_err(map_error)?;
        let index_root = root.join("index");
        create_private_dir(&index_root).await?;
        Ok(Self {
            backend: Arc::new(backend),
            index_root,
        })
    }

    /// The underlying backend (retention and orphan collection use it).
    #[must_use]
    pub fn backend(&self) -> &Arc<LocalFsArtifactStore> {
        &self.backend
    }

    fn index_path(&self, hash: &str) -> PathBuf {
        let shard = hash.get(..2).unwrap_or("00");
        self.index_root.join(shard).join(format!("{hash}.json"))
    }

    async fn read_index(&self, hash: &str) -> PortResult<Option<ArtifactRef>> {
        match tokio::fs::read(self.index_path(hash)).await {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|e| PortError::Corrupt(format!("artifact index entry {hash}: {e}"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error("read the artifact index", &e)),
        }
    }

    async fn write_index(&self, artifact: &ArtifactRef) -> PortResult<()> {
        let path = self.index_path(artifact.sha256.as_str());
        if let Some(parent) = path.parent() {
            create_private_dir(parent).await?;
        }
        let body = serde_json::to_vec(artifact)
            .map_err(|e| PortError::Other(format!("cannot encode an artifact index entry: {e}")))?;
        let tmp = path.with_extension(format!("tmp.{}", craft_domain::ids::ArtifactId::new()));
        if let Err(e) = tokio::fs::write(&tmp, &body).await {
            return Err(io_error("write the artifact index", &e));
        }
        if let Err(e) = tokio::fs::rename(&tmp, &path).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(io_error("publish the artifact index", &e));
        }
        Ok(())
    }

    /// Register `stored` (what the backend just wrote) in the index unless the
    /// hash is already indexed; returns the registration that is indexed.
    async fn settle(&self, stored: ArtifactRef) -> PortResult<(ArtifactRef, bool)> {
        if let Some(existing) = self.read_index(stored.sha256.as_str()).await?
            && self.backend.exists(&existing).await.map_err(map_error)?
        {
            if existing.id != stored.id {
                // Identical content was stored before: keep one registration.
                let _ = self.backend.delete(&stored).await;
            }
            return Ok((existing, false));
        }
        self.write_index(&stored).await?;
        Ok((stored, true))
    }

    async fn require(&self, hash: &ContentHash) -> PortResult<ArtifactRef> {
        self.read_index(hash.as_str())
            .await?
            .ok_or_else(|| PortError::not_found("artifact", hash))
    }
}

fn info(artifact: &ArtifactRef) -> PortResult<BlobInfo> {
    Ok(BlobInfo {
        hash: ContentHash::new(artifact.sha256.as_str())
            .map_err(|e| PortError::Corrupt(e.to_string()))?,
        size_bytes: artifact.size,
        media_type: artifact.content_type.clone(),
        created_at: artifact.created_at,
    })
}

fn map_error(error: ArtifactError) -> PortError {
    match error {
        ArtifactError::NotFound(hash) => PortError::not_found("artifact", hash.as_str()),
        ArtifactError::Corrupt { sha256, detail } => {
            PortError::Corrupt(format!("artifact {}: {detail}", sha256.as_str()))
        }
        ArtifactError::TooLarge { .. }
        | ArtifactError::InvalidHash
        | ArtifactError::InvalidContentType
        | ArtifactError::RangeOutOfBounds { .. }
        | ArtifactError::NotText => PortError::Constraint(error.to_string()),
        ArtifactError::IdConflict => PortError::conflict("artifact", "unused id", "id in use"),
        ArtifactError::Io(e) => PortError::Unavailable(format!("artifact storage i/o: {e}")),
        other => PortError::Other(other.to_string()),
    }
}

fn io_error(action: &str, error: &std::io::Error) -> PortError {
    PortError::Unavailable(format!("cannot {action}: {error}"))
}

async fn create_private_dir(path: &Path) -> PortResult<()> {
    let mut builder = tokio::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder
        .create(path)
        .await
        .map_err(|e| io_error("create the artifact index directory", &e))
}

#[async_trait]
impl ArtifactStore for FsArtifactStore {
    async fn put(
        &self,
        bytes: Bytes,
        media_type: &str,
        now: DateTime<Utc>,
    ) -> PortResult<PutOutcome> {
        let stored = self
            .backend
            .put_bytes(PutMeta::new(media_type, now), &bytes)
            .await
            .map_err(map_error)?;
        let (artifact, newly_stored) = self.settle(stored).await?;
        Ok(PutOutcome {
            info: info(&artifact)?,
            newly_stored,
        })
    }

    async fn put_stream(
        &self,
        stream: ByteStream,
        media_type: &str,
        max_bytes: u64,
        now: DateTime<Utc>,
    ) -> PortResult<PutOutcome> {
        let mut reader = StreamReader::new(stream.map_err(std::io::Error::other));
        let stored = self
            .backend
            .put(
                PutMeta::new(media_type, now).with_max_size(max_bytes),
                &mut reader,
            )
            .await
            .map_err(map_error)?;
        let (artifact, newly_stored) = self.settle(stored).await?;
        Ok(PutOutcome {
            info: info(&artifact)?,
            newly_stored,
        })
    }

    async fn get(&self, hash: &ContentHash) -> PortResult<Bytes> {
        let artifact = self.require(hash).await?;
        self.backend
            .read(&artifact, ByteRange::from_offset(0))
            .await
            .map(Bytes::from)
            .map_err(map_error)
    }

    async fn get_range(&self, hash: &ContentHash, offset: u64, len: u64) -> PortResult<Bytes> {
        let artifact = self.require(hash).await?;
        self.backend
            .read(&artifact, ByteRange::new(offset, len))
            .await
            .map(Bytes::from)
            .map_err(map_error)
    }

    async fn open(&self, hash: &ContentHash) -> PortResult<ByteStream> {
        let artifact = self.require(hash).await?;
        let reader = self
            .backend
            .open(&artifact, ByteRange::from_offset(0))
            .await
            .map_err(map_error)?;
        Ok(ReaderStream::new(reader)
            .map(|chunk| chunk.map_err(|e| io_error("read an artifact", &e)))
            .boxed())
    }

    async fn stat(&self, hash: &ContentHash) -> PortResult<Option<BlobInfo>> {
        let Some(artifact) = self.read_index(hash.as_str()).await? else {
            return Ok(None);
        };
        match self.backend.stat(&artifact).await {
            Ok(_) => info(&artifact).map(Some),
            Err(ArtifactError::NotFound(_)) => Ok(None),
            Err(e) => Err(map_error(e)),
        }
    }

    async fn delete(&self, hash: &ContentHash) -> PortResult<bool> {
        let Some(artifact) = self.read_index(hash.as_str()).await? else {
            return Ok(false);
        };
        // Index first: a crash in between leaves an unindexed object (absent
        // through the port, collectable as an orphan), never a dangling entry.
        match tokio::fs::remove_file(self.index_path(hash.as_str())).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error("remove an artifact index entry", &e)),
        }
        let outcome = self.backend.delete(&artifact).await.map_err(map_error)?;
        Ok(outcome.registration_removed || outcome.object_removed)
    }
}

#[cfg(test)]
mod tests {
    use futures::stream;

    use super::*;

    async fn store() -> (tempfile::TempDir, FsArtifactStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = FsArtifactStore::open(&dir.path().join("artifacts"))
            .await
            .unwrap();
        (dir, store)
    }

    #[tokio::test]
    async fn put_get_stat_delete_round_trip() {
        let (_dir, store) = store().await;
        let now = Utc::now();
        let first = store
            .put(Bytes::from_static(b"hello artifact"), "text/plain", now)
            .await
            .unwrap();
        assert!(first.newly_stored);
        assert_eq!(first.info.size_bytes, 14);
        let hash = first.info.hash.clone();

        assert_eq!(store.get(&hash).await.unwrap(), "hello artifact");
        assert_eq!(store.get_range(&hash, 6, 8).await.unwrap(), "artifact");
        assert_eq!(store.stat(&hash).await.unwrap(), Some(first.info.clone()));
        assert!(store.exists(&hash).await.unwrap());

        let chunks: Vec<Bytes> = store
            .open(&hash)
            .await
            .unwrap()
            .try_collect()
            .await
            .unwrap();
        assert_eq!(chunks.concat(), b"hello artifact");

        assert!(store.delete(&hash).await.unwrap());
        assert!(!store.delete(&hash).await.unwrap());
        assert_eq!(store.stat(&hash).await.unwrap(), None);
        assert!(matches!(
            store.get(&hash).await,
            Err(PortError::NotFound { .. })
        ));
    }

    #[tokio::test]
    async fn identical_content_is_stored_once() {
        let (_dir, store) = store().await;
        let now = Utc::now();
        let a = store
            .put(Bytes::from_static(b"same"), "text/plain", now)
            .await
            .unwrap();
        let b = store
            .put(Bytes::from_static(b"same"), "text/plain", now)
            .await
            .unwrap();
        assert!(a.newly_stored);
        assert!(!b.newly_stored);
        assert_eq!(a.info, b.info);
        assert_eq!(store.get(&a.info.hash).await.unwrap(), "same");
    }

    #[tokio::test]
    async fn streams_are_bounded_and_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("artifacts");
        let hash = {
            let store = FsArtifactStore::open(&root).await.unwrap();
            let body: ByteStream = stream::iter(vec![
                Ok(Bytes::from_static(b"part one, ")),
                Ok(Bytes::from_static(b"part two")),
            ])
            .boxed();
            let out = store
                .put_stream(body, "text/plain", 1024, Utc::now())
                .await
                .unwrap();
            let too_big: ByteStream = stream::iter(vec![Ok(Bytes::from(vec![0u8; 64]))]).boxed();
            assert!(matches!(
                store
                    .put_stream(too_big, "application/octet-stream", 8, Utc::now())
                    .await,
                Err(PortError::Constraint(_))
            ));
            out.info.hash
        };
        let reopened = FsArtifactStore::open(&root).await.unwrap();
        assert_eq!(reopened.get(&hash).await.unwrap(), "part one, part two");
    }

    #[tokio::test]
    async fn unknown_hash_is_absent() {
        let (_dir, store) = store().await;
        let hash = ContentHash::new("0".repeat(64)).unwrap();
        assert_eq!(store.stat(&hash).await.unwrap(), None);
        assert!(!store.exists(&hash).await.unwrap());
    }
}
