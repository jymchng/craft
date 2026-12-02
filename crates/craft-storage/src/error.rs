//! Error types and the mapping from SQLx/SQLite failures to [`PortError`].
//!
//! The mapping is deliberate about **what it leaves out**: SQLite error messages can contain
//! table and column names, and driver errors can embed bound values in some configurations. No
//! message produced here includes SQL text, bound parameters or stored content -- only a stable
//! description of the failure class (and the SQLite result code), so port errors are safe to log
//! and to return to clients.

use craft_application::ports::PortError;
use sqlx::error::ErrorKind;

/// Failure to open, migrate or administer a store (as opposed to a port call).
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// The supplied configuration cannot be used (wrong backend, bad path, ...).
    #[error("invalid storage configuration: {0}")]
    Config(String),
    /// The database could not be opened or is not usable.
    #[error("cannot open database: {0}")]
    Open(String),
    /// Applying or verifying migrations failed. The database is left at the last fully applied
    /// migration (every migration runs in its own transaction) and opening may be retried.
    #[error("migration failed: {0}")]
    Migration(String),
    /// A filesystem operation (backup, directory creation) failed.
    #[error("i/o error: {0}")]
    Io(String),
    /// A port-level failure surfaced during administration (health check, integrity check).
    #[error(transparent)]
    Port(#[from] PortError),
}

impl From<StorageError> for PortError {
    fn from(e: StorageError) -> Self {
        match e {
            StorageError::Port(p) => p,
            StorageError::Config(m) => PortError::Constraint(m),
            StorageError::Open(m) | StorageError::Io(m) => PortError::Unavailable(m),
            StorageError::Migration(m) => PortError::Other(m),
        }
    }
}

/// SQLite primary result codes the mapper distinguishes.
mod code {
    pub const PERM: i64 = 3;
    pub const BUSY: i64 = 5;
    pub const LOCKED: i64 = 6;
    pub const READONLY: i64 = 8;
    pub const IOERR: i64 = 10;
    pub const CORRUPT: i64 = 11;
    pub const FULL: i64 = 13;
    pub const CANTOPEN: i64 = 14;
    pub const NOTADB: i64 = 26;
    pub const CONSTRAINT_TRIGGER: i64 = 1811;
}

/// Map a driver error onto the port vocabulary without leaking SQL or content.
pub(crate) fn map_db(err: &sqlx::Error) -> PortError {
    match err {
        sqlx::Error::Database(db) => {
            match db.kind() {
                ErrorKind::UniqueViolation => {
                    return PortError::AlreadyExists {
                        entity: "record",
                        id: "unique constraint".to_owned(),
                    };
                }
                ErrorKind::ForeignKeyViolation => {
                    return PortError::Constraint("foreign key constraint violated".to_owned());
                }
                ErrorKind::NotNullViolation | ErrorKind::CheckViolation => {
                    return PortError::Constraint("data constraint violated".to_owned());
                }
                _ => {}
            }
            let extended = db
                .code()
                .and_then(|c| c.parse::<i64>().ok())
                .unwrap_or_default();
            match extended & 0xff {
                code::BUSY | code::LOCKED => {
                    PortError::Unavailable("database is busy or locked".to_owned())
                }
                code::READONLY | code::PERM | code::CANTOPEN | code::IOERR | code::FULL => {
                    PortError::Unavailable(format!(
                        "database storage is unavailable (sqlite code {extended})"
                    ))
                }
                code::CORRUPT | code::NOTADB => {
                    PortError::Corrupt(format!("database file is corrupt (sqlite code {extended})"))
                }
                _ => {
                    // SQLITE_CONSTRAINT_TRIGGER (1811) is what SQLite reports for `ON DELETE
                    // RESTRICT` foreign keys and for trigger `RAISE(ABORT)` (the append-only
                    // tables): both are data constraints. Anything else is opaque on purpose.
                    if extended == code::CONSTRAINT_TRIGGER {
                        if db.message().contains("append-only") {
                            PortError::Constraint("record is append-only".to_owned())
                        } else {
                            PortError::Constraint("data constraint violated".to_owned())
                        }
                    } else {
                        PortError::Other(format!("database error (sqlite code {extended})"))
                    }
                }
            }
        }
        sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed | sqlx::Error::WorkerCrashed => {
            PortError::Unavailable("database connection pool is unavailable".to_owned())
        }
        sqlx::Error::Io(_) => PortError::Unavailable("database i/o failure".to_owned()),
        sqlx::Error::ColumnDecode { .. }
        | sqlx::Error::Decode(_)
        | sqlx::Error::ColumnNotFound(_)
        | sqlx::Error::ColumnIndexOutOfBounds { .. }
        | sqlx::Error::TypeNotFound { .. } => {
            PortError::Corrupt("stored row has an unexpected shape".to_owned())
        }
        _ => PortError::Other("database error".to_owned()),
    }
}

/// `.map_err(db)` shorthand for sqlx results.
pub(crate) fn db(err: sqlx::Error) -> PortError {
    map_db(&err)
}

/// A decode failure of a stored value; carries only the kind of thing that was corrupt.
pub(crate) fn corrupt(what: &str) -> PortError {
    PortError::Corrupt(format!("stored {what} cannot be decoded"))
}

#[cfg(test)]
mod tests {
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{ConnectOptions, SqliteConnection};

    use super::*;

    /// A private in-memory database with a schema that can trigger every
    /// constraint class the mapper distinguishes.
    async fn db_with_schema() -> SqliteConnection {
        let mut c = SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true)
            .connect()
            .await
            .unwrap();
        sqlx::raw_sql(
            "CREATE TABLE parent (id INTEGER PRIMARY KEY);
             CREATE TABLE t (
                 id INTEGER PRIMARY KEY,
                 name TEXT NOT NULL UNIQUE,
                 n INTEGER CHECK (n >= 0),
                 parent_id INTEGER REFERENCES parent(id)
             );
             CREATE TABLE journal (id INTEGER PRIMARY KEY);
             CREATE TRIGGER journal_no_update BEFORE UPDATE ON journal
             BEGIN SELECT RAISE(ABORT, 'journal is append-only'); END;
             CREATE TABLE guarded (id INTEGER PRIMARY KEY);
             CREATE TRIGGER guarded_no_delete BEFORE DELETE ON guarded
             BEGIN SELECT RAISE(ABORT, 'private_trigger_detail'); END;
             INSERT INTO t (id, name, n) VALUES (1, 'taken', 1);
             INSERT INTO journal (id) VALUES (1);
             INSERT INTO guarded (id) VALUES (1);",
        )
        .execute(&mut c)
        .await
        .unwrap();
        c
    }

    async fn fail(c: &mut SqliteConnection, sql: &'static str) -> PortError {
        let err = sqlx::raw_sql(sql).execute(&mut *c).await.unwrap_err();
        map_db(&err)
    }

    /// The mapped message carries no SQL, table names or bound values.
    fn assert_sanitized(e: &PortError) {
        let text = e.to_string();
        for leak in [
            "INSERT",
            "UPDATE",
            "parent",
            "journal",
            "guarded",
            "taken",
            "private_trigger_detail",
        ] {
            assert!(!text.contains(leak), "{text:?} leaks {leak:?}");
        }
    }

    #[tokio::test]
    async fn constraint_violations_map_to_port_vocabulary_without_leaking_sql() {
        let mut c = db_with_schema().await;

        let e = fail(&mut c, "INSERT INTO t (name) VALUES ('taken')").await;
        assert!(
            matches!(
                e,
                PortError::AlreadyExists {
                    entity: "record",
                    ..
                }
            ),
            "{e:?}"
        );
        assert_sanitized(&e);

        let e = fail(&mut c, "INSERT INTO t (name, parent_id) VALUES ('x', 99)").await;
        assert_eq!(
            e,
            PortError::Constraint("foreign key constraint violated".to_owned())
        );
        assert_sanitized(&e);

        let e = fail(&mut c, "INSERT INTO t (name) VALUES (NULL)").await;
        assert_eq!(
            e,
            PortError::Constraint("data constraint violated".to_owned())
        );

        let e = fail(&mut c, "INSERT INTO t (name, n) VALUES ('y', -1)").await;
        assert_eq!(
            e,
            PortError::Constraint("data constraint violated".to_owned())
        );
        assert_sanitized(&e);
    }

    #[tokio::test]
    async fn trigger_aborts_distinguish_append_only_tables() {
        let mut c = db_with_schema().await;
        let e = fail(&mut c, "UPDATE journal SET id = 2 WHERE id = 1").await;
        assert_eq!(e, PortError::Constraint("record is append-only".to_owned()));

        // Any other trigger abort is a generic data constraint; its custom
        // message is not echoed.
        let e = fail(&mut c, "DELETE FROM guarded WHERE id = 1").await;
        assert_eq!(
            e,
            PortError::Constraint("data constraint violated".to_owned())
        );
        assert_sanitized(&e);
    }

    #[tokio::test]
    async fn other_database_errors_are_opaque_and_carry_only_the_code() {
        let mut c = db_with_schema().await;
        // SQLITE_ERROR (1), e.g. a statement on a missing table.
        let e = fail(&mut c, "SELECT * FROM no_such_table_name").await;
        assert_eq!(
            e,
            PortError::Other("database error (sqlite code 1)".to_owned())
        );
        assert!(!e.to_string().contains("no_such_table_name"));

        // A read-only database refusing a write is "unavailable", not corruption.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ro.db");
        let mut rw = SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        sqlx::raw_sql("CREATE TABLE z (id INTEGER)")
            .execute(&mut rw)
            .await
            .unwrap();
        drop(rw);
        let mut ro = SqliteConnectOptions::new()
            .filename(&path)
            .read_only(true)
            .connect()
            .await
            .unwrap();
        let e = fail(&mut ro, "INSERT INTO z (id) VALUES (1)").await;
        assert_eq!(
            e,
            PortError::Unavailable("database storage is unavailable (sqlite code 8)".to_owned())
        );
    }

    #[test]
    fn driver_level_failures_map_by_class() {
        for err in [
            sqlx::Error::PoolTimedOut,
            sqlx::Error::PoolClosed,
            sqlx::Error::WorkerCrashed,
        ] {
            assert_eq!(
                map_db(&err),
                PortError::Unavailable("database connection pool is unavailable".to_owned())
            );
        }
        let io = sqlx::Error::Io(std::io::Error::other("disk failure at /private/path"));
        assert_eq!(
            map_db(&io),
            PortError::Unavailable("database i/o failure".to_owned())
        );
        for err in [
            sqlx::Error::ColumnNotFound("doc".to_owned()),
            sqlx::Error::ColumnIndexOutOfBounds { index: 3, len: 2 },
            sqlx::Error::Decode("bad utf-8 in 'hunter2'".into()),
        ] {
            let mapped = map_db(&err);
            assert_eq!(
                mapped,
                PortError::Corrupt("stored row has an unexpected shape".to_owned())
            );
            assert!(!mapped.to_string().contains("hunter2"));
        }
        assert_eq!(
            map_db(&sqlx::Error::RowNotFound),
            PortError::Other("database error".to_owned())
        );
        assert_eq!(
            db(sqlx::Error::PoolClosed),
            map_db(&sqlx::Error::PoolClosed)
        );
        assert_eq!(
            corrupt("session"),
            PortError::Corrupt("stored session cannot be decoded".to_owned())
        );
    }

    #[test]
    fn storage_errors_convert_to_port_errors_by_class() {
        assert_eq!(
            PortError::from(StorageError::Config("bad".into())),
            PortError::Constraint("bad".into())
        );
        assert_eq!(
            PortError::from(StorageError::Open("o".into())),
            PortError::Unavailable("o".into())
        );
        assert_eq!(
            PortError::from(StorageError::Io("i".into())),
            PortError::Unavailable("i".into())
        );
        assert_eq!(
            PortError::from(StorageError::Migration("m".into())),
            PortError::Other("m".into())
        );
        let inner = PortError::not_found("session", "ses_1");
        assert_eq!(
            PortError::from(StorageError::Port(inner.clone())),
            inner,
            "port errors pass through unchanged"
        );
        assert_eq!(
            StorageError::Migration("v3".into()).to_string(),
            "migration failed: v3"
        );
    }
}
