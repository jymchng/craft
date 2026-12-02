//! Transports: how framed JSON-RPC messages reach the server.
//!
//! A [`Transport`] is a *connector*: [`Transport::connect`] produces a fresh
//! [`Connection`], a duplex of [`FrameSink`] (outbound) and [`FrameStream`]
//! (inbound) halves. The client calls it again to reconnect. Transports carry
//! one JSON-RPC message per frame and never interpret the messages.
//!
//! | Transport | Type | Framing | Server push |
//! |---|---|---|---|
//! | WebSocket | [`WebSocketTransport`] | one text frame per message; ping/pong keepalive | yes |
//! | Unix socket | [`UnixTransport`] (unix only) | `\n`-delimited JSON | yes |
//! | Named pipe | [`NamedPipeTransport`] | `\n`-delimited JSON | yes (Windows only, untested) |
//! | In-memory | [`MemoryConnector`] | channel of JSON text frames | yes |
//! | HTTP (`http` feature) | `HttpTransport` | `POST` body per message | no |
//!
//! Implement [`Transport`] yourself for anything else and pass it as
//! [`Endpoint::Custom`](crate::Endpoint::Custom).

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use craft_protocol::jsonrpc::{Message, ParseFailure, RequestId};

use crate::error::TransportError;

pub(crate) mod line;
pub mod memory;
mod pipe;
#[cfg(unix)]
mod uds;
mod ws;

#[cfg(feature = "http")]
mod http;

#[cfg(feature = "http")]
pub use http::{HttpConfig, HttpTransport};
pub use memory::{MemoryAcceptor, MemoryConnector, MemoryPeer, memory_pair};
pub use pipe::NamedPipeTransport;
#[cfg(unix)]
pub use uds::UnixTransport;
pub use ws::{WebSocketConfig, WebSocketTransport};

/// Default maximum size of one inbound frame (16 MiB).
pub const DEFAULT_MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// What a transport can do; the client adapts to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportFeatures {
    /// The server can push notifications and send requests (needed for
    /// subscriptions and server-initiated requests).
    pub server_push: bool,
    /// Authentication state lives on the connection, so `auth.authenticate`
    /// after `client.hello` is meaningful. Stateless transports (HTTP)
    /// authenticate every message with the bearer token instead.
    pub connection_scoped_auth: bool,
}

/// One inbound frame after framing, before dispatch.
#[derive(Debug)]
#[non_exhaustive]
pub enum Inbound {
    /// A well-formed JSON-RPC message.
    Message(Message),
    /// A frame that is not valid JSON-RPC. Not fatal: the SDK logs and ignores it.
    Malformed(ParseFailure),
    /// A request-scoped transport failure reported by stateless transports
    /// (HTTP): only the request `id` fails, the connection stays usable.
    RequestFailed {
        /// The request that failed.
        id: RequestId,
        /// What went wrong.
        error: TransportError,
    },
}

/// Outbound half of a [`Connection`].
#[async_trait]
pub trait FrameSink: Send + 'static {
    /// Sends one message. May apply transport backpressure.
    ///
    /// # Errors
    ///
    /// A fatal [`TransportError`]; the connection is then considered lost.
    async fn send(&mut self, message: Message) -> Result<(), TransportError>;

    /// How often [`FrameSink::keepalive`] should be called; `None` disables it.
    fn keepalive_interval(&self) -> Option<Duration> {
        None
    }

    /// Called periodically. Transports with keepalive send a ping and fail
    /// when the peer has been silent for too long. The default does nothing.
    ///
    /// # Errors
    ///
    /// [`TransportError::KeepaliveTimeout`] or a write failure.
    async fn keepalive(&mut self) -> Result<(), TransportError> {
        Ok(())
    }

    /// Gracefully closes the connection (best effort).
    async fn close(&mut self);
}

/// Inbound half of a [`Connection`].
#[async_trait]
pub trait FrameStream: Send + 'static {
    /// Receives the next frame. `Ok(None)` means the peer closed cleanly.
    ///
    /// Must be cancel-safe: the client drops the future when it shuts down.
    ///
    /// # Errors
    ///
    /// A fatal [`TransportError`].
    async fn recv(&mut self) -> Result<Option<Inbound>, TransportError>;
}

/// A live duplex connection produced by a [`Transport`].
pub struct Connection {
    /// Outbound half.
    pub sink: Box<dyn FrameSink>,
    /// Inbound half.
    pub stream: Box<dyn FrameStream>,
    /// Capabilities of the transport.
    pub features: TransportFeatures,
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("features", &self.features)
            .finish_non_exhaustive()
    }
}

/// A reusable connector.
#[async_trait]
pub trait Transport: fmt::Debug + Send + Sync + 'static {
    /// Short stable name for logs (`websocket`, `unix`, ...).
    fn name(&self) -> &'static str;

    /// Opens a new connection.
    ///
    /// # Errors
    ///
    /// [`TransportError::Connect`] (or `Unsupported`) when it cannot.
    async fn connect(&self) -> Result<Connection, TransportError>;
}

#[async_trait]
impl<T: Transport + ?Sized> Transport for Arc<T> {
    fn name(&self) -> &'static str {
        (**self).name()
    }

    async fn connect(&self) -> Result<Connection, TransportError> {
        (**self).connect().await
    }
}

/// Parses a text frame into an [`Inbound`].
pub(crate) fn parse_frame(text: &str) -> Inbound {
    match Message::parse(text) {
        Ok(message) => Inbound::Message(message),
        Err(failure) => Inbound::Malformed(failure),
    }
}

/// Parses a byte frame into an [`Inbound`].
pub(crate) fn parse_frame_bytes(bytes: &[u8]) -> Inbound {
    match Message::parse_slice(bytes) {
        Ok(message) => Inbound::Message(message),
        Err(failure) => Inbound::Malformed(failure),
    }
}
