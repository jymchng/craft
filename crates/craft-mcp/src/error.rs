//! Errors of the MCP client and manager.
//!
//! Messages may contain server-provided text; it is sanitized
//! ([`crate::sanitize::one_line`]) when the error is built, so an error can be
//! logged or shown without further treatment. Secrets never appear: resolved
//! credentials are never formatted into errors.

use std::time::Duration;

/// Why an MCP operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum McpError {
    /// No server with this name is configured.
    #[error("no MCP server named `{0}` is configured")]
    UnknownServer(String),
    /// The server is disabled in configuration.
    #[error("MCP server `{0}` is disabled")]
    Disabled(String),
    /// The server is not connected (stopped, failed, or reconnecting).
    #[error("MCP server `{server}` is not available: {state}")]
    Unavailable {
        /// Server.
        server: String,
        /// Its state, rendered.
        state: String,
    },
    /// The configuration of a server is unusable.
    #[error("invalid MCP server configuration: {0}")]
    Config(String),
    /// A credential reference could not be resolved (the reason never
    /// contains the secret).
    #[error("credential for MCP server `{server}` could not be resolved: {reason}")]
    Credential {
        /// Server.
        server: String,
        /// Why.
        reason: String,
    },
    /// The server process could not be started or the endpoint not reached.
    #[error("could not connect: {0}")]
    Connect(String),
    /// The transport failed or the connection closed.
    #[error("connection closed: {0}")]
    Closed(String),
    /// The server chose a protocol revision this client does not speak.
    #[error("the server chose unsupported protocol version `{0}`")]
    UnsupportedVersion(String),
    /// The server does not advertise the capability.
    #[error("the server does not support {0}")]
    NotSupported(&'static str),
    /// The server answered with a JSON-RPC error.
    #[error("server error {code}: {message}")]
    Rpc {
        /// JSON-RPC code.
        code: i64,
        /// Sanitized message.
        message: String,
    },
    /// The server's answer did not have the expected shape.
    #[error("invalid response: {0}")]
    InvalidResponse(String),
    /// No answer in time (a `notifications/cancelled` was sent).
    #[error("request timed out after {0:?}")]
    Timeout(Duration),
    /// Cancelled by the caller (a `notifications/cancelled` was sent).
    #[error("request cancelled")]
    Cancelled,
    /// Too many requests are in flight on the connection.
    #[error("too many requests in flight")]
    Busy,
    /// The manager is shutting down.
    #[error("the MCP manager is shutting down")]
    ShuttingDown,
}

impl McpError {
    /// A JSON-RPC error with a sanitized message.
    #[must_use]
    pub fn rpc(code: i64, message: &str) -> Self {
        Self::Rpc {
            code,
            message: crate::sanitize::one_line(message, 512),
        }
    }

    /// Stable machine-readable code (used as the tool error code).
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnknownServer(_) => "mcp.unknown_server",
            Self::Disabled(_) => "mcp.disabled",
            Self::Unavailable { .. } => "mcp.unavailable",
            Self::Config(_) => "mcp.config",
            Self::Credential { .. } => "mcp.credential",
            Self::Connect(_) => "mcp.connect",
            Self::Closed(_) => "mcp.connection_closed",
            Self::UnsupportedVersion(_) => "mcp.unsupported_version",
            Self::NotSupported(_) => "mcp.not_supported",
            Self::Rpc { .. } => "mcp.server_error",
            Self::InvalidResponse(_) => "mcp.invalid_response",
            Self::Timeout(_) => "mcp.timeout",
            Self::Cancelled => "mcp.cancelled",
            Self::Busy => "mcp.busy",
            Self::ShuttingDown => "mcp.shutting_down",
        }
    }
}
