//! In-memory duplex transport for tests and embedding.
//!
//! [`memory_pair`] returns a [`MemoryConnector`] (the client side, usable as a
//! [`Transport`](super::Transport)) and a [`MemoryAcceptor`] (the server side).
//! Every `connect` produces a [`MemoryPeer`] on the acceptor: the other end of
//! one connection. Frames are JSON text, exactly like on the wire, so framing
//! and parse errors behave identically to real transports. Dropping the peer
//! simulates the server dropping the connection.
//!
//! ```
//! use craft_client::transport::{Inbound, Transport, memory_pair};
//! use craft_protocol::jsonrpc::{Message, Request};
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! let (connector, mut acceptor) = memory_pair();
//! let mut connection = connector.connect().await.unwrap();
//! let mut peer = acceptor.accept().await.unwrap();
//!
//! // Client -> server.
//! connection.sink.send(Request::new(1, "system.health", None).into()).await.unwrap();
//! let Some(Ok(Message::Request(request))) = peer.recv().await else { panic!() };
//! assert_eq!(request.method, "system.health");
//!
//! // Server -> client.
//! peer.send_text(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#).await.unwrap();
//! let inbound = connection.stream.recv().await.unwrap().unwrap();
//! assert!(matches!(inbound, Inbound::Message(Message::Response(_))));
//! # }
//! ```

use async_trait::async_trait;
use craft_protocol::jsonrpc::{Message, ParseFailure};
use tokio::sync::mpsc;

use super::{
    Connection, FrameSink, FrameStream, Inbound, Transport, TransportFeatures, parse_frame,
};
use crate::error::TransportError;

/// Frames buffered per direction.
const CHANNEL_CAPACITY: usize = 256;

/// Creates a connected connector/acceptor pair.
#[must_use]
pub fn memory_pair() -> (MemoryConnector, MemoryAcceptor) {
    let (tx, rx) = mpsc::channel(16);
    (MemoryConnector { accept_tx: tx }, MemoryAcceptor { rx })
}

/// Client side: a [`Transport`] whose connections end at a [`MemoryAcceptor`].
#[derive(Debug, Clone)]
pub struct MemoryConnector {
    accept_tx: mpsc::Sender<MemoryPeer>,
}

/// Server side: yields the peer end of each client connection.
#[derive(Debug)]
pub struct MemoryAcceptor {
    rx: mpsc::Receiver<MemoryPeer>,
}

impl MemoryAcceptor {
    /// Waits for the next client connection. `None` once every connector is
    /// dropped.
    pub async fn accept(&mut self) -> Option<MemoryPeer> {
        self.rx.recv().await
    }
}

/// The server end of one in-memory connection.
#[derive(Debug)]
pub struct MemoryPeer {
    to_client: mpsc::Sender<String>,
    from_client: mpsc::Receiver<String>,
}

impl MemoryPeer {
    /// Sends a raw text frame to the client (may be invalid JSON-RPC).
    ///
    /// # Errors
    ///
    /// [`TransportError::ConnectionLost`] when the client is gone.
    pub async fn send_text(&self, text: impl Into<String>) -> Result<(), TransportError> {
        self.to_client
            .send(text.into())
            .await
            .map_err(|_| TransportError::ConnectionLost("client disconnected".into()))
    }

    /// Sends a message to the client.
    ///
    /// # Errors
    ///
    /// [`TransportError::ConnectionLost`] when the client is gone.
    pub async fn send(&self, message: Message) -> Result<(), TransportError> {
        self.send_text(message.to_json_string()).await
    }

    /// Receives the next raw frame from the client; `None` when it disconnected.
    pub async fn recv_text(&mut self) -> Option<String> {
        self.from_client.recv().await
    }

    /// Receives and parses the next frame from the client.
    pub async fn recv(&mut self) -> Option<Result<Message, ParseFailure>> {
        let text = self.recv_text().await?;
        Some(Message::parse(&text))
    }
}

#[async_trait]
impl Transport for MemoryConnector {
    fn name(&self) -> &'static str {
        "memory"
    }

    async fn connect(&self) -> Result<Connection, TransportError> {
        let (to_client, from_server) = mpsc::channel(CHANNEL_CAPACITY);
        let (to_server, from_client) = mpsc::channel(CHANNEL_CAPACITY);
        self.accept_tx
            .send(MemoryPeer {
                to_client,
                from_client,
            })
            .await
            .map_err(|_| TransportError::Connect("in-memory server is gone".into()))?;
        Ok(Connection {
            sink: Box::new(MemorySink { tx: to_server }),
            stream: Box::new(MemoryStream { rx: from_server }),
            features: TransportFeatures {
                server_push: true,
                connection_scoped_auth: true,
            },
        })
    }
}

struct MemorySink {
    tx: mpsc::Sender<String>,
}

#[async_trait]
impl FrameSink for MemorySink {
    async fn send(&mut self, message: Message) -> Result<(), TransportError> {
        self.tx
            .send(message.to_json_string())
            .await
            .map_err(|_| TransportError::ConnectionLost("peer dropped".into()))
    }

    async fn close(&mut self) {
        // Dropping the sender (with the sink) closes the peer's receive side.
    }
}

struct MemoryStream {
    rx: mpsc::Receiver<String>,
}

#[async_trait]
impl FrameStream for MemoryStream {
    async fn recv(&mut self) -> Result<Option<Inbound>, TransportError> {
        Ok(self.rx.recv().await.map(|text| parse_frame(&text)))
    }
}
