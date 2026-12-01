//! `artifact.read`, `retention.*` and `redaction.request`: bounded payload
//! reads and the data-governance workflow (PRD 04 sections 9.3, 14).

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::is_false;
use crate::dto::{
    ArtifactContent, ArtifactRef, CapturePolicy, ContentEncoding, GovernanceScopeRef,
    RedactionMode, RedactionOutcome, RedactionTarget, RetentionPolicy,
};
use crate::error::ErrorKind;
use crate::ids::{ArtifactId, SessionId};
use crate::jsonrpc::RpcError;

/// Bytes returned by `artifact.read` when `length` is absent.
pub const DEFAULT_ARTIFACT_READ_BYTES: u64 = 64 * 1024;

/// Largest range one `artifact.read` call returns. The server clamps larger
/// requests: unbounded payload retrieval does not exist. Clients page through
/// large artifacts with `offset` and `has_more`.
pub const MAX_ARTIFACT_READ_BYTES: u64 = 1024 * 1024;

/// Most targets of one `redaction.request`.
pub const MAX_REDACTION_TARGETS: usize = 500;

/// Params of `artifact.read`: a bounded range read of artifact content.
///
/// Authorization is separate from session access (PRD 04 section 14.3): the
/// caller needs the `artifact.read` grant, plus `raw_payload.read` for artifacts
/// whose sensitivity is `diagnostic` or `raw`
/// ([`ArtifactSensitivity::requires_raw_grant`](crate::dto::ArtifactSensitivity::requires_raw_grant)).
/// Failures: `-32002` (no `artifact.read`), `-32029` `raw_payload_access_denied`,
/// `-32030` `artifact_unavailable` (expired, deleted, redacted or offline).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactReadParams {
    /// Artifact.
    pub artifact_id: ArtifactId,
    /// Byte offset of the first byte (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// Maximum bytes (default [`DEFAULT_ARTIFACT_READ_BYTES`], clamped to
    /// [`MAX_ARTIFACT_READ_BYTES`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
    /// Preferred encoding; the server answers `utf8` only for valid UTF-8 and
    /// otherwise `base64`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<ContentEncoding>,
    /// Why the content is needed. Recorded in the audit trail; required for
    /// artifacts that need `raw_payload.read`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ArtifactReadParams {
    /// The effective byte count after the default and the maximum.
    #[must_use]
    pub fn effective_length(&self) -> u64 {
        self.length
            .unwrap_or(DEFAULT_ARTIFACT_READ_BYTES)
            .clamp(1, MAX_ARTIFACT_READ_BYTES)
    }
}

/// Result of `artifact.read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactReadResult {
    /// Artifact metadata (sensitivity, hash, size, retention).
    pub artifact: ArtifactRef,
    /// The requested range; `has_more` tells whether bytes follow.
    pub content: ArtifactContent,
    /// Total size of the artifact in bytes.
    pub total_size_bytes: u64,
}

/// Which scope `retention.get` / `retention.set` address. The id matching
/// `scope` is required ([`GovernanceScopeRef::is_consistent`]). `global` needs
/// an administrator; `project` and `session` need the owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionGetParams {
    /// The scope.
    #[serde(flatten)]
    pub scope: GovernanceScopeRef,
}

/// Params of `retention.set`: patch semantics (absent categories and an absent
/// capture policy are unchanged).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionSetParams {
    /// The scope.
    #[serde(flatten)]
    pub scope: GovernanceScopeRef,
    /// Retention rules to set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention: Option<RetentionPolicy>,
    /// Capture policy to set. Raising the level above the current effective one
    /// needs an administrator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<CapturePolicy>,
    /// Fail with `-32005` when the stored revision differs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    /// Required when the change shortens a retention period or disables a
    /// category, because data older than the new period is purged.
    #[serde(default, skip_serializing_if = "is_false")]
    pub confirm: bool,
}

impl RetentionSetParams {
    /// Checks scope consistency, rule validity and that something is set.
    ///
    /// # Errors
    ///
    /// A `validation` [`RpcError`].
    pub fn validate(&self) -> Result<(), RpcError> {
        let fail = |reason: String| {
            Err(RpcError::from_kind(ErrorKind::Validation, reason.clone())
                .with_details(json!({"field": "retention", "reason": reason})))
        };
        if !self.scope.is_consistent() {
            return fail("scope requires exactly the matching project_id / session_id".into());
        }
        if self.retention.is_none() && self.capture.is_none() {
            return fail("set retention, capture or both".into());
        }
        if let Some(retention) = &self.retention {
            let invalid = retention.invalid_categories();
            if !invalid.is_empty() {
                return fail(format!("invalid retention rule for {}", invalid.join(", ")));
            }
        }
        Ok(())
    }
}

/// Result of `retention.get` and `retention.set`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetentionResult {
    /// The scope addressed.
    #[serde(flatten)]
    pub scope: GovernanceScopeRef,
    /// Rules set explicitly at this scope.
    pub retention: RetentionPolicy,
    /// Rules in force after inheriting from wider scopes.
    pub effective_retention: RetentionPolicy,
    /// Capture policy set explicitly at this scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<CapturePolicy>,
    /// Capture policy in force; always visible so clients can show what is
    /// being recorded.
    pub effective_capture: CapturePolicy,
    /// Revision for `expected_revision`.
    #[serde(default)]
    pub revision: u64,
}

/// Params of `redaction.request`: the explicit redaction / deletion workflow.
///
/// Immutable event history is never rewritten: redaction replaces *payload
/// content* and keeps envelopes, ids, timing and sequence numbers, so history
/// stays gap-free. The server records the request as a durable event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionRequestParams {
    /// Session owning the targets.
    pub session_id: SessionId,
    /// What to redact (1..=[`MAX_REDACTION_TARGETS`]).
    pub targets: Vec<RedactionTarget>,
    /// Treatment.
    pub mode: RedactionMode,
    /// Why; recorded for audit.
    pub reason: String,
    /// Must be true: redaction and deletion are destructive.
    #[serde(default)]
    pub confirm: bool,
}

impl RedactionRequestParams {
    /// Checks the destructive-operation contract.
    ///
    /// # Errors
    ///
    /// A `validation` [`RpcError`] when `confirm` is not set, the reason is
    /// blank, the mode is unknown, or the target list is empty or too long.
    pub fn validate(&self) -> Result<(), RpcError> {
        let fail = |reason: &str| {
            Err(RpcError::from_kind(ErrorKind::Validation, reason)
                .with_details(json!({"field": "redaction", "reason": reason})))
        };
        if !self.confirm {
            return fail("redaction is destructive: set confirm to true");
        }
        if self.reason.trim().is_empty() {
            return fail("reason must not be empty");
        }
        if self.mode == RedactionMode::Unknown {
            return fail("unknown redaction mode");
        }
        if self.targets.is_empty() || self.targets.len() > MAX_REDACTION_TARGETS {
            return fail("targets must contain between 1 and 500 entries");
        }
        Ok(())
    }
}

/// Result of `redaction.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RedactionRequestResult {
    /// What was applied, what was not and why, and the honest caveats about
    /// copies the server cannot reach.
    pub outcome: RedactionOutcome,
}
