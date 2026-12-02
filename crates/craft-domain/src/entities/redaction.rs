//! Explicit redaction / erasure records (PRD 04 §14.5).
//!
//! Immutable history and deletion requirements are reconciled by **recording
//! the redaction as new history**, never by silently editing old records. A
//! [`RedactionRecord`] is append-only: it has no mutating methods. Storage
//! applies it by withholding or erasing the targeted content and keeping the
//! record (and its `message.redacted` event) as the audit trail.
//!
//! The record does not claim that data is gone from backups, exports or
//! external telemetry systems; [`RedactionMode`] says what the platform itself
//! did.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::common::validate_label;
use crate::errors::{DomainResult, ValidationError};
use crate::ids::{
    ArtifactId, EventId, ItemId, ProviderInvocationId, RedactionId, SessionId, ToolExecutionId,
    UserId,
};

/// What a redaction removes access to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum RedactionTarget {
    /// A transcript message (item) and its content.
    Item(ItemId),
    /// The payload of one event (the envelope stays so sequences remain gapless).
    EventPayload(EventId),
    /// A stored artifact blob.
    Artifact(ArtifactId),
    /// Raw provider request/response payloads of one invocation.
    ProviderRawPayload(ProviderInvocationId),
    /// Input/output of one tool invocation.
    ToolIo(ToolExecutionId),
}

impl RedactionTarget {
    /// Stable kind name (`"item"`, `"event_payload"`, ...).
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::Item(_) => "item",
            Self::EventPayload(_) => "event_payload",
            Self::Artifact(_) => "artifact",
            Self::ProviderRawPayload(_) => "provider_raw_payload",
            Self::ToolIo(_) => "tool_io",
        }
    }

    /// Identifier of the target in string form.
    #[must_use]
    pub fn id_string(&self) -> String {
        match self {
            Self::Item(i) => i.to_string(),
            Self::EventPayload(i) => i.to_string(),
            Self::Artifact(i) => i.to_string(),
            Self::ProviderRawPayload(i) => i.to_string(),
            Self::ToolIo(i) => i.to_string(),
        }
    }
}

/// What the platform did to the content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RedactionMode {
    /// Content is withheld from reads; bytes may still exist in storage until
    /// the retention sweep.
    Withhold,
    /// Content bytes were deleted from primary storage.
    Erase,
    /// Content was encrypted at rest and its key destroyed (cryptographic
    /// erasure).
    CryptographicErase,
}

/// Append-only marker that something was redacted or erased.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionRecord {
    /// Identity.
    pub id: RedactionId,
    /// Session that owns the target.
    pub session_id: SessionId,
    /// What was redacted.
    pub target: RedactionTarget,
    /// How.
    pub mode: RedactionMode,
    /// Why (safe to show; never contains the redacted content).
    pub reason: String,
    /// Who requested it (`None` for retention expiry run by the system).
    #[serde(default)]
    pub requested_by: Option<UserId>,
    /// When it was requested/recorded.
    pub requested_at: DateTime<Utc>,
}

impl RedactionRecord {
    /// Create a record. `reason` must be non-blank and at most 1024 characters.
    pub fn new(
        session_id: SessionId,
        target: RedactionTarget,
        mode: RedactionMode,
        reason: impl Into<String>,
        requested_by: Option<UserId>,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        let reason = reason.into();
        validate_label("reason", &reason, 1024)?;
        Ok(Self {
            id: RedactionId::new(),
            session_id,
            target,
            mode,
            reason,
            requested_by,
            requested_at: now,
        })
    }

    /// Check that the record is for `item` in `session`.
    pub fn ensure_targets_item(
        &self,
        session: SessionId,
        item: ItemId,
    ) -> Result<(), ValidationError> {
        if self.session_id != session {
            return Err(ValidationError::new(
                "redaction.session_id",
                "record belongs to a different session",
            ));
        }
        if self.target != RedactionTarget::Item(item) {
            return Err(ValidationError::new(
                "redaction.target",
                "record does not target this item",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;

    #[test]
    fn creation_validates_reason() {
        let s = SessionId::new();
        let t = RedactionTarget::Item(ItemId::new());
        assert!(
            RedactionRecord::new(s, t, RedactionMode::Withhold, " ", None, test_epoch()).is_err()
        );
        let r = RedactionRecord::new(
            s,
            t,
            RedactionMode::Erase,
            "user requested",
            Some(UserId::new()),
            test_epoch(),
        )
        .unwrap();
        assert_eq!(r.target.kind_name(), "item");
        assert!(r.target.id_string().starts_with("itm_"));
        let j = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<RedactionRecord>(&j).unwrap(), r);
    }

    #[test]
    fn targets_are_checked() {
        let s = SessionId::new();
        let item = ItemId::new();
        let r = RedactionRecord::new(
            s,
            RedactionTarget::Item(item),
            RedactionMode::Withhold,
            "pii",
            None,
            test_epoch(),
        )
        .unwrap();
        assert!(r.ensure_targets_item(s, item).is_ok());
        assert!(r.ensure_targets_item(s, ItemId::new()).is_err());
        assert!(r.ensure_targets_item(SessionId::new(), item).is_err());
    }

    #[test]
    fn target_wire_shape() {
        let a = ArtifactId::new();
        let v = serde_json::to_value(RedactionTarget::Artifact(a)).unwrap();
        assert_eq!(v["kind"], "artifact");
        assert_eq!(v["id"], a.to_string());
    }
}
