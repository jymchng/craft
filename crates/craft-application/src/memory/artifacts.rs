//! Content-addressed blob store for [`MemoryStore`].

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use chrono::{DateTime, Utc};
use futures::StreamExt;
use sha2::{Digest, Sha256};

use super::MemoryStore;
use crate::ports::{
    ArtifactStore, BlobInfo, ByteStream, ContentHash, PortError, PortResult, PutOutcome,
};

fn hash_of(bytes: &[u8]) -> PortResult<ContentHash> {
    let digest = Sha256::digest(bytes);
    let hex = digest.iter().fold(String::with_capacity(64), |mut s, b| {
        use std::fmt::Write as _;
        // Writing to a String cannot fail.
        let _ = write!(s, "{b:02x}");
        s
    });
    ContentHash::new(hex).map_err(|e| PortError::Other(e.to_string()))
}

fn validate_media_type(media_type: &str) -> PortResult<()> {
    let ok = media_type.len() <= 127
        && media_type
            .split_once('/')
            .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
        && media_type
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'/' | b'.' | b'+' | b'-' | b'_'));
    if ok {
        Ok(())
    } else {
        Err(PortError::Constraint(format!(
            "invalid media type `{media_type}`"
        )))
    }
}

impl MemoryStore {
    fn store_blob(
        &self,
        bytes: Bytes,
        media_type: &str,
        now: DateTime<Utc>,
    ) -> PortResult<PutOutcome> {
        validate_media_type(media_type)?;
        let hash = hash_of(&bytes)?;
        let mut blobs = self.lock_blobs();
        if let Some((info, _)) = blobs.blobs.get(&hash) {
            return Ok(PutOutcome {
                info: info.clone(),
                newly_stored: false,
            });
        }
        let info = BlobInfo {
            hash: hash.clone(),
            size_bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            media_type: media_type.to_owned(),
            created_at: now,
        };
        blobs.blobs.insert(hash, (info.clone(), bytes));
        Ok(PutOutcome {
            info,
            newly_stored: true,
        })
    }
}

#[async_trait]
impl ArtifactStore for MemoryStore {
    async fn put(
        &self,
        bytes: Bytes,
        media_type: &str,
        now: DateTime<Utc>,
    ) -> PortResult<PutOutcome> {
        self.store_blob(bytes, media_type, now)
    }

    async fn put_stream(
        &self,
        mut stream: ByteStream,
        media_type: &str,
        max_bytes: u64,
        now: DateTime<Utc>,
    ) -> PortResult<PutOutcome> {
        validate_media_type(media_type)?;
        let mut buf = BytesMut::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            let total = u64::try_from(buf.len())
                .unwrap_or(u64::MAX)
                .saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
            if total > max_bytes {
                // Nothing has been stored: the buffer is dropped.
                return Err(PortError::Constraint(format!(
                    "blob exceeds the limit of {max_bytes} bytes"
                )));
            }
            buf.extend_from_slice(&chunk);
        }
        self.store_blob(buf.freeze(), media_type, now)
    }

    async fn get(&self, hash: &ContentHash) -> PortResult<Bytes> {
        self.lock_blobs()
            .blobs
            .get(hash)
            .map(|(_, b)| b.clone())
            .ok_or_else(|| PortError::not_found("artifact_blob", hash))
    }

    async fn get_range(&self, hash: &ContentHash, offset: u64, len: u64) -> PortResult<Bytes> {
        let whole = ArtifactStore::get(self, hash).await?;
        let size = u64::try_from(whole.len()).unwrap_or(u64::MAX);
        let start = offset.min(size);
        let end = start.saturating_add(len).min(size);
        let (s, e) = (
            usize::try_from(start).unwrap_or(usize::MAX),
            usize::try_from(end).unwrap_or(usize::MAX),
        );
        Ok(whole.slice(s..e))
    }

    async fn open(&self, hash: &ContentHash) -> PortResult<ByteStream> {
        let whole = ArtifactStore::get(self, hash).await?;
        let chunks: Vec<PortResult<Bytes>> = whole
            .chunks(8 * 1024)
            .map(|c| Ok(Bytes::copy_from_slice(c)))
            .collect();
        Ok(futures::stream::iter(chunks).boxed())
    }

    async fn stat(&self, hash: &ContentHash) -> PortResult<Option<BlobInfo>> {
        Ok(self.lock_blobs().blobs.get(hash).map(|(i, _)| i.clone()))
    }

    async fn delete(&self, hash: &ContentHash) -> PortResult<bool> {
        Ok(self.lock_blobs().blobs.remove(hash).is_some())
    }
}
