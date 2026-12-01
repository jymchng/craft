//! Durable storage: the SQLite store (migrations, WAL), the port bundle over
//! it and the artifact store.

use std::path::Path;
use std::sync::Arc;

use craft_application::services::Ports;
use craft_config::{CraftConfig, CraftPaths};
use craft_domain::clock::Clock;
use craft_storage::{SqliteStore, StorageConfig};

use crate::adapters::FsArtifactStore;
use crate::error::DaemonError;

/// Everything durable.
#[derive(Debug, Clone)]
pub struct Storage {
    /// The SQLite store. Kept for `close()` (WAL checkpoint) and for the ports
    /// that are not part of [`Ports`] (`ConfigStore`, `UsageRepo`).
    pub store: SqliteStore,
    /// The application ports, all served by `store`.
    pub ports: Ports,
    /// Content-addressed artifacts under `<data>/artifacts`.
    pub artifacts: Arc<FsArtifactStore>,
}

/// Open the database at the configured path (creating it and running
/// migrations as needed) and the artifact store under the data directory.
///
/// # Errors
///
/// [`DaemonError::Storage`] when a directory cannot be created, the database
/// cannot be opened or a migration fails.
pub async fn open(
    config: &CraftConfig,
    paths: &CraftPaths,
    clock: Arc<dyn Clock>,
) -> Result<Storage, DaemonError> {
    let storage_config = StorageConfig::from_craft_config(config, paths)
        .map_err(|e| DaemonError::Storage(e.to_string()))?;
    create_private_dir(paths.data_dir()).await?;
    if let Some(parent) = storage_config.path().and_then(Path::parent) {
        create_private_dir(parent).await?;
    }
    let store = SqliteStore::open_with_clock(storage_config, clock)
        .await
        .map_err(|e| DaemonError::Storage(e.to_string()))?;
    let ports = Ports::from_backend(Arc::new(store.clone()));
    let artifacts = FsArtifactStore::open(&paths.data_dir().join("artifacts"))
        .await
        .map_err(|e| DaemonError::Storage(format!("artifact store: {e}")))?;
    Ok(Storage {
        store,
        ports,
        artifacts: Arc::new(artifacts),
    })
}

/// Create `path` (and parents) owner-only when it does not exist yet. An
/// existing directory is left as the operator set it up.
pub(crate) async fn create_private_dir(path: &Path) -> Result<(), DaemonError> {
    if tokio::fs::metadata(path).await.is_ok_and(|m| m.is_dir()) {
        return Ok(());
    }
    let mut builder = tokio::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(path).await.map_err(|e| {
        DaemonError::Storage(format!("cannot create directory `{}`: {e}", path.display()))
    })
}
