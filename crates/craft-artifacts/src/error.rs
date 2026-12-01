//! Error type.

use crate::types::Sha256Hex;

/// Artifact storage error.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ArtifactError {
    /// No such object.
    #[error("artifact object {0} not found")]
    NotFound(Sha256Hex),
    /// Stored bytes do not match the recorded hash or size. The object must
    /// not be trusted; restore it from a backup or drop the artifact.
    #[error("artifact object {sha256} is corrupt: {detail}")]
    Corrupt {
        /// Object whose content failed verification.
        sha256: Sha256Hex,
        /// What was wrong (size mismatch, hash mismatch).
        detail: String,
    },
    /// Content larger than the allowed maximum.
    #[error("artifact exceeds the size limit of {limit} bytes")]
    TooLarge {
        /// The limit that was exceeded.
        limit: u64,
    },
    /// A hash string is not 64 lowercase hex characters.
    #[error("invalid sha-256 hex string")]
    InvalidHash,
    /// Content type is not a plain `type/subtype`.
    #[error("invalid content type")]
    InvalidContentType,
    /// Requested byte range lies outside the object.
    #[error("range {offset}+{length:?} is outside an object of {size} bytes")]
    RangeOutOfBounds {
        /// Requested start.
        offset: u64,
        /// Requested length.
        length: Option<u64>,
        /// Object size.
        size: u64,
    },
    /// The artifact id is already registered for different content.
    #[error("artifact id is already used for different content")]
    IdConflict,
    /// Text redaction was required but the content is not UTF-8 text.
    #[error("content is not UTF-8 text and cannot be redacted")]
    NotText,
    /// Underlying I/O failure.
    #[error("artifact storage I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// A metadata file could not be parsed.
    #[error("artifact metadata is unreadable: {0}")]
    Metadata(String),
}
