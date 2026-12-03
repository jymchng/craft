//! Storage configuration.

use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_config::{CraftConfig, CraftPaths, DatabaseBackend};
use craft_domain::entities::PartialStreamPolicy;

use crate::error::StorageError;

/// Where the database lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// A database file (created if missing). WAL files live next to it.
    File(PathBuf),
    /// A private in-memory database owned by exactly one connection. It disappears when the last
    /// clone of the store is dropped. Intended for tests and ephemeral tools.
    Memory,
}

/// `PRAGMA synchronous` level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Synchronous {
    /// WAL syncs at checkpoints only: a power loss may lose the last few commits but never
    /// corrupts the database. The default (ADR 0006).
    #[default]
    Normal,
    /// Every commit is synced: no committed transaction is lost on power failure.
    Full,
}

/// Everything [`SqliteStore::open`](crate::SqliteStore::open) needs.
///
/// All limits are bounds, not hints: requests beyond them fail with a `Constraint` error rather
/// than growing without limit.
#[derive(Debug, Clone)]
pub struct StorageConfig {
    /// Database location.
    pub location: Location,
    /// Durability level of commits.
    pub synchronous: Synchronous,
    /// How long a statement waits for another *process* holding the database lock before it
    /// fails with `Unavailable`. In-process writers are serialised before they reach SQLite.
    pub busy_timeout: Duration,
    /// Number of read connections (file databases). Reads never wait for the writer under WAL.
    pub read_pool_size: u32,
    /// How long a call waits for a pooled connection (the single writer included) before it
    /// fails with `Unavailable`.
    pub acquire_timeout: Duration,
    /// Create the file (and missing parent directories) when absent.
    pub create_if_missing: bool,
    /// Open an existing database read-only: no migrations, every write fails with `Unavailable`.
    pub read_only: bool,
    /// Copy the database to `<file>.pre-migration-v<N>.bak` (via `VACUUM INTO`) before applying
    /// migrations to an existing database (ADR 0006 point 5). When the first pending migration
    /// `M` is lower than the highest applied `N` (out-of-order landing), the copy is named
    /// `<file>.pre-migration-v<N>-m<M>.bak` so it never collides with an earlier backup.
    pub backup_before_migration: bool,
    /// Upper bound on the database size (`PRAGMA max_page_count`); writes beyond it fail with
    /// `Unavailable` (disk-full behaviour) instead of filling the disk.
    pub max_database_bytes: Option<u64>,
    /// Upper bound on one serialised entity document.
    pub max_document_bytes: usize,
    /// Upper bound on one serialised event payload.
    pub max_event_payload_bytes: usize,
    /// Upper bound on the number of events in one append batch.
    pub max_append_batch: usize,
    /// Persistence policy for partially streamed transcript content.
    pub partial_stream_policy: PartialStreamPolicy,
}

impl StorageConfig {
    /// Defaults for a database file.
    #[must_use]
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self {
            location: Location::File(path.into()),
            synchronous: Synchronous::Normal,
            busy_timeout: Duration::from_secs(5),
            read_pool_size: 4,
            acquire_timeout: Duration::from_secs(30),
            create_if_missing: true,
            read_only: false,
            backup_before_migration: true,
            max_database_bytes: None,
            max_document_bytes: 4 * 1024 * 1024,
            max_event_payload_bytes: 1024 * 1024,
            max_append_batch: 10_000,
            partial_stream_policy: PartialStreamPolicy::default(),
        }
    }

    /// Defaults for a private in-memory database.
    #[must_use]
    pub fn memory() -> Self {
        Self {
            location: Location::Memory,
            ..Self::file(PathBuf::new())
        }
    }

    /// Build from the `[database]` section of the resolved configuration.
    ///
    /// Fails for a non-SQLite backend: PostgreSQL is a different adapter (ADR 0006 point 9).
    pub fn from_craft_config(
        config: &CraftConfig,
        paths: &CraftPaths,
    ) -> Result<Self, StorageError> {
        match config.database.backend {
            DatabaseBackend::Sqlite => Ok(Self::file(config.resolved_database_path(paths))),
            DatabaseBackend::Postgres => Err(StorageError::Config(
                "database.backend = \"postgres\" is not served by craft-storage's SQLite adapter"
                    .to_owned(),
            )),
        }
    }

    /// The database file path, if any.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        match &self.location {
            Location::File(p) => Some(p),
            Location::Memory => None,
        }
    }

    /// Check the limits are usable.
    pub fn validate(&self) -> Result<(), StorageError> {
        if self.read_pool_size == 0 {
            return Err(StorageError::Config(
                "read_pool_size must be >= 1".to_owned(),
            ));
        }
        if self.max_document_bytes == 0 || self.max_event_payload_bytes == 0 {
            return Err(StorageError::Config("size limits must be > 0".to_owned()));
        }
        if self.max_append_batch == 0 {
            return Err(StorageError::Config(
                "max_append_batch must be >= 1".to_owned(),
            ));
        }
        self.partial_stream_policy
            .validate()
            .map_err(|e| StorageError::Config(e.to_string()))?;
        if let Location::File(p) = &self.location
            && p.as_os_str().is_empty()
        {
            return Err(StorageError::Config("database path is empty".to_owned()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rejected(config: &StorageConfig) -> String {
        match config.validate() {
            Err(StorageError::Config(m)) => m,
            other => panic!("expected a configuration error, got {other:?}"),
        }
    }

    #[test]
    fn defaults_are_valid_and_memory_has_no_path() {
        let file = StorageConfig::file("/var/lib/craft/craft.db");
        file.validate().unwrap();
        assert_eq!(file.path(), Some(Path::new("/var/lib/craft/craft.db")));
        assert_eq!(file.synchronous, Synchronous::Normal);
        assert!(file.backup_before_migration);

        let memory = StorageConfig::memory();
        memory.validate().unwrap();
        assert_eq!(memory.location, Location::Memory);
        assert_eq!(memory.path(), None);
        // Memory databases share every other default with file databases.
        assert_eq!(memory.max_append_batch, file.max_append_batch);
    }

    #[test]
    fn unusable_limits_are_rejected() {
        let ok = StorageConfig::file("craft.db");

        let mut c = ok.clone();
        c.read_pool_size = 0;
        assert_eq!(rejected(&c), "read_pool_size must be >= 1");

        let mut c = ok.clone();
        c.max_document_bytes = 0;
        assert_eq!(rejected(&c), "size limits must be > 0");
        let mut c = ok.clone();
        c.max_event_payload_bytes = 0;
        assert_eq!(rejected(&c), "size limits must be > 0");

        let mut c = ok.clone();
        c.max_append_batch = 0;
        assert_eq!(rejected(&c), "max_append_batch must be >= 1");

        let mut c = ok;
        c.partial_stream_policy = PartialStreamPolicy::Periodic {
            every_chars: 0,
            every_millis: 100,
        };
        assert!(rejected(&c).contains("periodic thresholds"));

        let c = StorageConfig::file(PathBuf::new());
        assert_eq!(rejected(&c), "database path is empty");
    }
}
