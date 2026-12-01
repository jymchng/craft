//! WebSocket transport: one JSON-RPC message per text frame.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use craft_protocol::jsonrpc::Message;
use futures::stream::{SplitSink, SplitStream};
use futures::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::error::Error as WsError;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig as TungsteniteConfig;
use tokio_tungstenite::tungstenite::{Bytes, Message as WsMessage};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async_with_config};
use url::Url;

use super::{
    Connection, DEFAULT_MAX_FRAME_BYTES, FrameSink, FrameStream, Inbound, Transport,
    TransportFeatures, parse_frame, parse_frame_bytes,
};
use crate::error::TransportError;
use crate::secret::Secret;
use crate::util::redact_url;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Tuning of a [`WebSocketTransport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct WebSocketConfig {
    /// Largest accepted inbound message.
    pub max_message_bytes: usize,
    /// Interval between keepalive pings. `None` disables keepalive.
    pub ping_interval: Option<Duration>,
    /// The connection is declared dead when nothing (not even a pong) arrived
    /// for this long. Only checked when keepalive is enabled.
    pub idle_timeout: Duration,
}

impl Default for WebSocketConfig {
    fn default() -> Self {
        Self {
            max_message_bytes: DEFAULT_MAX_FRAME_BYTES,
            ping_interval: Some(Duration::from_secs(15)),
            idle_timeout: Duration::from_secs(45),
        }
    }
}

impl WebSocketConfig {
    /// Sets the ping interval (`None` disables keepalive).
    #[must_use]
    pub fn with_ping_interval(mut self, interval: Option<Duration>) -> Self {
        self.ping_interval = interval;
        self
    }

    /// Sets the idle timeout.
    #[must_use]
    pub fn with_idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = timeout;
        self
    }

    /// Sets the maximum inbound message size.
    #[must_use]
    pub fn with_max_message_bytes(mut self, max: usize) -> Self {
        self.max_message_bytes = max;
        self
    }
}

/// Connects to a craft server over WebSocket (`ws://`, or `wss://` with the
/// `tls` feature).
///
/// A bearer token, when given, is sent in the `Authorization` header of the
/// upgrade request and never in the URL (`docs/architecture/protocol-architecture.md`).
#[derive(Clone)]
pub struct WebSocketTransport {
    url: Url,
    bearer: Option<Secret>,
    config: WebSocketConfig,
}

impl std::fmt::Debug for WebSocketTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSocketTransport")
            .field("url", &redact_url(&self.url))
            .field("bearer", &self.bearer.as_ref().map(|_| "<redacted>"))
            .field("config", &self.config)
            .finish()
    }
}

impl WebSocketTransport {
    /// A transport for `url`.
    #[must_use]
    pub fn new(url: Url) -> Self {
        Self {
            url,
            bearer: None,
            config: WebSocketConfig::default(),
        }
    }

    /// Sends `token` as `Authorization: Bearer ...` on the upgrade request.
    #[must_use]
    pub fn with_bearer(mut self, token: Secret) -> Self {
        self.bearer = Some(token);
        self
    }

    /// Overrides the configuration.
    #[must_use]
    pub fn with_config(mut self, config: WebSocketConfig) -> Self {
        self.config = config;
        self
    }
}

fn map_ws_error(error: &WsError) -> TransportError {
    match error {
        WsError::ConnectionClosed | WsError::AlreadyClosed => {
            TransportError::ConnectionLost("websocket closed".into())
        }
        WsError::Io(e) => TransportError::Io(e.to_string()),
        WsError::Capacity(_) => TransportError::FrameTooLarge {
            limit: DEFAULT_MAX_FRAME_BYTES,
        },
        other => TransportError::ConnectionLost(other.to_string()),
    }
}

#[async_trait]
impl Transport for WebSocketTransport {
    fn name(&self) -> &'static str {
        "websocket"
    }

    async fn connect(&self) -> Result<Connection, TransportError> {
        let shown = redact_url(&self.url);
        let mut request = self
            .url
            .as_str()
            .into_client_request()
            .map_err(|e| TransportError::Connect(format!("{shown}: {e}")))?;
        if let Some(token) = &self.bearer {
            let mut value = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
                .map_err(|_| TransportError::Connect("token is not a valid header value".into()))?;
            value.set_sensitive(true);
            request.headers_mut().insert("authorization", value);
        }
        let config = TungsteniteConfig::default()
            .max_message_size(Some(self.config.max_message_bytes))
            .max_frame_size(Some(self.config.max_message_bytes));
        let (socket, _response) = connect_async_with_config(request, Some(config), true)
            .await
            .map_err(|e| TransportError::Connect(format!("{shown}: {e}")))?;
        let (sink, stream) = socket.split();
        let origin = Instant::now();
        let last_rx = Arc::new(AtomicU64::new(0));
        Ok(Connection {
            sink: Box::new(WsSink {
                sink,
                origin,
                last_rx: last_rx.clone(),
                config: self.config,
            }),
            stream: Box::new(WsStream {
                stream,
                origin,
                last_rx,
            }),
            features: TransportFeatures {
                server_push: true,
                connection_scoped_auth: true,
            },
        })
    }
}

struct WsSink {
    sink: SplitSink<Socket, WsMessage>,
    origin: Instant,
    last_rx: Arc<AtomicU64>,
    config: WebSocketConfig,
}

#[async_trait]
impl FrameSink for WsSink {
    async fn send(&mut self, message: Message) -> Result<(), TransportError> {
        self.sink
            .send(WsMessage::text(message.to_json_string()))
            .await
            .map_err(|e| map_ws_error(&e))
    }

    fn keepalive_interval(&self) -> Option<Duration> {
        self.config.ping_interval
    }

    async fn keepalive(&mut self) -> Result<(), TransportError> {
        let now = u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX);
        let idle = Duration::from_millis(now.saturating_sub(self.last_rx.load(Ordering::Relaxed)));
        if idle > self.config.idle_timeout {
            return Err(TransportError::KeepaliveTimeout(idle));
        }
        self.sink
            .send(WsMessage::Ping(Bytes::new()))
            .await
            .map_err(|e| map_ws_error(&e))
    }

    async fn close(&mut self) {
        let _ = self.sink.send(WsMessage::Close(None)).await;
        let _ = self.sink.close().await;
    }
}

struct WsStream {
    stream: SplitStream<Socket>,
    origin: Instant,
    last_rx: Arc<AtomicU64>,
}

#[async_trait]
impl FrameStream for WsStream {
    async fn recv(&mut self) -> Result<Option<Inbound>, TransportError> {
        loop {
            let Some(frame) = self.stream.next().await else {
                return Ok(None);
            };
            let frame = match frame {
                Ok(frame) => frame,
                Err(WsError::ConnectionClosed | WsError::AlreadyClosed) => return Ok(None),
                Err(e) => return Err(map_ws_error(&e)),
            };
            let now = u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX);
            self.last_rx.store(now, Ordering::Relaxed);
            match frame {
                WsMessage::Text(text) => return Ok(Some(parse_frame(text.as_str()))),
                WsMessage::Binary(bytes) => return Ok(Some(parse_frame_bytes(&bytes))),
                WsMessage::Close(_) => return Ok(None),
                // tungstenite answers pings itself; pongs only prove liveness.
                WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_) => {}
            }
        }
    }
}
