//! Value types of the artifact API.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use craft_domain::ids::{ArtifactId, SessionId, TurnId};
use serde::{Deserialize, Serialize};

use crate::ArtifactError;

/// Lowercase hex SHA-256: exactly 64 characters from `[0-9a-f]`.
///
/// This is the **only** value the local store derives file paths from, and it
/// cannot be constructed from anything else, so no input (a crafted
/// reference, a deserialized request, a model-supplied string) can name a
/// path outside the store: there is no `/`, `.`, `\`, NUL or multibyte
/// character in a valid value.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Sha256Hex(String);

impl Sha256Hex {
    /// Validate and wrap.
    pub fn parse(s: &str) -> Result<Self, ArtifactError> {
        if s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            Ok(Self(s.to_owned()))
        } else {
            Err(ArtifactError::InvalidHash)
        }
    }

    /// Hex-encode a raw digest.
    #[must_use]
    pub fn from_digest(digest: &[u8]) -> Self {
        use std::fmt::Write as _;
        let mut s = String::with_capacity(digest.len() * 2);
        for b in digest {
            let _ = write!(s, "{b:02x}");
        }
        Self(s)
    }

    /// The hex text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// First shard (`ab`) and second shard (`cd`) of the `ab/cd/<hash>`
    /// layout.
    #[must_use]
    pub fn shards(&self) -> (&str, &str) {
        (&self.0[0..2], &self.0[2..4])
    }

    /// Relative storage key `ab/cd/<hash>` (valid as
    /// [`craft_domain::entities::Artifact::storage_key`]).
    #[must_use]
    pub fn storage_key(&self) -> String {
        let (a, b) = self.shards();
        format!("{a}/{b}/{}", self.0)
    }
}

impl fmt::Display for Sha256Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Sha256Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sha256Hex({})", self.0)
    }
}

impl FromStr for Sha256Hex {
    type Err = ArtifactError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<String> for Sha256Hex {
    type Error = ArtifactError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Self::parse(&s)
    }
}

impl From<Sha256Hex> for String {
    fn from(h: Sha256Hex) -> String {
        h.0
    }
}

impl Serialize for Sha256Hex {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Sha256Hex {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// How the stored bytes are encoded.
///
/// Only `None` exists today: see `docs/architecture/artifact-storage.md` for
/// why compression is not implemented yet. The field is part of
/// [`ArtifactRef`] so that adding an encoding later is not a breaking change
/// for stored references.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Compression {
    /// Stored as is.
    #[default]
    None,
}

/// Reference to stored content. Self-describing: everything needed to read,
/// verify and cite the artifact is in the reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRef {
    /// Identity of this artifact (metadata owner), unique per logical artifact.
    pub id: ArtifactId,
    /// Content hash; also the storage address.
    pub sha256: Sha256Hex,
    /// Size of the stored bytes.
    pub size: u64,
    /// Media type, `type/subtype`.
    pub content_type: String,
    /// When the artifact was stored.
    pub created_at: DateTime<Utc>,
    /// Encoding of the stored bytes.
    #[serde(default)]
    pub compression: Compression,
}

impl ArtifactRef {
    /// Relative storage key, for
    /// [`craft_domain::entities::Artifact::storage_key`].
    #[must_use]
    pub fn storage_key(&self) -> String {
        self.sha256.storage_key()
    }
}

/// Who an artifact belongs to; recorded next to the content for garbage
/// collection diagnostics. Authority over ownership stays with the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owner {
    /// Owning session.
    pub session_id: SessionId,
    /// Turn that produced it.
    #[serde(default)]
    pub turn_id: Option<TurnId>,
}

/// Metadata supplied with a `put`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutMeta {
    /// Identity to register; a fresh one is generated when `None`.
    pub id: Option<ArtifactId>,
    /// Media type (`type/subtype`).
    pub content_type: String,
    /// Owner, recorded for diagnostics.
    pub owner: Option<Owner>,
    /// Creation time (callers pass a clock reading).
    pub created_at: DateTime<Utc>,
    /// Per-call size cap, applied together with the store-wide maximum (the
    /// smaller wins).
    pub max_size: Option<u64>,
}

impl PutMeta {
    /// Metadata with a generated id and no owner.
    #[must_use]
    pub fn new(content_type: impl Into<String>, created_at: DateTime<Utc>) -> Self {
        Self {
            id: None,
            content_type: content_type.into(),
            owner: None,
            created_at,
            max_size: None,
        }
    }

    /// Register under a specific id.
    #[must_use]
    pub fn with_id(mut self, id: ArtifactId) -> Self {
        self.id = Some(id);
        self
    }

    /// Record the owner.
    #[must_use]
    pub fn with_owner(mut self, owner: Owner) -> Self {
        self.owner = Some(owner);
        self
    }

    /// Cap the size for this call.
    #[must_use]
    pub fn with_max_size(mut self, max: u64) -> Self {
        self.max_size = Some(max);
        self
    }
}

/// A byte range to read: `length: None` reads to the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    /// First byte.
    pub offset: u64,
    /// Number of bytes, or to the end.
    pub length: Option<u64>,
}

impl ByteRange {
    /// The whole object.
    pub const FULL: Self = Self {
        offset: 0,
        length: None,
    };

    /// `length` bytes starting at `offset`.
    #[must_use]
    pub const fn new(offset: u64, length: u64) -> Self {
        Self {
            offset,
            length: Some(length),
        }
    }

    /// Everything from `offset`.
    #[must_use]
    pub const fn from_offset(offset: u64) -> Self {
        Self {
            offset,
            length: None,
        }
    }

    /// Whether this is the whole object of `size` bytes.
    #[must_use]
    pub fn is_full(&self, size: u64) -> bool {
        self.offset == 0 && self.length.is_none_or(|l| l == size)
    }

    /// Validate against `size`, returning `(offset, length)`. A range that
    /// starts at `size` with length 0 is valid (empty); anything reaching past
    /// the end is an error rather than being silently clamped.
    pub fn resolve(&self, size: u64) -> Result<(u64, u64), ArtifactError> {
        let oob = || ArtifactError::RangeOutOfBounds {
            offset: self.offset,
            length: self.length,
            size,
        };
        if self.offset > size {
            return Err(oob());
        }
        let len = match self.length {
            Some(l) => {
                let end = self.offset.checked_add(l).ok_or_else(oob)?;
                if end > size {
                    return Err(oob());
                }
                l
            }
            None => size - self.offset,
        };
        Ok((self.offset, len))
    }
}

/// Result of [`ArtifactBackend::stat`](crate::ArtifactBackend::stat).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtifactStat {
    /// Size of the stored object.
    pub size: u64,
    /// Number of artifact ids that currently reference the object.
    pub owner_count: usize,
}

/// Result of [`ArtifactBackend::delete`](crate::ArtifactBackend::delete).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeleteOutcome {
    /// This artifact's registration was removed.
    pub registration_removed: bool,
    /// The underlying object was removed because no other artifact used it.
    pub object_removed: bool,
}

/// Registration without a live owner.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OrphanArtifact {
    /// The artifact id nothing references any more.
    pub id: ArtifactId,
    /// Its content.
    pub sha256: Sha256Hex,
}

/// Output of [`ArtifactBackend::find_orphans`](crate::ArtifactBackend::find_orphans).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OrphanReport {
    /// Registered artifacts that are not in the live set.
    pub artifacts: Vec<OrphanArtifact>,
    /// Objects with no registration at all (e.g. a crash between writing the
    /// object and registering it).
    pub unowned_objects: Vec<Sha256Hex>,
}

impl OrphanReport {
    /// Whether there is nothing to collect.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.artifacts.is_empty() && self.unowned_objects.is_empty()
    }
}

/// Result of [`ArtifactBackend::remove_orphans`](crate::ArtifactBackend::remove_orphans).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GcStats {
    /// Registrations removed.
    pub registrations_removed: usize,
    /// Objects removed.
    pub objects_removed: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_validation() {
        let ok = "a".repeat(64);
        assert!(Sha256Hex::parse(&ok).is_ok());
        for bad in [
            "",
            &"a".repeat(63),
            &"a".repeat(65),
            &"A".repeat(64),
            &format!("../{}", "a".repeat(61)),
            &format!("{}/", "a".repeat(63)),
            &format!("{}\0", "a".repeat(63)),
            &"é".repeat(32),
            &format!("{}%2e", "a".repeat(62)),
        ] {
            assert!(Sha256Hex::parse(bad).is_err(), "{bad:?}");
        }
        assert!(serde_json::from_str::<Sha256Hex>("\"../../etc/passwd\"").is_err());
    }

    #[test]
    fn storage_key_shape() {
        let h = Sha256Hex::parse(&format!("abcd{}", "0".repeat(60))).unwrap();
        assert_eq!(h.storage_key(), format!("ab/cd/abcd{}", "0".repeat(60)));
    }

    #[test]
    fn range_resolution() {
        let r = |o, l: Option<u64>| {
            ByteRange {
                offset: o,
                length: l,
            }
            .resolve(10)
        };
        assert_eq!(r(0, None).unwrap(), (0, 10));
        assert_eq!(r(3, None).unwrap(), (3, 7));
        assert_eq!(r(3, Some(4)).unwrap(), (3, 4));
        assert_eq!(r(10, Some(0)).unwrap(), (10, 0));
        assert_eq!(r(10, None).unwrap(), (10, 0));
        assert!(r(11, None).is_err());
        assert!(r(5, Some(6)).is_err());
        assert!(r(u64::MAX, Some(2)).is_err());
        assert!(r(1, Some(u64::MAX)).is_err());
        assert!(ByteRange::FULL.is_full(10));
        assert!(ByteRange::new(0, 10).is_full(10));
        assert!(!ByteRange::new(0, 9).is_full(10));
    }
}
