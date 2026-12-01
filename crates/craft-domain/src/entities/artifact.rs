//! Artifacts: large or binary outputs stored outside the event log.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::common::validate_label;
use crate::errors::{DomainResult, ValidationError};
use crate::ids::{ArtifactId, ItemId, SessionId, TurnId};

/// A stable reference to a stored [`Artifact`], used by records that point at
/// large payloads (provider requests/responses, tool inputs/outputs,
/// checkpoints, replay inputs) instead of embedding them.
///
/// The optional `sha256` pins the exact content so that a reference stays
/// verifiable even after the blob moves between storage tiers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ArtifactRef {
    /// Artifact metadata record.
    pub artifact_id: ArtifactId,
    /// Lowercase hex SHA-256 of the content, if known.
    #[serde(default)]
    pub sha256: Option<String>,
}

impl ArtifactRef {
    /// Reference an artifact without pinning its hash.
    #[must_use]
    pub const fn new(artifact_id: ArtifactId) -> Self {
        Self {
            artifact_id,
            sha256: None,
        }
    }

    /// Reference an artifact and pin its content hash.
    pub fn with_hash(artifact_id: ArtifactId, sha256: impl Into<String>) -> DomainResult<Self> {
        let sha256 = sha256.into();
        validate_sha256("sha256", &sha256)?;
        Ok(Self {
            artifact_id,
            sha256: Some(sha256),
        })
    }
}

/// Require 64 lowercase hex characters.
pub(crate) fn validate_sha256(field: &'static str, h: &str) -> Result<(), ValidationError> {
    if h.len() == 64 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(())
    } else {
        Err(ValidationError::new(
            field,
            "must be 64 lowercase hex characters",
        ))
    }
}

/// A stored blob (diff, image, log, attachment, tool output, ...).
///
/// The bytes live in artifact storage under [`Artifact::storage_key`]; the
/// domain only keeps metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    /// Identity.
    pub id: ArtifactId,
    /// Owning session.
    pub session_id: SessionId,
    /// Turn that produced it.
    #[serde(default)]
    pub turn_id: Option<TurnId>,
    /// Item that references it.
    #[serde(default)]
    pub item_id: Option<ItemId>,
    /// Display name (not a path).
    pub name: String,
    /// IANA media type, e.g. `text/x-diff`.
    pub media_type: String,
    /// Size in bytes.
    pub size_bytes: u64,
    /// Lowercase hex SHA-256 of the content, if computed.
    #[serde(default)]
    pub sha256: Option<String>,
    /// Opaque relative key within artifact storage.
    pub storage_key: String,
    /// Creation time.
    pub created_at: DateTime<Utc>,
}

impl Artifact {
    /// Create artifact metadata, validating the storage key against path
    /// traversal and the hash format.
    pub fn new(
        session_id: SessionId,
        name: impl Into<String>,
        media_type: impl Into<String>,
        size_bytes: u64,
        sha256: Option<String>,
        storage_key: impl Into<String>,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        let name = name.into();
        let media_type = media_type.into();
        let storage_key = storage_key.into();
        validate_label("name", &name, 255)?;
        validate_media_type(&media_type)?;
        validate_storage_key(&storage_key)?;
        if let Some(h) = &sha256
            && !(h.len() == 64 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        {
            return Err(
                ValidationError::new("sha256", "must be 64 lowercase hex characters").into(),
            );
        }
        Ok(Self {
            id: ArtifactId::new(),
            session_id,
            turn_id: None,
            item_id: None,
            name,
            media_type,
            size_bytes,
            sha256,
            storage_key,
            created_at: now,
        })
    }
}

fn validate_media_type(mt: &str) -> Result<(), ValidationError> {
    let ok = mt.len() <= 127
        && mt.split_once('/').is_some_and(|(a, b)| {
            !a.is_empty()
                && !b.is_empty()
                && mt.bytes().all(|c| {
                    c.is_ascii_alphanumeric() || matches!(c, b'/' | b'.' | b'+' | b'-' | b'_')
                })
        });
    if ok {
        Ok(())
    } else {
        Err(ValidationError::new(
            "media_type",
            "must look like `type/subtype`",
        ))
    }
}

/// Storage keys are opaque but must be *relative*, free of traversal
/// segments, backslashes and NUL, so a storage adapter that maps them onto a
/// filesystem cannot be steered outside its root.
fn validate_storage_key(key: &str) -> Result<(), ValidationError> {
    let bad = key.is_empty()
        || key.len() > 512
        || key.starts_with('/')
        || key.contains('\\')
        || key.contains('\0')
        || key
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..");
    if bad {
        Err(ValidationError::new(
            "storage_key",
            "must be a relative key without empty, `.` or `..` segments",
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;

    fn make(key: &str, sha: Option<String>, mt: &str) -> DomainResult<Artifact> {
        Artifact::new(SessionId::new(), "out.diff", mt, 10, sha, key, test_epoch())
    }

    #[test]
    fn accepts_normal_artifacts() {
        assert!(make("ses/abc/out.diff", None, "text/x-diff").is_ok());
        assert!(make("a", Some("a".repeat(64)), "image/svg+xml").is_ok());
    }

    #[test]
    fn rejects_path_traversal_keys() {
        for k in [
            "",
            "/etc/passwd",
            "../x",
            "a/../b",
            "a/./b",
            "a//b",
            "a\\b",
            "a\0b",
            "a/",
        ] {
            assert!(make(k, None, "text/plain").is_err(), "{k:?}");
        }
    }

    #[test]
    fn rejects_bad_hash_and_media_type() {
        assert!(make("k", Some("ABC".into()), "text/plain").is_err());
        assert!(make("k", Some("A".repeat(64)), "text/plain").is_err());
        assert!(make("k", None, "plain").is_err());
        assert!(make("k", None, "text/").is_err());
        assert!(make("k", None, "te xt/plain").is_err());
    }
}
