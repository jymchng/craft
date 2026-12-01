//! Checkpoints and rewind (ADR 0018): the file snapshot store and the
//! [`RewindService`] over it.
//!
//! * metadata rows: the SQLite store (migration 0004);
//! * pre-image blobs: `<data>/snapshots/blobs` (content-addressed, owner-only);
//! * workspace access: [`LocalWorkspaceFiles`] (symlink-safe, never outside
//!   the workspace root).
//!
//! The recorder is handed to the tool runtime as its file-mutation hook,
//! unless `[checkpoints] enabled = false`.

use std::sync::Arc;

use craft_application::ports::FileMutationHook;
use craft_application::services::{RewindService, ServiceContext, SnapshotDeps, SnapshotPolicy};
use craft_config::{CheckpointsConfig, CraftPaths};

use super::storage::Storage;
use crate::adapters::{FsSnapshotBlobs, LocalWorkspaceFiles};
use crate::error::DaemonError;

/// The rewind service and the hook the tool runtime calls.
pub struct Checkpoints {
    /// `session.rewind`, `session.checkpoints.list`, `files.changed`.
    pub service: Arc<RewindService>,
    /// The file-mutation hook (`None` when snapshots are disabled).
    pub hook: Option<Arc<dyn FileMutationHook>>,
}

impl std::fmt::Debug for Checkpoints {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Checkpoints")
            .field("enabled", &self.hook.is_some())
            .finish_non_exhaustive()
    }
}

/// The policy configured by `[checkpoints]`.
#[must_use]
pub fn policy(config: &CheckpointsConfig) -> SnapshotPolicy {
    SnapshotPolicy {
        max_file_bytes: config.max_file_bytes.max(1),
        keep_turns: config.keep_turns.max(1),
        max_session_bytes: config.max_session_bytes.max(1),
        skip_binary: config.skip_binary,
        ignored_dirs: config.ignored_dirs.clone(),
    }
}

/// Build the snapshot store.
///
/// # Errors
///
/// [`DaemonError::Storage`] when the blob directory cannot be created.
pub fn build(
    config: &CheckpointsConfig,
    paths: &CraftPaths,
    ctx: &Arc<ServiceContext>,
    storage: &Storage,
) -> Result<Checkpoints, DaemonError> {
    let blobs = FsSnapshotBlobs::open(&paths.data_dir().join("snapshots").join("blobs"))
        .map_err(|e| DaemonError::Storage(format!("snapshot blob store: {e}")))?;
    let deps = SnapshotDeps {
        repo: Arc::new(storage.store.clone()),
        blobs: Arc::new(blobs),
        files: Arc::new(LocalWorkspaceFiles),
        policy: policy(config),
    };
    let service = Arc::new(RewindService::new(Arc::clone(ctx), deps));
    let hook: Option<Arc<dyn FileMutationHook>> = config
        .enabled
        .then(|| Arc::new(service.recorder()) as Arc<dyn FileMutationHook>);
    Ok(Checkpoints { service, hook })
}
