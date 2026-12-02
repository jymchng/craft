//! Transports: how JSON-RPC messages reach a server and come back.
//!
//! A transport turns [`Outgoing`] messages into bytes on the wire and pushes
//! everything the server sends, already parsed and bounded, into a bounded
//! [`Inbound`] channel that the connection's dispatcher drains. A transport
//! owns every task it starts and stops them when it is closed or dropped.
//!
//! * [`stdio`]: a child process, newline-delimited JSON on stdin/stdout.
//! * [`http`]: Streamable HTTP (POST, JSON or SSE responses, optional GET
//!   stream, session ids).

pub mod http;
mod sse;
pub mod stdio;

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use craft_observability::Secret;

use crate::error::McpError;
use crate::jsonrpc::Incoming;

pub use http::HttpSpec;
pub use stdio::StdioSpec;

/// Fully resolved connection parameters of one server (credentials already
/// resolved; see [`crate::McpManager`] for where that happens).
#[derive(Debug, Clone)]
pub enum TransportSpec {
    /// Spawn a child process.
    Stdio(StdioSpec),
    /// Talk to an HTTP endpoint.
    Http(HttpSpec),
}

/// One HTTP header or environment variable whose value may be secret.
#[derive(Clone)]
pub struct NamedValue {
    /// Name.
    pub name: String,
    /// Value. Secret values are never printed.
    pub value: Secret<String>,
    /// Whether the value is a credential (marked sensitive on the wire and
    /// registered with the redactor).
    pub secret: bool,
}

impl NamedValue {
    /// A non-secret value.
    #[must_use]
    pub fn plain(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: Secret::new(value.into()),
            secret: false,
        }
    }

    /// A secret value.
    #[must_use]
    pub fn secret(name: impl Into<String>, value: Secret<String>) -> Self {
        Self {
            name: name.into(),
            value,
            secret: true,
        }
    }
}

impl fmt::Debug for NamedValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.secret {
            write!(f, "{}=<redacted>", self.name)
        } else {
            write!(f, "{}={:?}", self.name, self.value.expose())
        }
    }
}

/// What a transport delivers to the connection.
#[derive(Debug)]
pub(crate) enum Inbound {
    /// A parsed, bounded message.
    Message(Incoming),
    /// A request failed at the transport level (HTTP status, broken stream).
    RequestFailed {
        /// Client request id.
        id: u64,
        /// Why.
        error: McpError,
    },
    /// The connection is gone; nothing more will arrive.
    Closed(String),
}

/// Kind of an outgoing message (the HTTP transport handles each differently).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OutKind {
    /// A request expecting a response.
    Request {
        /// Its id.
        id: u64,
        /// Its method.
        method: String,
        /// How long the caller waits; transport work for the request is
        /// abandoned shortly after.
        timeout: Duration,
    },
    /// A notification.
    Notification,
    /// A response to a server request.
    Response,
}

/// One serialized message.
#[derive(Debug, Clone)]
pub(crate) struct Outgoing {
    pub kind: OutKind,
    pub body: Vec<u8>,
}

/// A connection's wire.
#[async_trait]
pub(crate) trait Transport: Send + Sync + fmt::Debug {
    /// Send one message. Responses arrive on the inbound channel.
    async fn send(&self, message: Outgoing) -> Result<(), McpError>;

    /// The handshake completed with this protocol version.
    fn on_initialized(&self, _protocol_version: &str) {}

    /// Close: graceful within `grace`, then forceful. Idempotent.
    async fn close(&self, grace: Duration);

    /// Stop immediately, without waiting (the shutdown backstop): a stdio
    /// server's process group is killed.
    fn kill(&self);

    /// Process id of a stdio server.
    fn pid(&self) -> Option<u32> {
        None
    }
}
