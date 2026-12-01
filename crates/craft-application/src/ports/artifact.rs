//! The blob store behind [`Artifact`](craft_domain::entities::Artifact)
//! metadata: content-addressed, immutable, streaming-friendly.
//!
//! Blobs are identified by the lowercase hex **SHA-256 of their content**
//! ([`ContentHash`]). Storing the same bytes twice is a no-op that returns the
//! existing blob, so artifact references (`ArtifactRef::sha256`) stay valid and
//! verifiable even when a blob moves between storage tiers.
//!
//! Streaming: large payloads (raw provider streams, process logs) are written
//! with [`ArtifactStore::put_stream`] and read with
//! [`ArtifactStore::open`] / [`ArtifactStore::get_range`] without holding the
//! whole content in memory. `bytes::Bytes` chunks keep the signature free of
//! runtime-specific reader types; adapters over `tokio::io` are trivial.
//!
//! Access control is **not** the blob store's concern: access to a session
//! does not imply access to its artifacts, and the application layer decides
//! (PRD 04 §14.3). The store only guarantees integrity and bounded resource use.

use std::fmt;
use std::str::FromStr;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use craft_domain::errors::ValidationError;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};

use super::error::PortResult;

/// A stream of blob chunks.
pub type ByteStream = BoxStream<'static, PortResult<Bytes>>;

/// Lowercase hex SHA-256 digest (64 characters).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ContentHash(String);

impl ContentHash {
    /// Validate a digest string.
    pub fn new(hex: impl Into<String>) -> Result<Self, ValidationError> {
        let hex = hex.into();
        if hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            Ok(Self(hex))
        } else {
            Err(ValidationError::new(
                "sha256",
                "must be 64 lowercase hex characters",
            ))
        }
    }

    /// The digest text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ContentHash {
    type Err = ValidationError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl TryFrom<String> for ContentHash {
    type Error = ValidationError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<ContentHash> for String {
    fn from(h: ContentHash) -> String {
        h.0
    }
}

/// Description of a stored blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobInfo {
    /// Content address.
    pub hash: ContentHash,
    /// Size in bytes.
    pub size_bytes: u64,
    /// IANA media type given at first store.
    pub media_type: String,
    /// When the blob was first stored.
    pub created_at: DateTime<Utc>,
}

/// Result of a store call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutOutcome {
    /// The blob.
    pub info: BlobInfo,
    /// `false` when identical content already existed (deduplicated).
    pub newly_stored: bool,
}

/// Content-addressed blob storage.
///
/// Contract: after `put`/`put_stream` returns, `get(hash)` returns exactly the
/// stored bytes and the hash equals the SHA-256 of those bytes; a blob is
/// either fully visible or absent (no partial blobs); `put_stream` enforces
/// `max_bytes` (exceeding it fails with
/// [`PortError::Constraint`](super::PortError::Constraint) and stores nothing).
#[async_trait]
pub trait ArtifactStore: Send + Sync {
    /// Store `bytes`.
    async fn put(
        &self,
        bytes: Bytes,
        media_type: &str,
        now: DateTime<Utc>,
    ) -> PortResult<PutOutcome>;

    /// Store content arriving as a stream, up to `max_bytes`.
    async fn put_stream(
        &self,
        stream: ByteStream,
        media_type: &str,
        max_bytes: u64,
        now: DateTime<Utc>,
    ) -> PortResult<PutOutcome>;

    /// Whole content.
    async fn get(&self, hash: &ContentHash) -> PortResult<Bytes>;

    /// `len` bytes starting at `offset` (clamped to the blob size).
    async fn get_range(&self, hash: &ContentHash, offset: u64, len: u64) -> PortResult<Bytes>;

    /// Content as a chunk stream.
    async fn open(&self, hash: &ContentHash) -> PortResult<ByteStream>;

    /// Metadata, `None` if absent.
    async fn stat(&self, hash: &ContentHash) -> PortResult<Option<BlobInfo>>;

    /// Whether the blob exists.
    async fn exists(&self, hash: &ContentHash) -> PortResult<bool> {
        Ok(self.stat(hash).await?.is_some())
    }

    /// Delete the blob; returns whether it existed. The caller (retention /
    /// redaction workflow) is responsible for references.
    async fn delete(&self, hash: &ContentHash) -> PortResult<bool>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_validation() {
        assert!(ContentHash::new("a".repeat(64)).is_ok());
        assert!(ContentHash::new("A".repeat(64)).is_err());
        assert!(ContentHash::new("a".repeat(63)).is_err());
        assert!(ContentHash::new("g".repeat(64)).is_err());
        let h: ContentHash = "0".repeat(64).parse().unwrap();
        assert_eq!(
            serde_json::to_string(&h).unwrap(),
            format!("\"{}\"", "0".repeat(64))
        );
        assert!(serde_json::from_str::<ContentHash>("\"xyz\"").is_err());
    }
}
