use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ids::ArtifactId;

wire_enum!(
    /// How sensitive an artifact's content is; decides which grant `artifact.read`
    /// requires (PRD 04 section 14.3).
    ArtifactSensitivity {
        /// Normalized, user-visible content (transcript attachments, normalized
        /// provider representations). Needs the `artifact.read` grant.
        Standard => "standard",
        /// Detailed tool inputs/outputs and execution context captured at the
        /// `diagnostic` capture level. Needs `artifact.read` **and**
        /// `raw_payload.read`.
        Diagnostic => "diagnostic",
        /// Raw provider request/response bodies or raw streams. Needs
        /// `artifact.read` **and** `raw_payload.read`; subject to stricter
        /// retention.
        Raw => "raw",
    }
);

impl ArtifactSensitivity {
    /// Whether reading needs the elevated `raw_payload.read` grant in addition
    /// to `artifact.read`. `Unknown` is treated as sensitive (fail closed).
    #[must_use]
    pub const fn requires_raw_grant(self) -> bool {
        !matches!(self, Self::Standard)
    }
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn default_sensitivity() -> ArtifactSensitivity {
    ArtifactSensitivity::Standard
}

/// A stable reference to a payload in artifact storage.
///
/// Large or sensitive content (multimodal transcript parts, provider request and
/// response bodies, tool outputs, checkpoints, diagnostic bundles) is never
/// inlined: records carry an `ArtifactRef` and clients fetch bounded ranges with
/// `artifact.read`. Holding a reference grants nothing: reading is authorized
/// separately from access to the owning session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRef {
    /// Artifact id (`art_...`).
    pub artifact_id: ArtifactId,
    /// Media type, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    /// Display or file name, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Size in bytes, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    /// Content hash, `<algorithm>:<hex>` (for example `sha256:ab12...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    /// Sensitivity class (defaults to `standard`).
    #[serde(default = "default_sensitivity")]
    pub sensitivity: ArtifactSensitivity,
    /// False when the content is no longer readable (retention expiry, deletion,
    /// offline storage). Reading then fails with `artifact_unavailable`; clients
    /// show the record's `fallback_text` or a placeholder.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub available: bool,
    /// True when the content was redacted by a redaction request.
    #[serde(default, skip_serializing_if = "is_false")]
    pub redacted: bool,
    /// When retention will remove the content, if scheduled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}

impl ArtifactRef {
    /// A reference to `artifact_id` with all optional metadata absent.
    #[must_use]
    pub fn new(artifact_id: ArtifactId) -> Self {
        Self {
            artifact_id,
            media_type: None,
            name: None,
            size_bytes: None,
            content_hash: None,
            sensitivity: ArtifactSensitivity::Standard,
            available: true,
            redacted: false,
            expires_at: None,
        }
    }
}
