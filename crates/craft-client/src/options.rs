//! Connection and per-call options.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use craft_protocol::capabilities::CapabilitySet;
use craft_protocol::dto::{ClientInfo, ClientType};
use craft_protocol::ids::{CorrelationId, IdempotencyKey};
use craft_protocol::version::VersionRange;
use url::Url;

use crate::error::ClientError;
use crate::secret::Secret;
use crate::server_requests::ServerRequestHandler;
use crate::transport::{NamedPipeTransport, Transport, WebSocketConfig, WebSocketTransport};
use crate::util::{Backoff, Jitter, redact_url};

/// Where to connect.
#[non_exhaustive]
#[derive(Clone)]
pub enum Endpoint {
    /// `ws://` or `wss://` (the latter needs the `tls` feature).
    WebSocket(Url),
    /// A Unix domain socket path (Unix only).
    Unix(PathBuf),
    /// A Windows named pipe, for example `\\.\pipe\craft` (Windows only).
    NamedPipe(String),
    /// `http://` or `https://`: request/response only (feature `http`).
    Http(Url),
    /// An in-memory connector (tests, embedding).
    Memory(crate::transport::MemoryConnector),
    /// Any custom [`Transport`].
    Custom(Arc<dyn Transport>),
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WebSocket(url) => write!(f, "WebSocket({})", redact_url(url)),
            Self::Unix(path) => write!(f, "Unix({})", path.display()),
            Self::NamedPipe(name) => write!(f, "NamedPipe({name})"),
            Self::Http(url) => write!(f, "Http({})", redact_url(url)),
            Self::Memory(_) => f.write_str("Memory"),
            Self::Custom(t) => write!(f, "Custom({})", t.name()),
        }
    }
}

impl Endpoint {
    /// Parses an endpoint string:
    ///
    /// * `ws://host:port/path`, `wss://...`
    /// * `http://host:port/rpc`, `https://...`
    /// * `unix:///run/craft/craft.sock` or `unix:/path` or an absolute path
    ///   starting with `/`
    /// * `pipe://craft` or `\\.\pipe\craft`
    ///
    /// # Errors
    ///
    /// [`ClientError::Config`] for unknown schemes or malformed URLs.
    pub fn parse(input: &str) -> Result<Self, ClientError> {
        let input = input.trim();
        if input.starts_with('/') {
            return Ok(Self::Unix(PathBuf::from(input)));
        }
        if input.starts_with(r"\\") {
            return Ok(Self::NamedPipe(input.to_owned()));
        }
        if let Some(path) = input.strip_prefix("unix://") {
            return Ok(Self::Unix(PathBuf::from(path)));
        }
        if let Some(path) = input.strip_prefix("unix:") {
            return Ok(Self::Unix(PathBuf::from(path)));
        }
        if let Some(name) = input.strip_prefix("pipe://") {
            return Ok(Self::NamedPipe(format!(r"\\.\pipe\{name}")));
        }
        let url = Url::parse(input)
            .map_err(|e| ClientError::Config(format!("invalid endpoint URL: {e}")))?;
        match url.scheme() {
            "ws" | "wss" => Ok(Self::WebSocket(url)),
            "http" | "https" => Ok(Self::Http(url)),
            other => Err(ClientError::Config(format!(
                "unsupported endpoint scheme `{other}`"
            ))),
        }
    }

    /// Builds the transport. `bearer` is the API token for transports that
    /// authenticate at the transport layer (WebSocket upgrade, HTTP).
    pub(crate) fn into_transport(
        self,
        bearer: Option<&Secret>,
        ws: WebSocketConfig,
    ) -> Result<Arc<dyn Transport>, ClientError> {
        Ok(match self {
            Self::WebSocket(url) => {
                if url.scheme() == "wss" && !cfg!(feature = "tls") {
                    return Err(ClientError::Config(
                        "`wss://` needs the `tls` feature of craft-client".into(),
                    ));
                }
                let mut t = WebSocketTransport::new(url).with_config(ws);
                if let Some(token) = bearer {
                    t = t.with_bearer(token.clone());
                }
                Arc::new(t)
            }
            Self::Unix(path) => unix_transport(path)?,
            Self::NamedPipe(name) => Arc::new(NamedPipeTransport::new(name)),
            Self::Http(url) => http_transport(url, bearer)?,
            Self::Memory(connector) => Arc::new(connector),
            Self::Custom(transport) => transport,
        })
    }
}

#[cfg(unix)]
#[allow(clippy::unnecessary_wraps)]
fn unix_transport(path: PathBuf) -> Result<Arc<dyn Transport>, ClientError> {
    Ok(Arc::new(crate::transport::UnixTransport::new(path)))
}

#[cfg(not(unix))]
fn unix_transport(_path: PathBuf) -> Result<Arc<dyn Transport>, ClientError> {
    Err(ClientError::Unsupported(
        "Unix domain sockets are not available on this platform".into(),
    ))
}

#[cfg(feature = "http")]
#[allow(clippy::unnecessary_wraps)]
fn http_transport(url: Url, bearer: Option<&Secret>) -> Result<Arc<dyn Transport>, ClientError> {
    let mut t = crate::transport::HttpTransport::new(url);
    if let Some(token) = bearer {
        t = t.with_bearer(token.clone());
    }
    Ok(Arc::new(t))
}

#[cfg(not(feature = "http"))]
fn http_transport(_url: Url, _bearer: Option<&Secret>) -> Result<Arc<dyn Transport>, ClientError> {
    Err(ClientError::Unsupported(
        "the HTTP transport needs the `http` feature of craft-client".into(),
    ))
}

/// How the client authenticates (`auth.authenticate`; bearer header where the
/// transport is stateless).
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub enum Auth {
    /// `local_owner` credentials: for protected local transports (Unix socket,
    /// named pipe, loopback) where the OS identity is the credential.
    LocalOwnerSocket,
    /// An API token created with `auth.token.create`.
    Token(Secret),
    /// No credentials: only public methods (`system.health`, ...) work.
    #[default]
    None,
}

/// Retry behaviour for transient failures.
///
/// Retries apply **only** to calls that are safe to repeat: `read_only` and
/// `natural` methods, and `keyed` methods that carry an idempotency key (the
/// SDK generates one unless disabled, and reuses the same key for every
/// attempt). They apply only to transient errors ([`ClientError::is_retryable`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetryPolicy {
    /// Total attempts including the first (1 disables retries).
    pub max_attempts: u32,
    /// Delay before the first retry.
    pub initial_backoff: Duration,
    /// Upper bound of any delay.
    pub max_backoff: Duration,
    /// Multiplier per attempt.
    pub multiplier: f64,
    /// Randomisation of delays.
    pub jitter: Jitter,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            initial_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_secs(5),
            multiplier: 2.0,
            jitter: Jitter::Equal,
        }
    }
}

impl RetryPolicy {
    /// A policy that never retries.
    #[must_use]
    pub fn none() -> Self {
        Self {
            max_attempts: 1,
            ..Self::default()
        }
    }

    pub(crate) fn backoff(&self) -> Backoff {
        Backoff {
            initial: self.initial_backoff,
            max: self.max_backoff,
            multiplier: self.multiplier,
            jitter: self.jitter,
        }
    }
}

/// Automatic reconnection after the connection is lost.
///
/// Reconnecting re-runs `client.hello` (resuming the client id) and
/// `auth.authenticate`, then subscriptions resume from their last delivered
/// sequence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReconnectPolicy {
    /// Reconnect at all. When false a lost connection closes the client.
    pub enabled: bool,
    /// Delay before the first reconnect attempt.
    pub initial_backoff: Duration,
    /// Upper bound of the delay.
    pub max_backoff: Duration,
    /// Multiplier per attempt.
    pub multiplier: f64,
    /// Randomisation of delays.
    pub jitter: Jitter,
    /// Give up (and close the client) after this many consecutive failed
    /// attempts. `None` retries forever.
    pub max_attempts: Option<u32>,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            initial_backoff: Duration::from_millis(200),
            max_backoff: Duration::from_secs(10),
            multiplier: 2.0,
            jitter: Jitter::Equal,
            max_attempts: None,
        }
    }
}

impl ReconnectPolicy {
    /// Never reconnect.
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }

    pub(crate) fn backoff(&self) -> Backoff {
        Backoff {
            initial: self.initial_backoff,
            max: self.max_backoff,
            multiplier: self.multiplier,
            jitter: self.jitter,
        }
    }
}

/// Produces correlation ids for requests that do not name one.
#[derive(Clone)]
pub struct CorrelationIdGenerator(Arc<dyn Fn() -> CorrelationId + Send + Sync>);

impl CorrelationIdGenerator {
    /// Wraps a generator function.
    pub fn new(generator: impl Fn() -> CorrelationId + Send + Sync + 'static) -> Self {
        Self(Arc::new(generator))
    }

    pub(crate) fn next(&self) -> CorrelationId {
        (self.0)()
    }
}

impl Default for CorrelationIdGenerator {
    /// UUIDv7-based ids.
    fn default() -> Self {
        Self::new(CorrelationId::generate)
    }
}

impl fmt::Debug for CorrelationIdGenerator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CorrelationIdGenerator")
    }
}

/// Everything [`Client::connect`](crate::Client::connect) needs.
///
/// Start from [`ConnectOptions::new`] and chain `with_*` methods.
#[derive(Clone)]
#[non_exhaustive]
pub struct ConnectOptions {
    /// Where to connect.
    pub endpoint: Endpoint,
    /// How to authenticate.
    pub auth: Auth,
    /// Identity announced in `client.hello`.
    pub client_info: ClientInfo,
    /// Capabilities this client declares (see `docs/api/protocol.md`). Handlers
    /// for server-initiated requests are only ever invoked when the matching
    /// capability (for example `interactive_approval`) is declared here *and*
    /// negotiated.
    pub capabilities: CapabilitySet,
    /// Server capabilities the connection cannot work without; the connect
    /// fails with a structured `unsupported_capability` error otherwise.
    pub required_server_capabilities: CapabilitySet,
    /// Protocol versions this client speaks.
    pub protocol: VersionRange,
    /// Default deadline of a request attempt.
    pub request_timeout: Duration,
    /// Deadline of establishing a connection (transport connect + hello + auth).
    pub connect_timeout: Duration,
    /// Reconnection behaviour.
    pub reconnect: ReconnectPolicy,
    /// Default retry behaviour.
    pub retry: RetryPolicy,
    /// Correlation id generator.
    pub correlation_ids: CorrelationIdGenerator,
    /// Generate an idempotency key for every `keyed` call that has none.
    pub auto_idempotency_keys: bool,
    /// Capacity of the outbound request queue. When full, callers wait
    /// (backpressure) until their request timeout.
    pub send_queue: usize,
    /// WebSocket tuning (keepalive, frame limits).
    pub websocket: WebSocketConfig,
    /// Handler for server-initiated requests.
    pub server_request_handler: Option<Arc<dyn ServerRequestHandler>>,
    /// Deadline of a server-initiated request handler. The protocol documents
    /// no client-side deadline (an unanswered approval simply stays pending and
    /// expires server-side); the SDK enforces this one so a stuck handler can
    /// never leak a task. On expiry the request is answered with a `cancelled`
    /// error, never an approval.
    pub server_request_timeout: Duration,
    /// Maximum concurrently running server-request handlers; extra requests
    /// are answered with an `unavailable` error.
    pub max_server_requests: usize,
    /// Default deadline of [`Client::close`](crate::Client::close).
    pub close_deadline: Duration,
}

impl fmt::Debug for ConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectOptions")
            .field("endpoint", &self.endpoint)
            .field("auth", &self.auth)
            .field("client_info", &self.client_info)
            .field("capabilities", &self.capabilities)
            .field("protocol", &self.protocol)
            .field("request_timeout", &self.request_timeout)
            .field("reconnect", &self.reconnect)
            .field("retry", &self.retry)
            .field(
                "has_server_request_handler",
                &self.server_request_handler.is_some(),
            )
            .finish_non_exhaustive()
    }
}

impl ConnectOptions {
    /// Options with defaults for `endpoint`: no auth, SDK client identity, no
    /// capabilities, protocol range [`VersionRange::current`], 30 s request
    /// timeout, reconnect and retry enabled.
    #[must_use]
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            auth: Auth::None,
            client_info: ClientInfo {
                client_type: ClientType::Sdk,
                name: Some("craft-client".to_owned()),
                version: env!("CARGO_PKG_VERSION").to_owned(),
            },
            capabilities: CapabilitySet::new(),
            required_server_capabilities: CapabilitySet::new(),
            protocol: VersionRange::current(),
            request_timeout: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(10),
            reconnect: ReconnectPolicy::default(),
            retry: RetryPolicy::default(),
            correlation_ids: CorrelationIdGenerator::default(),
            auto_idempotency_keys: true,
            send_queue: 256,
            websocket: WebSocketConfig::default(),
            server_request_handler: None,
            server_request_timeout: Duration::from_secs(300),
            max_server_requests: 16,
            close_deadline: Duration::from_secs(5),
        }
    }

    /// Sets the authentication method.
    #[must_use]
    pub fn with_auth(mut self, auth: Auth) -> Self {
        self.auth = auth;
        self
    }

    /// Sets the client identity.
    #[must_use]
    pub fn with_client_info(mut self, info: ClientInfo) -> Self {
        self.client_info = info;
        self
    }

    /// Declares capabilities.
    #[must_use]
    pub fn with_capabilities(mut self, capabilities: CapabilitySet) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Requires server capabilities.
    #[must_use]
    pub fn with_required_server_capabilities(mut self, capabilities: CapabilitySet) -> Self {
        self.required_server_capabilities = capabilities;
        self
    }

    /// Sets the supported protocol range.
    #[must_use]
    pub fn with_protocol(mut self, protocol: VersionRange) -> Self {
        self.protocol = protocol;
        self
    }

    /// Sets the default request timeout.
    #[must_use]
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Sets the connection establishment timeout.
    #[must_use]
    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Sets the reconnect policy.
    #[must_use]
    pub fn with_reconnect(mut self, policy: ReconnectPolicy) -> Self {
        self.reconnect = policy;
        self
    }

    /// Sets the default retry policy.
    #[must_use]
    pub fn with_retry(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// Sets the correlation id generator.
    #[must_use]
    pub fn with_correlation_ids(mut self, generator: CorrelationIdGenerator) -> Self {
        self.correlation_ids = generator;
        self
    }

    /// Enables or disables automatic idempotency keys for `keyed` methods.
    #[must_use]
    pub fn with_auto_idempotency_keys(mut self, enabled: bool) -> Self {
        self.auto_idempotency_keys = enabled;
        self
    }

    /// Sets the outbound queue capacity.
    #[must_use]
    pub fn with_send_queue(mut self, capacity: usize) -> Self {
        self.send_queue = capacity.max(1);
        self
    }

    /// Sets WebSocket tuning.
    #[must_use]
    pub fn with_websocket(mut self, config: WebSocketConfig) -> Self {
        self.websocket = config;
        self
    }

    /// Registers the handler for server-initiated requests.
    #[must_use]
    pub fn with_server_request_handler(mut self, handler: Arc<dyn ServerRequestHandler>) -> Self {
        self.server_request_handler = Some(handler);
        self
    }

    /// Sets the server-request handler deadline.
    #[must_use]
    pub fn with_server_request_timeout(mut self, timeout: Duration) -> Self {
        self.server_request_timeout = timeout;
        self
    }

    /// Sets the default close deadline.
    #[must_use]
    pub fn with_close_deadline(mut self, deadline: Duration) -> Self {
        self.close_deadline = deadline;
        self
    }
}

/// Per-request overrides: the request's `meta`, timeout and retry policy.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct CallOptions {
    /// Deadline for each attempt (default: the connection's `request_timeout`).
    pub timeout: Option<Duration>,
    /// Idempotency key (`meta.idempotency_key`). For `keyed` methods the SDK
    /// generates one when absent; the same key is used for every retry.
    pub idempotency_key: Option<IdempotencyKey>,
    /// Correlation id (`meta.correlation_id`); generated when absent.
    pub correlation_id: Option<CorrelationId>,
    /// Retry policy override.
    pub retry: Option<RetryPolicy>,
}

impl CallOptions {
    /// Default options.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the attempt timeout.
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Sets the idempotency key.
    #[must_use]
    pub fn idempotency_key(mut self, key: IdempotencyKey) -> Self {
        self.idempotency_key = Some(key);
        self
    }

    /// Sets the correlation id.
    #[must_use]
    pub fn correlation_id(mut self, id: CorrelationId) -> Self {
        self.correlation_id = Some(id);
        self
    }

    /// Overrides the retry policy.
    #[must_use]
    pub fn retry(mut self, policy: RetryPolicy) -> Self {
        self.retry = Some(policy);
        self
    }
}
