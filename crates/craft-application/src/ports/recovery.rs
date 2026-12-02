//! Stores for checkpoints, snapshots, replays and redactions (PRD 04 §10-11, §14.5).

use async_trait::async_trait;
use craft_domain::entities::{
    Checkpoint, RedactionRecord, ReplayManifest, SessionSnapshot, Snapshot,
};
use craft_domain::ids::{CheckpointId, ExecutionId, ReplayId, SessionId, SnapshotId};
use craft_domain::sequence::Sequence;
use craft_domain::state::ReplayStatus;

use super::error::PortResult;
use super::page::{Page, PageRequest};

/// Checkpoints. A checkpoint is **not** a substitute for the event log: it
/// records the exact event sequence it reflects, and recovery replays events
/// after it.
#[async_trait]
pub trait CheckpointStore: Send + Sync {
    /// Store a checkpoint whose payload validates
    /// ([`Checkpoint::payload`] must succeed). Immutable once stored.
    async fn put(&self, checkpoint: Checkpoint) -> PortResult<()>;

    /// Fetch one.
    async fn get(&self, id: &CheckpointId) -> PortResult<Checkpoint>;

    /// The most recent checkpoint of the session (by event sequence, then
    /// creation time) whose payload passes integrity verification
    /// ([`CheckpointPayload::verify_integrity`](craft_domain::entities::CheckpointPayload::verify_integrity)).
    /// Corrupt or unsealed checkpoints are skipped, never returned.
    async fn latest_valid(&self, session: &SessionId) -> PortResult<Option<Checkpoint>>;

    /// The latest valid checkpoint at or before `sequence` (replay/branch
    /// starting points).
    async fn latest_valid_at_or_before(
        &self,
        session: &SessionId,
        sequence: Sequence,
    ) -> PortResult<Option<Checkpoint>>;

    /// Checkpoints of the session, newest first.
    async fn list(&self, session: &SessionId, page: &PageRequest) -> PortResult<Page<Checkpoint>>;

    /// Delete one (retention). Idempotent.
    async fn delete(&self, id: &CheckpointId) -> PortResult<()>;
}

/// Session snapshots (read models for fast resync), distinct from checkpoints.
#[async_trait]
pub trait SnapshotStore: Send + Sync {
    /// Store the metadata record and the validated snapshot body.
    async fn put(&self, snapshot: Snapshot, body: SessionSnapshot) -> PortResult<()>;

    /// The newest snapshot of the session, if any.
    async fn latest(&self, session: &SessionId) -> PortResult<Option<(Snapshot, SessionSnapshot)>>;

    /// Fetch by id.
    async fn get(&self, id: &SnapshotId) -> PortResult<(Snapshot, SessionSnapshot)>;
}

/// Replay manifests.
#[async_trait]
pub trait ReplayStore: Send + Sync {
    /// Store a new manifest.
    async fn create(&self, manifest: ReplayManifest) -> PortResult<()>;

    /// Fetch one.
    async fn get(&self, id: &ReplayId) -> PortResult<ReplayManifest>;

    /// Replace if the stored status equals `expected_status`.
    async fn update(
        &self,
        manifest: ReplayManifest,
        expected_status: ReplayStatus,
    ) -> PortResult<()>;

    /// Replays of an execution ordered by `(created_at, id)`.
    async fn list_by_source_execution(
        &self,
        execution: &ExecutionId,
    ) -> PortResult<Vec<ReplayManifest>>;

    /// Replays of a session ordered by `(created_at, id)`.
    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<ReplayManifest>>;

    /// Replays in `status` ordered by `(created_at, id)`, at most `limit`
    /// (clamped to the page maximum). Used by the replay reconciler to find
    /// running replays after a restart.
    async fn list_by_status(
        &self,
        status: ReplayStatus,
        limit: u32,
    ) -> PortResult<Vec<ReplayManifest>>;
}

/// Append-only redaction records. There is no update and no delete: a
/// redaction, once recorded, is part of the audit trail.
#[async_trait]
pub trait RedactionStore: Send + Sync {
    /// Append a record.
    async fn append(&self, record: RedactionRecord) -> PortResult<()>;

    /// Records of a session in recording order.
    async fn list_by_session(&self, session: &SessionId) -> PortResult<Vec<RedactionRecord>>;
}
