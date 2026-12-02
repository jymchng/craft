//! Checkpoints (PRD §7.5).
//!
//! A checkpoint captures enough runtime state to resume work after a failure.
//! It is **not** a replacement for the event log: the log remains the source
//! of truth and a checkpoint records the sequence it corresponds to.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::artifact::{ArtifactRef, validate_sha256};
use super::common::validate_label;
use super::recovery::{OperationKind, OperationRef};
use super::tool::SideEffectClass;
use crate::errors::{DomainResult, ValidationError};
use crate::ids::{
    CheckpointId, DelegationId, ExecutionId, ItemId, RuntimeId, SessionId, SnapshotId, TurnId,
    WorkspaceId,
};
use crate::sequence::{Generation, Ordinal, Sequence};

/// The boundary at which a checkpoint was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointKind {
    /// Before executing a turn.
    BeforeTurn,
    /// After receiving a model response.
    AfterModelResponse,
    /// Before executing a tool.
    BeforeTool,
    /// After a tool completed.
    AfterTool,
    /// After a permission was resolved.
    AfterPermissionResolution,
    /// After the turn completed.
    AfterTurn,
    /// On explicit request (`checkpoint.create`), taken by the control plane
    /// from durable state at the session's event head.
    Explicit,
}

/// A recovery checkpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Identity.
    pub id: CheckpointId,
    /// Session.
    pub session_id: SessionId,
    /// Runtime that took it.
    #[serde(default)]
    pub runtime_id: Option<RuntimeId>,
    /// Runtime generation at that time.
    #[serde(default)]
    pub generation: Option<Generation>,
    /// Turn in progress.
    #[serde(default)]
    pub turn_id: Option<TurnId>,
    /// Boundary kind.
    pub kind: CheckpointKind,
    /// Last event sequence reflected in the checkpoint. Recovery replays
    /// events after this sequence.
    #[serde(default)]
    pub last_event_sequence: Option<Sequence>,
    /// Opaque, versioned runtime state. Must not contain secrets.
    #[serde(default)]
    pub state: serde_json::Value,
    /// Creation time.
    pub created_at: DateTime<Utc>,
}

impl Checkpoint {
    /// Create a checkpoint.
    #[must_use]
    pub fn new(
        session_id: SessionId,
        kind: CheckpointKind,
        last_event_sequence: Option<Sequence>,
        state: serde_json::Value,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            id: CheckpointId::new(),
            session_id,
            runtime_id: None,
            generation: None,
            turn_id: None,
            kind,
            last_event_sequence,
            state,
            created_at: now,
        }
    }

    /// Whether this checkpoint is at least as recent as `other` in event-log
    /// terms (by sequence, ties broken by creation time).
    #[must_use]
    pub fn is_at_least_as_recent_as(&self, other: &Checkpoint) -> bool {
        (self.last_event_sequence, self.created_at) >= (other.last_event_sequence, other.created_at)
    }
}

/// Current shape version of [`CheckpointPayload`].
pub const CHECKPOINT_PAYLOAD_SCHEMA_VERSION: u32 = 1;

/// Where in the transcript the checkpoint was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TranscriptPosition {
    /// Last item included.
    #[serde(default)]
    pub last_item_id: Option<ItemId>,
    /// Its ordinal.
    #[serde(default)]
    pub last_item_ordinal: Option<Ordinal>,
    /// Turn in progress.
    #[serde(default)]
    pub last_turn_id: Option<TurnId>,
}

/// One unit of work that was pending when the checkpoint was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PendingWork {
    /// What kind of work.
    pub kind: OperationKind,
    /// Durable record of the work.
    pub operation: OperationRef,
    /// Side-effect classification (drives recovery).
    pub side_effect_class: SideEffectClass,
    /// Whether the outcome was already durably recorded.
    #[serde(default)]
    pub has_recorded_result: bool,
}

/// Multi-agent orchestration state at the checkpoint.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OrchestrationState {
    /// Delegations still in flight.
    #[serde(default)]
    pub active_delegations: Vec<DelegationId>,
    /// Child sessions spawned by this session.
    #[serde(default)]
    pub child_sessions: Vec<SessionId>,
}

/// Reference to the workspace state at the checkpoint (never its content).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRef {
    /// Workspace.
    pub workspace_id: WorkspaceId,
    /// Git commit the workspace was at, if it is a repository.
    #[serde(default)]
    pub git_commit: Option<String>,
    /// Snapshot of uncommitted changes, if one was taken.
    #[serde(default)]
    pub snapshot_id: Option<SnapshotId>,
    /// Whether uncommitted changes existed.
    #[serde(default)]
    pub has_uncommitted_changes: bool,
}

/// The explicit, **versioned** content of a checkpoint (PRD 04 §10.2-10.3).
///
/// This is stored in [`Checkpoint::state`] as JSON. It contains references and
/// identifiers, never arbitrary in-memory objects and never secrets. The
/// event log stays the source of truth: recovery restores a checkpoint and then
/// replays durable events with `sequence > event_sequence`.
///
/// `content_hash` is the lowercase hex SHA-256 of
/// [`canonical_bytes`](Self::canonical_bytes) (the JSON of the payload with
/// `content_hash` itself omitted). [`seal`](Self::seal) computes it;
/// [`verify_integrity`](Self::verify_integrity) is what recovery must call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointPayload {
    /// Shape version ([`CHECKPOINT_PAYLOAD_SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// The checkpoint record this payload belongs to.
    pub checkpoint_id: CheckpointId,
    /// Session.
    pub session_id: SessionId,
    /// Logical execution at the time.
    #[serde(default)]
    pub execution_id: Option<ExecutionId>,
    /// **Exact** last durable event sequence reflected in this payload.
    pub event_sequence: Sequence,
    /// Transcript position.
    #[serde(default)]
    pub transcript_position: TranscriptPosition,
    /// Work that was in flight.
    #[serde(default)]
    pub pending_work: Vec<PendingWork>,
    /// Orchestration state.
    #[serde(default)]
    pub orchestration: OrchestrationState,
    /// Workspace references.
    #[serde(default)]
    pub workspace_refs: Vec<WorkspaceRef>,
    /// Artifacts needed to restore (provider context, configuration snapshot,
    /// summaries).
    #[serde(default)]
    pub artifact_refs: Vec<ArtifactRef>,
    /// Version of craft that wrote the checkpoint.
    pub runtime_version: String,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// SHA-256 over the canonical content; `None` until sealed.
    #[serde(default)]
    pub content_hash: Option<String>,
}

impl CheckpointPayload {
    /// Start a payload at `event_sequence`.
    #[must_use]
    pub fn new(
        checkpoint_id: CheckpointId,
        session_id: SessionId,
        event_sequence: Sequence,
        runtime_version: impl Into<String>,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            schema_version: CHECKPOINT_PAYLOAD_SCHEMA_VERSION,
            checkpoint_id,
            session_id,
            execution_id: None,
            event_sequence,
            transcript_position: TranscriptPosition::default(),
            pending_work: Vec::new(),
            orchestration: OrchestrationState::default(),
            workspace_refs: Vec::new(),
            artifact_refs: Vec::new(),
            runtime_version: runtime_version.into(),
            created_at: now,
            content_hash: None,
        }
    }

    /// Canonical serialization used for hashing: the JSON of the payload with
    /// `content_hash` omitted. Field order is the declaration order and all
    /// maps are ordered, so the bytes are deterministic.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut unsealed = self.clone();
        unsealed.content_hash = None;
        serde_json::to_vec(&unsealed)
    }

    /// Lowercase hex SHA-256 of [`canonical_bytes`](Self::canonical_bytes).
    pub fn compute_content_hash(&self) -> DomainResult<String> {
        use sha2::{Digest, Sha256};
        let bytes = self
            .canonical_bytes()
            .map_err(|e| ValidationError::new("checkpoint", format!("not serializable: {e}")))?;
        let digest = Sha256::digest(&bytes);
        Ok(digest.iter().fold(String::with_capacity(64), |mut s, b| {
            use std::fmt::Write as _;
            // Writing to a String cannot fail.
            let _ = write!(s, "{b:02x}");
            s
        }))
    }

    /// Compute and store the content hash. Call last, after the payload is
    /// complete; any later mutation invalidates the seal.
    pub fn seal(&mut self) -> DomainResult<()> {
        self.content_hash = Some(self.compute_content_hash()?);
        Ok(())
    }

    /// Structural validation. If a hash is present it must be well formed
    /// and match the content.
    pub fn validate(&self) -> DomainResult<()> {
        if self.schema_version == 0 {
            return Err(ValidationError::new("schema_version", "must be >= 1").into());
        }
        if self.schema_version > CHECKPOINT_PAYLOAD_SCHEMA_VERSION {
            return Err(ValidationError::new(
                "schema_version",
                format!(
                    "checkpoint schema {} is newer than supported {}",
                    self.schema_version, CHECKPOINT_PAYLOAD_SCHEMA_VERSION
                ),
            )
            .into());
        }
        validate_label("runtime_version", &self.runtime_version, 128)?;
        let mut seen = std::collections::HashSet::new();
        for w in &self.pending_work {
            if !seen.insert(w.operation) {
                return Err(ValidationError::new(
                    "pending_work",
                    "the same operation is listed twice",
                )
                .into());
            }
        }
        if let Some(h) = &self.content_hash {
            validate_sha256("content_hash", h)?;
            if *h != self.compute_content_hash()? {
                return Err(ValidationError::new(
                    "content_hash",
                    "content does not match its hash",
                )
                .into());
            }
        }
        Ok(())
    }

    /// Integrity check required before restoring: the payload must be sealed
    /// and valid.
    pub fn verify_integrity(&self) -> DomainResult<()> {
        if self.content_hash.is_none() {
            return Err(ValidationError::new("content_hash", "checkpoint is not sealed").into());
        }
        self.validate()
    }

    /// Whether this payload can be restored in `session`.
    #[must_use]
    pub fn belongs_to(&self, session: SessionId) -> bool {
        self.session_id == session
    }
}

impl Checkpoint {
    /// Build the checkpoint record from a (sealed) payload. The payload's
    /// sequence becomes `last_event_sequence`.
    pub fn from_payload(
        kind: CheckpointKind,
        payload: &CheckpointPayload,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        payload.validate()?;
        let state = serde_json::to_value(payload)
            .map_err(|e| ValidationError::new("checkpoint", e.to_string()))?;
        let mut c = Self::new(
            payload.session_id,
            kind,
            Some(payload.event_sequence),
            state,
            now,
        );
        c.id = payload.checkpoint_id;
        c.turn_id = payload.transcript_position.last_turn_id;
        Ok(c)
    }

    /// Decode and validate the versioned payload stored in `state`.
    pub fn payload(&self) -> DomainResult<CheckpointPayload> {
        let p: CheckpointPayload = serde_json::from_value(self.state.clone())
            .map_err(|e| ValidationError::new("state", format!("not a checkpoint payload: {e}")))?;
        if p.checkpoint_id != self.id || p.session_id != self.session_id {
            return Err(ValidationError::new(
                "state",
                "payload identity does not match the checkpoint record",
            )
            .into());
        }
        p.validate()?;
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;
    use chrono::Duration;

    fn payload() -> CheckpointPayload {
        let mut p = CheckpointPayload::new(
            CheckpointId::new(),
            SessionId::new(),
            Sequence::new(10).unwrap(),
            "0.1.0",
            test_epoch(),
        );
        p.pending_work.push(PendingWork {
            kind: OperationKind::ToolExecution,
            operation: OperationRef::ToolExecution(crate::ids::ToolExecutionId::new()),
            side_effect_class: SideEffectClass::SideEffecting,
            has_recorded_result: false,
        });
        p.artifact_refs
            .push(ArtifactRef::new(crate::ids::ArtifactId::new()));
        p
    }

    #[test]
    fn seal_and_verify() {
        let mut p = payload();
        assert!(p.validate().is_ok());
        assert!(p.verify_integrity().is_err(), "unsealed");
        p.seal().unwrap();
        assert_eq!(p.content_hash.as_ref().unwrap().len(), 64);
        p.verify_integrity().unwrap();
        // Hash is stable: recomputing (and re-sealing) yields the same value.
        let h = p.content_hash.clone();
        p.seal().unwrap();
        assert_eq!(p.content_hash, h);
    }

    #[test]
    fn tampering_is_detected() {
        let mut p = payload();
        p.seal().unwrap();
        let mut t = p.clone();
        t.event_sequence = Sequence::new(11).unwrap();
        assert!(t.validate().is_err());
        assert!(t.verify_integrity().is_err());
        let mut t = p.clone();
        t.content_hash = Some("0".repeat(64));
        assert!(t.validate().is_err());
        let mut t = p;
        t.content_hash = Some("XYZ".into());
        assert!(t.validate().is_err());
    }

    #[test]
    fn version_and_structure_validation() {
        let mut p = payload();
        p.schema_version = 0;
        assert!(p.validate().is_err());
        p.schema_version = CHECKPOINT_PAYLOAD_SCHEMA_VERSION + 1;
        assert!(
            p.validate().is_err(),
            "future versions are refused, not guessed"
        );
        let mut p = payload();
        p.runtime_version = " ".into();
        assert!(p.validate().is_err());
        let mut p = payload();
        let dup = p.pending_work[0];
        p.pending_work.push(dup);
        assert!(p.validate().is_err());
    }

    #[test]
    fn record_roundtrip_through_state() {
        let mut p = payload();
        p.seal().unwrap();
        let c = Checkpoint::from_payload(CheckpointKind::BeforeTool, &p, test_epoch()).unwrap();
        assert_eq!(c.id, p.checkpoint_id);
        assert_eq!(c.last_event_sequence, Some(p.event_sequence));
        let back = c.payload().unwrap();
        assert_eq!(back, p);
        back.verify_integrity().unwrap();
        // A record whose state belongs to another checkpoint is rejected.
        let mut forged = c.clone();
        forged.id = CheckpointId::new();
        assert!(forged.payload().is_err());
        // Garbage state is rejected.
        let mut bad = c;
        bad.state = serde_json::json!({"cursor": 3});
        assert!(bad.payload().is_err());
    }

    #[test]
    fn minimal_json_decodes() {
        // Optional parts may be absent in older/leaner payloads.
        let p = payload();
        let mut v = serde_json::to_value(&p).unwrap();
        let o = v.as_object_mut().unwrap();
        for k in [
            "execution_id",
            "transcript_position",
            "pending_work",
            "orchestration",
            "workspace_refs",
            "artifact_refs",
            "content_hash",
        ] {
            o.remove(k);
        }
        let back: CheckpointPayload = serde_json::from_value(v).unwrap();
        assert!(back.pending_work.is_empty());
        back.validate().unwrap();
    }

    #[test]
    fn recency_uses_sequence_first() {
        let s = SessionId::new();
        let a = Checkpoint::new(
            s,
            CheckpointKind::BeforeTurn,
            Some(Sequence::new(5).unwrap()),
            serde_json::json!({}),
            test_epoch() + Duration::seconds(100),
        );
        let b = Checkpoint::new(
            s,
            CheckpointKind::AfterTurn,
            Some(Sequence::new(9).unwrap()),
            serde_json::json!({}),
            test_epoch(),
        );
        assert!(b.is_at_least_as_recent_as(&a));
        assert!(!a.is_at_least_as_recent_as(&b));
        let none = Checkpoint::new(
            s,
            CheckpointKind::BeforeTurn,
            None,
            serde_json::json!(null),
            test_epoch(),
        );
        assert!(a.is_at_least_as_recent_as(&none));
    }

    #[test]
    fn serde_roundtrip() {
        let c = Checkpoint::new(
            SessionId::new(),
            CheckpointKind::AfterTool,
            Some(Sequence::FIRST),
            serde_json::json!({"cursor": 3}),
            test_epoch(),
        );
        let j = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Checkpoint>(&j).unwrap(), c);
    }
}
