//! [`SqliteStore`]: connection management, migrations, administration.
//!
//! # Concurrency model
//!
//! * **One writer.** All writes go through a pool of exactly one connection. Concurrent writers
//!   queue on that pool (bounded by `acquire_timeout`) instead of racing for the SQLite write
//!   lock, so there are no `SQLITE_BUSY` storms between tasks of this process. Every write
//!   transaction starts with `BEGIN IMMEDIATE`, which also makes it safe against a second
//!   *process* (the busy timeout then applies).
//! * **Many readers.** File databases have a bounded pool of `query_only` connections. Under WAL
//!   a reader never blocks the writer and sees a consistent snapshot per transaction.
//! * **In-memory databases** have one connection that serves both roles (a private in-memory
//!   database cannot be shared across connections), so reads and writes serialise.
//! * No transaction is ever held across an unrelated `.await`: a port method opens the
//!   transaction, runs a bounded number of statements and commits.

use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_application::ports::{PortError, PortResult};
use craft_domain::clock::{Clock, SystemClock};
use craft_domain::entities::PartialStreamPolicy;
use sqlx::migrate::{Migration, MigrationType, Migrator};
use sqlx::pool::PoolConnection;
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous,
};
use sqlx::{Connection, Row, SqlSafeStr, Sqlite, SqliteConnection, Transaction};

use crate::config::{Location, StorageConfig, Synchronous};
use crate::error::{StorageError, db};

/// SQLite's default page size (and the one the bundled build uses).
const PAGE_SIZE: u64 = 4096;

/// The migrations shipped with this build, in order. Each file in `migrations/` is embedded with
/// `include_str!` (so the set is fixed at compile time, versioned and checksummed by sqlx). The
/// `embedded_set_matches_directory` test fails if a file is added without being listed here.
///
/// Versions may have holes (numbers are reserved for parallel branches); the runner applies
/// every listed version that is not yet recorded, in ascending order.
const EMBEDDED: &[(i64, &str, &str)] = &[
    (1, "initial", include_str!("../migrations/0001_initial.sql")),
    (
        2,
        "api_tokens",
        include_str!("../migrations/0002_api_tokens.sql"),
    ),
    (3, "spans", include_str!("../migrations/0003_spans.sql")),
    (
        4,
        "file_snapshots",
        include_str!("../migrations/0004_file_snapshots.sql"),
    ),
    (
        10,
        "background_work",
        include_str!("../migrations/0010_background_work.sql"),
    ),
    (11, "hub", include_str!("../migrations/0011_hub.sql")),
    (20, "memory", include_str!("../migrations/0020_memory.sql")),
    (
        22,
        "instruction_activations",
        include_str!("../migrations/0022_instruction_activations.sql"),
    ),
];

/// The migrator for this build's schema.
#[must_use]
pub fn embedded_migrator() -> Migrator {
    Migrator::with_migrations(
        EMBEDDED
            .iter()
            .map(|(version, name, sql)| {
                Migration::new(
                    *version,
                    std::borrow::Cow::Borrowed(*name),
                    MigrationType::Simple,
                    (*sql).into_sql_str(),
                    false,
                )
            })
            .collect(),
    )
}

/// The newest schema version this build knows.
#[must_use]
pub fn latest_schema_version() -> i64 {
    EMBEDDED.iter().map(|(v, _, _)| *v).max().unwrap_or(0)
}

/// Size limits copied out of the configuration for the hot paths.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Env {
    pub max_doc: usize,
    pub max_event_payload: usize,
    pub max_batch: usize,
}

pub(crate) struct Inner {
    pub write: SqlitePool,
    pub read: SqlitePool,
    pub clock: Arc<dyn Clock>,
    pub env: Env,
    pub policy: PartialStreamPolicy,
    pub location: Location,
    pub read_only: bool,
    /// Options for short-lived administrative connections (backups): same file, not `query_only`.
    pub admin: Option<SqliteConnectOptions>,
}

impl std::fmt::Debug for Inner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Inner")
            .field("location", &self.location)
            .field("read_only", &self.read_only)
            .finish_non_exhaustive()
    }
}

/// The SQLite implementation of every `craft-application` persistence port.
///
/// Cheap to clone: clones share the same pools. Pass clones (or `Arc<dyn Port>` wrappers of
/// them) to the services; see the crate documentation for the port list.
#[derive(Debug, Clone)]
pub struct SqliteStore {
    pub(crate) inner: Arc<Inner>,
}

/// Result of [`SqliteStore::health`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthReport {
    /// Newest applied schema version.
    pub schema_version: i64,
    /// `PRAGMA journal_mode` of the writer (`wal` for file databases).
    pub journal_mode: String,
    /// Whether foreign keys are enforced on the writer connection.
    pub foreign_keys: bool,
    /// Database size in bytes.
    pub database_bytes: u64,
    /// Pages on the free list (reclaimable by `VACUUM`).
    pub free_pages: u64,
}

/// Result of [`SqliteStore::integrity_check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrityReport {
    /// `true` when SQLite reported no problem and no foreign key is dangling.
    pub ok: bool,
    /// Problems found (empty when `ok`). Bounded to the first 100.
    pub problems: Vec<String>,
}

fn open_err(e: &sqlx::Error) -> StorageError {
    StorageError::Open(match e {
        sqlx::Error::Database(d) => format!(
            "sqlite error (code {})",
            d.code().map_or_else(|| "?".into(), |c| c.into_owned())
        ),
        sqlx::Error::Io(io) => format!("i/o error: {}", io.kind()),
        _ => "connection failed".to_owned(),
    })
}

fn connect_options(config: &StorageConfig, reader: bool) -> SqliteConnectOptions {
    let mut o = match &config.location {
        Location::File(p) => SqliteConnectOptions::new()
            .filename(p)
            .create_if_missing(config.create_if_missing && !config.read_only)
            .read_only(config.read_only),
        Location::Memory => SqliteConnectOptions::new().in_memory(true),
    };
    o = o
        .foreign_keys(true)
        .busy_timeout(config.busy_timeout)
        .synchronous(match config.synchronous {
            Synchronous::Normal => SqliteSynchronous::Normal,
            Synchronous::Full => SqliteSynchronous::Full,
        })
        .pragma("temp_store", "MEMORY")
        // Freed pages are zeroed when that is cheap: erased content does not linger in the file.
        .pragma("secure_delete", "FAST")
        // Bound the WAL file after a checkpoint (64 MiB).
        .pragma("journal_size_limit", "67108864");
    if matches!(config.location, Location::File(_)) && !config.read_only && !reader {
        o = o.journal_mode(SqliteJournalMode::Wal);
    }
    if reader && matches!(config.location, Location::File(_)) {
        o = o.pragma("query_only", "ON");
    }
    if let Some(bytes) = config.max_database_bytes {
        o = o.pragma("max_page_count", (bytes / PAGE_SIZE).max(1).to_string());
    }
    o
}

impl SqliteStore {
    /// Open (and migrate) the database described by `config`, using the system clock.
    pub async fn open(config: StorageConfig) -> Result<Self, StorageError> {
        Self::open_with_clock(config, Arc::new(SystemClock)).await
    }

    /// Like [`open`](Self::open) with an injected clock (drives `recorded_at`, lease validity and
    /// expiry sweeps -- use a `ManualClock` in tests).
    pub async fn open_with_clock(
        config: StorageConfig,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, StorageError> {
        Self::open_with_migrator(config, clock, embedded_migrator()).await
    }

    /// Open with an explicit migration set. Production code uses
    /// [`open_with_clock`](Self::open_with_clock); upgrade tests inject earlier or synthetic
    /// migration sets here.
    pub async fn open_with_migrator(
        config: StorageConfig,
        clock: Arc<dyn Clock>,
        migrator: Migrator,
    ) -> Result<Self, StorageError> {
        config.validate()?;
        if let Location::File(p) = &config.location
            && config.create_if_missing
            && !config.read_only
            && let Some(dir) = p.parent()
            && !dir.as_os_str().is_empty()
        {
            tokio::fs::create_dir_all(dir).await.map_err(|e| {
                StorageError::Io(format!("cannot create {}: {}", dir.display(), e.kind()))
            })?;
        }

        let file = matches!(config.location, Location::File(_));
        let mut write_pool = SqlitePoolOptions::new()
            .max_connections(1)
            .min_connections(1)
            .acquire_timeout(config.acquire_timeout);
        if !file {
            // The private in-memory database lives and dies with its connection.
            write_pool = write_pool.idle_timeout(None).max_lifetime(None);
        }
        let write = write_pool
            .connect_with(connect_options(&config, false))
            .await
            .map_err(|e| open_err(&e))?;

        if config.read_only {
            Self::ensure_up_to_date(&write, &migrator).await?;
        } else {
            Self::migrate(&write, &config, &migrator).await?;
        }

        let admin = file.then(|| connect_options(&config, false));
        let read = if file {
            SqlitePoolOptions::new()
                .max_connections(config.read_pool_size)
                .acquire_timeout(config.acquire_timeout)
                .connect_with(connect_options(&config, true))
                .await
                .map_err(|e| open_err(&e))?
        } else {
            write.clone()
        };

        Ok(Self {
            inner: Arc::new(Inner {
                write,
                read,
                clock,
                env: Env {
                    max_doc: config.max_document_bytes,
                    max_event_payload: config.max_event_payload_bytes,
                    max_batch: config.max_append_batch,
                },
                policy: config.partial_stream_policy,
                location: config.location,
                read_only: config.read_only,
                admin,
            }),
        })
    }

    /// A fresh private in-memory database with the system clock (tests, ephemeral tools).
    pub async fn open_in_memory() -> Result<Self, StorageError> {
        Self::open(StorageConfig::memory()).await
    }

    /// A fresh private in-memory database driven by `clock`.
    pub async fn in_memory(clock: Arc<dyn Clock>) -> Result<Self, StorageError> {
        Self::open_with_clock(StorageConfig::memory(), clock).await
    }

    /// Use another partial-stream policy for the transcript (see
    /// [`TranscriptStore::partial_stream_policy`](craft_application::ports::TranscriptStore)).
    #[must_use]
    pub fn with_partial_stream_policy(self, policy: PartialStreamPolicy) -> Self {
        let i = &self.inner;
        Self {
            inner: Arc::new(Inner {
                write: i.write.clone(),
                read: i.read.clone(),
                clock: Arc::clone(&i.clock),
                env: i.env,
                policy,
                location: i.location.clone(),
                read_only: i.read_only,
                admin: i.admin.clone(),
            }),
        }
    }

    // ------------------------------------------------------------------ migrations

    /// The successfully applied migration versions; `None` for a database that was never
    /// migrated.
    async fn applied_versions(
        pool: &SqlitePool,
    ) -> Result<Option<std::collections::BTreeSet<i64>>, StorageError> {
        let exists: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations'",
        )
        .fetch_optional(pool)
        .await
        .map_err(|e| open_err(&e))?;
        if exists.is_none() {
            return Ok(None);
        }
        let versions: Vec<i64> =
            sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE success = 1")
                .fetch_all(pool)
                .await
                .map_err(|e| open_err(&e))?;
        Ok(Some(versions.into_iter().collect()))
    }

    /// Embedded versions the database has not applied, ascending. Decided per version, not by
    /// comparing with the highest applied one: migrations developed on parallel branches may
    /// land with a lower number than one already applied (a database at `{1, 3}` still needs
    /// `2`), and SQLx applies every missing version in ascending order.
    fn pending_versions(
        applied: &std::collections::BTreeSet<i64>,
        migrator: &Migrator,
    ) -> Vec<i64> {
        let mut pending: Vec<i64> = migrator
            .iter()
            .filter(|m| !m.migration_type.is_down_migration())
            .map(|m| m.version)
            .filter(|v| !applied.contains(v))
            .collect();
        pending.sort_unstable();
        pending.dedup();
        pending
    }

    async fn ensure_up_to_date(pool: &SqlitePool, migrator: &Migrator) -> Result<(), StorageError> {
        let applied = Self::applied_versions(pool).await?.unwrap_or_default();
        let pending = Self::pending_versions(&applied, migrator);
        if !pending.is_empty() {
            let at = applied.iter().next_back().copied().unwrap_or(0);
            return Err(StorageError::Migration(format!(
                "database is at schema version {at} but this build still needs migration {} \
                 (pending: {pending:?}); open it read-write once to migrate",
                pending[0]
            )));
        }
        Ok(())
    }

    async fn migrate(
        pool: &SqlitePool,
        config: &StorageConfig,
        migrator: &Migrator,
    ) -> Result<(), StorageError> {
        if config.backup_before_migration
            && let Some(path) = config.path()
            && let Some(applied_set) = Self::applied_versions(pool).await?
            && let Some(first_pending) = Self::pending_versions(&applied_set, migrator)
                .first()
                .copied()
        {
            let applied = applied_set.iter().next_back().copied().unwrap_or(0);
            let mut name = path.as_os_str().to_owned();
            if first_pending > applied {
                name.push(format!(".pre-migration-v{applied}.bak"));
            } else {
                // A lower-numbered migration arrives after a higher one: name
                // the backup after it so it never collides with an older one.
                name.push(format!(".pre-migration-v{applied}-m{first_pending}.bak"));
            }
            let backup = PathBuf::from(name);
            let exists = tokio::fs::try_exists(&backup).await.map_err(|e| {
                StorageError::Io(format!("cannot inspect backup path: {}", e.kind()))
            })?;
            if !exists {
                backup_into(pool, &backup).await?;
            }
        }
        migrator
            .run(pool)
            .await
            .map_err(|e| StorageError::Migration(e.to_string()))
    }

    // ------------------------------------------------------------------ plumbing for ports

    /// The store clock.
    pub(crate) fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.inner.clock.now()
    }

    pub(crate) fn env(&self) -> Env {
        self.inner.env
    }

    /// Start a write transaction (`BEGIN IMMEDIATE` on the single writer connection).
    pub(crate) async fn begin_write(&self) -> PortResult<WriteTx> {
        let tx = self
            .inner
            .write
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db)?;
        Ok(WriteTx { tx })
    }

    /// A pooled read connection (for single statements).
    pub(crate) async fn read_conn(&self) -> PortResult<PoolConnection<Sqlite>> {
        self.inner.read.acquire().await.map_err(db)
    }

    /// A deferred read transaction: every statement sees the same snapshot.
    pub(crate) async fn read_tx(&self) -> PortResult<Transaction<'static, Sqlite>> {
        self.inner.read.begin().await.map_err(db)
    }

    // ------------------------------------------------------------------ administration

    /// Verify both pools can serve a query and report basic facts.
    pub async fn health(&self) -> Result<HealthReport, StorageError> {
        sqlx::query_scalar::<_, i64>("SELECT 1")
            .fetch_one(&self.inner.read)
            .await
            .map_err(|e| StorageError::Port(db(e)))?;
        let mut conn = self
            .inner
            .write
            .acquire()
            .await
            .map_err(|e| StorageError::Port(db(e)))?;
        let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| StorageError::Port(db(e)))?;
        let foreign_keys: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| StorageError::Port(db(e)))?;
        let pages: i64 = sqlx::query_scalar("PRAGMA page_count")
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| StorageError::Port(db(e)))?;
        let page_size: i64 = sqlx::query_scalar("PRAGMA page_size")
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| StorageError::Port(db(e)))?;
        let free: i64 = sqlx::query_scalar("PRAGMA freelist_count")
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| StorageError::Port(db(e)))?;
        let schema_version: Option<i64> =
            sqlx::query_scalar("SELECT MAX(version) FROM _sqlx_migrations WHERE success = 1")
                .fetch_one(&mut *conn)
                .await
                .map_err(|e| StorageError::Port(db(e)))?;
        Ok(HealthReport {
            schema_version: schema_version.unwrap_or(0),
            journal_mode,
            foreign_keys: foreign_keys == 1,
            database_bytes: u64::try_from(pages.saturating_mul(page_size)).unwrap_or(0),
            free_pages: u64::try_from(free).unwrap_or(0),
        })
    }

    /// Run `PRAGMA integrity_check` and `PRAGMA foreign_key_check`.
    ///
    /// Takes the writer connection, so it queues behind in-flight writes; schedule it off-peak
    /// (it reads the whole file).
    pub async fn integrity_check(&self) -> Result<IntegrityReport, StorageError> {
        let mut conn = self
            .inner
            .write
            .acquire()
            .await
            .map_err(|e| StorageError::Port(db(e)))?;
        let mut problems = Vec::new();
        let rows = sqlx::query("PRAGMA integrity_check(100)")
            .fetch_all(&mut *conn)
            .await
            .map_err(|e| StorageError::Port(db(e)))?;
        for row in rows {
            let msg: String = row.try_get(0).unwrap_or_default();
            if msg != "ok" {
                problems.push(msg);
            }
        }
        let fk = sqlx::query("PRAGMA foreign_key_check")
            .fetch_all(&mut *conn)
            .await
            .map_err(|e| StorageError::Port(db(e)))?;
        for row in fk.into_iter().take(100) {
            let table: String = row.try_get(0).unwrap_or_default();
            problems.push(format!("dangling foreign key in table {table}"));
        }
        Ok(IntegrityReport {
            ok: problems.is_empty(),
            problems,
        })
    }

    /// Write a consistent, defragmented copy of the live database to `dest` (`VACUUM INTO`).
    ///
    /// Safe while the daemon runs (readers and the writer are not blocked for the duration of
    /// the copy under WAL). `dest` must not exist. See `docs/operations/backups.md`.
    pub async fn backup_to(&self, dest: &Path) -> Result<(), StorageError> {
        match &self.inner.admin {
            // File database: a dedicated connection, so neither the single writer nor the read
            // pool is held for the duration of the copy.
            Some(options) => {
                let mut conn = SqliteConnection::connect_with(options)
                    .await
                    .map_err(|e| open_err(&e))?;
                let r = backup_on(&mut conn, dest).await;
                let _ = conn.close().await;
                r
            }
            // A private in-memory database has one connection; use it.
            None => {
                let mut conn = self
                    .inner
                    .write
                    .acquire()
                    .await
                    .map_err(|e| StorageError::Port(db(e)))?;
                backup_on(&mut conn, dest).await
            }
        }
    }

    /// Truncate the WAL file (`PRAGMA wal_checkpoint(TRUNCATE)`).
    pub async fn checkpoint(&self) -> Result<(), StorageError> {
        if matches!(self.inner.location, Location::Memory) || self.inner.read_only {
            return Ok(());
        }
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .fetch_all(&self.inner.write)
            .await
            .map_err(|e| StorageError::Port(db(e)))?;
        Ok(())
    }

    /// Gracefully close: checkpoint the WAL, then close every connection. Clones of the store
    /// keep existing but every call on them fails with `Unavailable` afterwards. In-flight
    /// operations finish first (the writer connection is returned to the pool before closing).
    pub async fn close(&self) {
        if let Err(e) = self.checkpoint().await {
            tracing::warn!(error = %e, "WAL checkpoint on close failed");
        }
        self.inner.read.close().await;
        self.inner.write.close().await;
    }

    /// Whether [`close`](Self::close) was called.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.inner.write.is_closed()
    }
}

async fn backup_into(pool: &SqlitePool, dest: &Path) -> Result<(), StorageError> {
    let mut conn = pool
        .acquire()
        .await
        .map_err(|e| StorageError::Port(db(e)))?;
    backup_on(&mut conn, dest).await
}

async fn backup_on(conn: &mut SqliteConnection, dest: &Path) -> Result<(), StorageError> {
    let text = dest
        .to_str()
        .ok_or_else(|| StorageError::Io("backup path is not valid UTF-8".to_owned()))?;
    if tokio::fs::try_exists(dest)
        .await
        .map_err(|e| StorageError::Io(format!("cannot inspect backup path: {}", e.kind())))?
    {
        return Err(StorageError::Io(
            "backup destination already exists".to_owned(),
        ));
    }
    sqlx::query("VACUUM INTO ?")
        .bind(text)
        .execute(&mut *conn)
        .await
        .map_err(|e| StorageError::Port(db(e)))?;
    Ok(())
}

/// An open `BEGIN IMMEDIATE` transaction on the writer connection.
///
/// Dropping it without [`finish`](Self::finish) rolls back.
#[derive(Debug)]
pub(crate) struct WriteTx {
    tx: Transaction<'static, Sqlite>,
}

impl Deref for WriteTx {
    type Target = SqliteConnection;
    fn deref(&self) -> &SqliteConnection {
        &self.tx
    }
}

impl DerefMut for WriteTx {
    fn deref_mut(&mut self) -> &mut SqliteConnection {
        &mut self.tx
    }
}

impl WriteTx {
    /// Commit when `result` is `Ok`, roll back otherwise, and return `result`.
    pub(crate) async fn finish<T>(self, result: PortResult<T>) -> PortResult<T> {
        match result {
            Ok(v) => {
                self.tx.commit().await.map_err(db)?;
                Ok(v)
            }
            Err(e) => {
                if let Err(rb) = self.tx.rollback().await {
                    tracing::warn!(error = %rb, "rollback failed; connection will be reset by the pool");
                }
                Err(e)
            }
        }
    }
}

/// Shorthand for an `Unavailable` error used when a store has been closed.
#[allow(dead_code)]
pub(crate) fn closed() -> PortError {
    PortError::Unavailable("store is closed".to_owned())
}
