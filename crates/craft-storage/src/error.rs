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
