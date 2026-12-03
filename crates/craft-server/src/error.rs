//! Startup and lifecycle errors of the server (request-level errors are
//! [`craft_protocol::jsonrpc::RpcError`]s, see [`crate::error_map`]).

use std::io;

/// Failure to configure, bind or run the server.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    /// The configuration is invalid or unsafe (for example a non-loopback bind
    /// without authentication).
    #[error("invalid server configuration: {0}")]
    Config(String),
    /// The requested feature is not available on this platform or build.
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// A listener could not be bound.
    #[error("failed to bind {what}: {source}")]
    Bind {
        /// What was being bound (an address or path).
        what: String,
        /// The OS error.
        #[source]
        source: io::Error,
    },
    /// The unix socket path is unsafe or occupied.
    #[error("unix socket: {0}")]
    Socket(String),
    /// A required builder input is missing.
    #[error("server builder is missing `{0}`")]
    MissingParameter(&'static str),
    /// Other I/O failure.
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
}
