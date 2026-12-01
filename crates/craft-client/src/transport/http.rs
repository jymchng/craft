//! HTTP request/response transport (feature `http`).
//!
//! Every outbound request or notification is one `POST` to the endpoint URL
//! (`POST /rpc`, `docs/architecture/protocol-architecture.md`) whose body is a
//! single JSON-RPC message; the response body is the single JSON-RPC response
//! (empty for notifications). There is no streaming and no server push, so
//! subscriptions and server-initiated requests are unavailable; poll
//! `event.list` / `permission.list` instead (`docs/api/protocol.md`).
//!
//! Authentication is stateless: the bearer token travels in the
//! `Authorization` header of every request, and the SDK skips
//! `auth.authenticate` on this transport.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use craft_protocol::jsonrpc::{Message, RequestId};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::{AbortHandle, JoinSet};
use url::Url;

use super::{
    Connection, FrameSink, FrameStream, Inbound, Transport, TransportFeatures, parse_frame_bytes,
};
use crate::error::TransportError;
use crate::secret::Secret;
use crate::util::{reap, redact_url};

/// Tuning of an [`HttpTransport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct HttpConfig {
    /// Maximum concurrent HTTP requests.
    pub max_in_flight: usize,
    /// Per-HTTP-request transport timeout (independent of the JSON-RPC
    /// request timeout, which is enforced by the client).
    pub http_timeout: Duration,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            max_in_flight: 32,
            http_timeout: Duration::from_secs(60),
        }
    }
}

/// POSTs JSON-RPC messages to an HTTP endpoint.
#[derive(Clone)]
pub struct HttpTransport {
    url: Url,
    bearer: Option<Secret>,
    config: HttpConfig,
}

impl std::fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpTransport")
            .field("url", &redact_url(&self.url))
            .field("bearer", &self.bearer.as_ref().map(|_| "<redacted>"))
            .field("config", &self.config)
            .finish()
    }
}

impl HttpTransport {
    /// A transport posting to `url` (for example `http://127.0.0.1:7777/rpc`).
    #[must_use]
    pub fn new(url: Url) -> Self {
        Self {
            url,
            bearer: None,
            config: HttpConfig::default(),
        }
    }

    /// Sends `token` as `Authorization: Bearer ...` on every request.
    #[must_use]
    pub fn with_bearer(mut self, token: Secret) -> Self {
        self.bearer = Some(token);
        self
    }

    /// Overrides the configuration.
    #[must_use]
    pub fn with_config(mut self, config: HttpConfig) -> Self {
        self.config = config;
        self
    }
}

#[async_trait]
impl Transport for HttpTransport {
    fn name(&self) -> &'static str {
        "http"
    }

    async fn connect(&self) -> Result<Connection, TransportError> {
        let client = reqwest::Client::builder()
            .timeout(self.config.http_timeout)
            .build()
            .map_err(|e| TransportError::Connect(e.without_url().to_string()))?;
        let (tx, rx) = mpsc::channel(256);
        Ok(Connection {
            sink: Box::new(HttpSink {
                client,
                url: self.url.clone(),
                bearer: self.bearer.clone(),
                inbound: tx,
                permits: Arc::new(Semaphore::new(self.config.max_in_flight.max(1))),
                tasks: JoinSet::new(),
                aborts: HashMap::new(),
            }),
            stream: Box::new(HttpStream { rx }),
            features: TransportFeatures {
                server_push: false,
                connection_scoped_auth: false,
            },
        })
    }
}

struct HttpSink {
    client: reqwest::Client,
    url: Url,
    bearer: Option<Secret>,
    inbound: mpsc::Sender<Inbound>,
    permits: Arc<Semaphore>,
    tasks: JoinSet<()>,
    aborts: HashMap<RequestId, AbortHandle>,
}

impl HttpSink {
    fn spawn_post(&mut self, id: Option<RequestId>, body: String) {
        let client = self.client.clone();
        let url = self.url.clone();
        let bearer = self.bearer.clone();
        let inbound = self.inbound.clone();
        let permits = self.permits.clone();
        let task_id = id.clone();
        let handle = self.tasks.spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return;
            };
            let outcome = post(&client, url, bearer.as_ref(), body).await;
            let frame = match (outcome, task_id) {
                (Ok(Some(inbound)), _) => Some(inbound),
                (Ok(None), _) | (Err(_), None) => None,
                (Err(error), Some(id)) => Some(Inbound::RequestFailed { id, error }),
            };
            if let Some(frame) = frame {
                // A closed receiver means the link is being torn down.
                let _ = inbound.send(frame).await;
            }
        });
        if let Some(id) = id {
            self.aborts.insert(id, handle);
        }
    }
}

async fn post(
    client: &reqwest::Client,
    url: Url,
    bearer: Option<&Secret>,
    body: String,
) -> Result<Option<Inbound>, TransportError> {
    let mut request = client
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::ACCEPT, "application/json")
        .body(body);
    if let Some(token) = bearer {
        request = request.bearer_auth(token.expose());
    }
    let response = request.send().await.map_err(map_error)?;
    let status = response.status();
    let bytes = response.bytes().await.map_err(map_error)?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return if status.is_success() {
            Ok(None)
        } else {
            Err(TransportError::Http {
                status: status.as_u16(),
            })
        };
    }
    match parse_frame_bytes(&bytes) {
        message @ Inbound::Message(_) => Ok(Some(message)),
        _ if !status.is_success() => Err(TransportError::Http {
            status: status.as_u16(),
        }),
        other => Ok(Some(other)),
    }
}

fn map_error(error: reqwest::Error) -> TransportError {
    // `without_url` keeps credentials in URLs out of error text.
    let error = error.without_url();
    if error.is_connect() {
        TransportError::Connect(error.to_string())
    } else if error.is_timeout() {
        TransportError::Io(format!("http timeout: {error}"))
    } else {
        TransportError::ConnectionLost(error.to_string())
    }
}

#[async_trait]
impl FrameSink for HttpSink {
    async fn send(&mut self, message: Message) -> Result<(), TransportError> {
        reap(&mut self.tasks);
        self.aborts.retain(|_, handle| !handle.is_finished());
        match &message {
            Message::Notification(n)
                if n.method == craft_protocol::events::METHOD_CANCEL_REQUEST =>
            {
                // The server cannot be told to stop over stateless HTTP: abort
                // the local in-flight POST instead.
                let id = n
                    .params
                    .as_ref()
                    .and_then(|p| p.get("id"))
                    .and_then(|v| serde_json::from_value::<RequestId>(v.clone()).ok());
                if let Some(handle) = id.and_then(|id| self.aborts.remove(&id)) {
                    handle.abort();
                }
            }
            Message::Request(request) => {
                self.spawn_post(Some(request.id.clone()), message.to_json_string());
            }
            Message::Notification(_) | Message::Response(_) => {
                self.spawn_post(None, message.to_json_string());
            }
        }
        Ok(())
    }

    async fn close(&mut self) {
        self.tasks.abort_all();
    }
}

struct HttpStream {
    rx: mpsc::Receiver<Inbound>,
}

#[async_trait]
impl FrameStream for HttpStream {
    async fn recv(&mut self) -> Result<Option<Inbound>, TransportError> {
        Ok(self.rx.recv().await)
    }
}
