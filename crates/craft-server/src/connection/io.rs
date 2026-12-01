//! Transport-neutral frame I/O used by the connection supervisor.
//!
//! A transport adapts its wire (WebSocket messages, newline-delimited lines)
//! to [`FrameReader`] and [`FrameWriter`]; everything else (limits, dispatch,
//! cancellation, keepalive, teardown) lives once in the supervisor.

use std::io;

use async_trait::async_trait;

use super::outbound::CloseReason;

/// What the peer sent.
#[derive(Debug)]
pub enum ReadEvent {
    /// A complete text frame (one JSON-RPC message).
    Text(String),
    /// A binary frame (never accepted).
    Binary,
    /// A text frame that is not valid UTF-8 (`-32700`).
    InvalidUtf8,
    /// Control traffic (ping/pong): proves liveness, carries no message.
    Activity,
    /// A frame larger than the limit; its content was discarded.
    TooLarge,
    /// The peer closed in an orderly way.
    Closed,
    /// The transport failed.
    Failed(String),
}

/// Inbound half of a connection.
#[async_trait]
pub trait FrameReader: Send {
    /// The next event. Must be cancel-safe.
    async fn next(&mut self) -> ReadEvent;
}

/// Outbound half of a connection.
#[async_trait]
pub trait FrameWriter: Send {
    /// Writes one message.
    async fn write(&mut self, text: String) -> io::Result<()>;
    /// Closes the connection, telling the peer why where the transport can.
    async fn close(&mut self, reason: &CloseReason);
}
