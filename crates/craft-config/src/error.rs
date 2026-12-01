//! Errors for configuration loading.

use crate::diagnostic::{Diagnostic, Severity};
use crate::migrate::MigrationError;
use crate::paths::PathsError;

/// Fatal configuration-loading errors. Recoverable findings are reported as
/// [`Diagnostic`]s instead.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// A required file could not be read.
    #[error("cannot read configuration file {path}: {message}")]
    Io {
        /// File path.
        path: String,
        /// Underlying error text.
        message: String,
    },
    /// A file or input is not valid TOML.
    #[error("cannot parse {source_name}: {message}")]
    Parse {
        /// File path or logical input name.
        source_name: String,
        /// Parser message (includes line/column).
        message: String,
    },
    /// A file exceeds the size limit.
    #[error("configuration file {path} is too large ({size} bytes, limit {limit})")]
    TooLarge {
        /// File path.
        path: String,
        /// Actual size.
        size: u64,
        /// Limit.
        limit: u64,
    },
    /// A `--set key=value` override is malformed.
    #[error("invalid override `{0}`: expected `section.key=value`")]
    InvalidOverride(String),
    /// Serialisation failure.
    #[error("cannot serialise configuration: {0}")]
    Serialize(String),
    /// Migration failure.
    #[error(transparent)]
    Migration(#[from] MigrationError),
    /// Path resolution failure.
    #[error(transparent)]
    Paths(#[from] PathsError),
    /// The merged configuration has validation errors.
    #[error("configuration is invalid ({} error(s))", .0.iter().filter(|d| d.severity == Severity::Error).count())]
    Invalid(Vec<Diagnostic>),
}
