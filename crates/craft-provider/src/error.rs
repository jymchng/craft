//! Error types.
//!
//! [`ProviderError`] is what the [`Provider`](crate::Provider) trait returns and what
//! the runtime classifies. [`TransportError`] is what the
//! [`HttpTransport`](crate::HttpTransport) seam returns. The two are deliberately
//! distinct: a transport error says "the bytes did not arrive" and has no notion of
//! provider semantics; a provider error is the adapter's interpretation (HTTP 429
//! body, malformed JSON, ...). `From<TransportError> for ProviderError` performs the
//! mapping.
//!
//! # Sanitisation
//!
//! `Display` and `Debug` of these errors never contain request headers, request
//! bodies, response bodies or credentials. A [`ProviderError`] carries at most a short
//! message extracted from the provider's structured error body (truncated, control
//! characters removed, optionally scrubbed by a [`Redactor`]). For authentication and
//! authorisation failures even that message is withheld from `Display` (providers
//! sometimes echo key fragments); it remains available via
//! [`ProviderError::detail`].

use std::fmt;
use std::time::Duration;

use craft_observability::Redactor;
use serde::{Deserialize, Serialize};

/// Longest provider message retained, in characters.
pub const MAX_MESSAGE_CHARS: usize = 240;

/// Classification of a provider failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProviderErrorKind {
    /// Credentials missing, invalid or expired (HTTP 401).
    Authentication,
    /// Credentials valid but not permitted, or the account is out of quota (HTTP 403).
    Authorization,
    /// The request is malformed or unacceptable (HTTP 400/422 and similar).
    InvalidRequest,
    /// Throttled (HTTP 429). Carries the server's suggested wait, if any.
    RateLimited {
        /// Suggested wait before retrying.
        retry_after: Option<Duration>,
    },
    /// The prompt does not fit in the model's context window.
    ContextLengthExceeded,
    /// The model does not exist or is not accessible.
    ModelNotFound,
    /// The provider failed (HTTP 5xx, including 529 overloaded).
    Server {
        /// HTTP status (or the equivalent for in-stream errors).
        status: u16,
    },
    /// Connection could not be established or was reset.
    Network,
    /// A connect, response or idle timeout, or the call deadline, elapsed.
    Timeout,
    /// The response could not be parsed into the expected shape.
    ResponseParse,
    /// A stream ended before its terminal event.
    StreamInterrupted,
    /// The call was cancelled by the caller.
    Cancelled,
    /// The request needs a capability the provider/model lacks.
    Unsupported {
        /// Capability name, for example `"tool_calling"`.
        capability: String,
    },
    /// The provider is mis-configured (bad base URL, missing credential, ...).
    Configuration,
    /// The provider is temporarily not accepting calls (circuit open, nothing
    /// registered). Never produced by adapters; produced by the router.
    Unavailable {
        /// Suggested wait before trying again.
        retry_after: Option<Duration>,
    },
}

impl ProviderErrorKind {
    /// Stable machine-readable name, suitable for metrics labels.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::Authentication => "authentication",
            Self::Authorization => "authorization",
            Self::InvalidRequest => "invalid_request",
            Self::RateLimited { .. } => "rate_limited",
            Self::ContextLengthExceeded => "context_length_exceeded",
            Self::ModelNotFound => "model_not_found",
            Self::Server { .. } => "server",
            Self::Network => "network",
            Self::Timeout => "timeout",
            Self::ResponseParse => "response_parse",
            Self::StreamInterrupted => "stream_interrupted",
            Self::Cancelled => "cancelled",
            Self::Unsupported { .. } => "unsupported",
            Self::Configuration => "configuration",
            Self::Unavailable { .. } => "unavailable",
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Authentication => "authentication failed".into(),
            Self::Authorization => "not authorized".into(),
            Self::InvalidRequest => "invalid request".into(),
            Self::RateLimited {
                retry_after: Some(d),
            } => {
                format!("rate limited (retry after {}ms)", d.as_millis())
            }
            Self::RateLimited { retry_after: None } => "rate limited".into(),
            Self::ContextLengthExceeded => "context length exceeded".into(),
            Self::ModelNotFound => "model not found".into(),
            Self::Server { status } => format!("provider server error ({status})"),
            Self::Network => "network error".into(),
            Self::Timeout => "timed out".into(),
            Self::ResponseParse => "could not parse provider response".into(),
            Self::StreamInterrupted => "stream interrupted".into(),
            Self::Cancelled => "cancelled".into(),
            Self::Unsupported { capability } => format!("unsupported capability: {capability}"),
            Self::Configuration => "provider configuration error".into(),
            Self::Unavailable { .. } => "provider unavailable".into(),
        }
    }

    /// Whether the free-form message may be shown in `Display`.
    fn message_is_displayable(&self) -> bool {
        !matches!(self, Self::Authentication | Self::Authorization)
    }
}

/// A failure reported by a provider adapter or the router.
///
/// Cloneable and serialisable so it can travel inside a recorded
/// [`StreamEvent::Error`](crate::StreamEvent::Error).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{}", self.render())]
pub struct ProviderError {
    kind: ProviderErrorKind,
    message: String,
    status: Option<u16>,
    request_id: Option<String>,
    provider: Option<String>,
}

impl fmt::Debug for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Debug deliberately mirrors the sanitised fields only.
        f.debug_struct("ProviderError")
            .field("kind", &self.kind)
            .field("status", &self.status)
            .field("request_id", &self.request_id)
            .field("provider", &self.provider)
            .field(
                "message",
                &if self.kind.message_is_displayable() {
                    self.message.as_str()
                } else {
                    "<withheld; see detail()>"
                },
            )
            .finish()
    }
}

/// Cleans a provider-supplied message: strips control characters, collapses
/// whitespace runs and truncates.
fn clean_message(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_MESSAGE_CHARS * 4));
    let mut last_space = false;
    let mut count = 0usize;
    for c in raw.chars() {
        let c = if c.is_whitespace() { ' ' } else { c };
        if c.is_control() {
            continue;
        }
        if c == ' ' {
            if last_space || out.is_empty() {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        if count >= MAX_MESSAGE_CHARS {
            out.push('…');
            break;
        }
        out.push(c);
        count += 1;
    }
    out.trim_end().to_owned()
}

impl ProviderError {
    /// Creates an error. `message` is cleaned and truncated.
    #[must_use]
    pub fn new(kind: ProviderErrorKind, message: impl AsRef<str>) -> Self {
        Self {
            kind,
            message: clean_message(message.as_ref()),
            status: None,
            request_id: None,
            provider: None,
        }
    }

    /// Authentication failure.
    #[must_use]
    pub fn authentication(message: impl AsRef<str>) -> Self {
        Self::new(ProviderErrorKind::Authentication, message)
    }

    /// Authorisation failure.
    #[must_use]
    pub fn authorization(message: impl AsRef<str>) -> Self {
        Self::new(ProviderErrorKind::Authorization, message)
    }

    /// Invalid request.
    #[must_use]
    pub fn invalid_request(message: impl AsRef<str>) -> Self {
        Self::new(ProviderErrorKind::InvalidRequest, message)
    }

    /// Rate limited.
    #[must_use]
    pub fn rate_limited(retry_after: Option<Duration>, message: impl AsRef<str>) -> Self {
        Self::new(ProviderErrorKind::RateLimited { retry_after }, message)
    }

    /// Context window exceeded.
    #[must_use]
    pub fn context_length_exceeded(message: impl AsRef<str>) -> Self {
        Self::new(ProviderErrorKind::ContextLengthExceeded, message)
    }

    /// Model not found.
    #[must_use]
    pub fn model_not_found(message: impl AsRef<str>) -> Self {
        Self::new(ProviderErrorKind::ModelNotFound, message)
    }

    /// Server failure with the given status.
    #[must_use]
    pub fn server(status: u16, message: impl AsRef<str>) -> Self {
        let mut e = Self::new(ProviderErrorKind::Server { status }, message);
        e.status = Some(status);
        e
    }

    /// Network failure.
    #[must_use]
    pub fn network(message: impl AsRef<str>) -> Self {
        Self::new(ProviderErrorKind::Network, message)
    }

    /// Timeout.
    #[must_use]
    pub fn timeout(message: impl AsRef<str>) -> Self {
        Self::new(ProviderErrorKind::Timeout, message)
    }

    /// Unparseable response.
    #[must_use]
    pub fn response_parse(message: impl AsRef<str>) -> Self {
        Self::new(ProviderErrorKind::ResponseParse, message)
    }

    /// A parse error derived from a `serde_json` error without echoing any of the
    /// offending data.
    #[must_use]
    pub fn from_json_error(what: &str, e: &serde_json::Error) -> Self {
        use serde_json::error::Category;
        let class = match e.classify() {
            Category::Io => "i/o error",
            Category::Syntax => "invalid JSON syntax",
            Category::Data => "unexpected JSON shape",
            Category::Eof => "unexpected end of JSON",
        };
        Self::response_parse(format!(
            "{what}: {class} at line {} column {}",
            e.line(),
            e.column()
        ))
    }

    /// Stream ended early.
    #[must_use]
    pub fn stream_interrupted(message: impl AsRef<str>) -> Self {
        Self::new(ProviderErrorKind::StreamInterrupted, message)
    }

    /// Cancelled by the caller.
    #[must_use]
    pub fn cancelled() -> Self {
        Self::new(ProviderErrorKind::Cancelled, "")
    }

    /// Unsupported capability.
    #[must_use]
    pub fn unsupported(capability: impl Into<String>, message: impl AsRef<str>) -> Self {
        Self::new(
            ProviderErrorKind::Unsupported {
                capability: capability.into(),
            },
            message,
        )
    }

    /// Configuration problem.
    #[must_use]
    pub fn configuration(message: impl AsRef<str>) -> Self {
        Self::new(ProviderErrorKind::Configuration, message)
    }

    /// Provider temporarily unavailable.
    #[must_use]
    pub fn unavailable(retry_after: Option<Duration>, message: impl AsRef<str>) -> Self {
        Self::new(ProviderErrorKind::Unavailable { retry_after }, message)
    }

    /// Records the HTTP status.
    #[must_use]
    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    /// Records the provider's request id (for support tickets and traces).
    #[must_use]
    pub fn with_request_id(mut self, id: impl Into<String>) -> Self {
        let id: String = id.into();
        self.request_id = Some(clean_message(&id));
        self
    }

    /// Sets the server-suggested wait on a `RateLimited` error (no effect on other kinds).
    #[must_use]
    pub fn with_retry_after(mut self, after: Duration) -> Self {
        if let ProviderErrorKind::RateLimited { retry_after } = &mut self.kind {
            *retry_after = Some(after);
        }
        self
    }

    /// Records the provider that produced the error. Keeps an earlier value.
    #[must_use]
    pub fn with_provider(mut self, provider: impl Into<String>) -> Self {
        if self.provider.is_none() {
            self.provider = Some(provider.into());
        }
        self
    }

    /// Scrubs the message with `redactor` (literal secrets and token formats).
    #[must_use]
    pub fn redacted(mut self, redactor: &Redactor) -> Self {
        self.message = redactor.redact_str(&self.message).into_owned();
        self
    }

    /// The classification.
    #[must_use]
    pub fn kind(&self) -> &ProviderErrorKind {
        &self.kind
    }

    /// The sanitised provider message, including for auth failures (where
    /// `Display` withholds it). Never log it at info level for auth errors.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.message
    }

    /// HTTP status, when the error came from an HTTP response.
    #[must_use]
    pub fn status(&self) -> Option<u16> {
        self.status
    }

    /// Provider request id, when known.
    #[must_use]
    pub fn request_id(&self) -> Option<&str> {
        self.request_id.as_deref()
    }

    /// Name of the provider that produced the error, when recorded.
    #[must_use]
    pub fn provider(&self) -> Option<&str> {
        self.provider.as_deref()
    }

    /// The server-suggested wait, for rate limits and unavailability.
    #[must_use]
    pub fn retry_after(&self) -> Option<Duration> {
        match &self.kind {
            ProviderErrorKind::RateLimited { retry_after }
            | ProviderErrorKind::Unavailable { retry_after } => *retry_after,
            _ => None,
        }
    }

    /// Whether repeating the same call may succeed. Rate limits, 5xx, network
    /// failures, timeouts and interrupted streams are retryable; everything else
    /// (including `Unavailable`, which means "use another provider or wait") is not.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(
            self.kind,
            ProviderErrorKind::RateLimited { .. }
                | ProviderErrorKind::Server { .. }
                | ProviderErrorKind::Network
                | ProviderErrorKind::Timeout
                | ProviderErrorKind::StreamInterrupted
        )
    }

    /// Whether this is a cancellation.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        matches!(self.kind, ProviderErrorKind::Cancelled)
    }

    fn render(&self) -> String {
        let mut s = self.kind.describe();
        if let Some(st) = self.status
            && !matches!(self.kind, ProviderErrorKind::Server { .. })
        {
            s.push_str(&format!(" (HTTP {st})"));
        }
        if !self.message.is_empty() && self.kind.message_is_displayable() {
            s.push_str(": ");
            s.push_str(&self.message);
        }
        if let Some(p) = &self.provider {
            s.push_str(&format!(" [provider={p}]"));
        }
        if let Some(id) = &self.request_id {
            s.push_str(&format!(" [request_id={id}]"));
        }
        s
    }
}

/// Result alias for provider operations.
pub type ProviderResult<T> = Result<T, ProviderError>;

/// Which phase a timeout occurred in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeoutPhase {
    /// Establishing the TCP/TLS connection.
    Connect,
    /// Waiting for the response head.
    Response,
    /// Waiting for the next body chunk.
    Idle,
    /// The caller's overall deadline.
    Deadline,
}

/// Failure of the HTTP transport itself.
///
/// Messages never contain URLs with query strings, headers or bodies.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    /// Could not connect (DNS, refused, unreachable).
    #[error("connection failed: {0}")]
    Connect(String),
    /// A timeout elapsed.
    #[error("timed out ({0:?})")]
    Timeout(TimeoutPhase),
    /// TLS handshake or certificate failure.
    #[error("TLS error: {0}")]
    Tls(String),
    /// I/O failure on an established connection, including truncated bodies.
    #[error("i/o error: {0}")]
    Io(String),
    /// The call was cancelled.
    #[error("cancelled")]
    Cancelled,
    /// A body exceeded the permitted size.
    #[error("body exceeded the {limit} byte limit")]
    BodyTooLarge {
        /// The limit that was exceeded.
        limit: usize,
    },
    /// The request could not be built (bad URL, bad header, unserialisable body).
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// Anything else.
    #[error("transport error: {0}")]
    Other(String),
}

impl From<TransportError> for ProviderError {
    fn from(e: TransportError) -> Self {
        match e {
            TransportError::Connect(m) | TransportError::Tls(m) | TransportError::Io(m) => {
                ProviderError::network(m)
            }
            TransportError::Timeout(p) => ProviderError::timeout(format!("{p:?} timeout")),
            TransportError::Cancelled => ProviderError::cancelled(),
            TransportError::BodyTooLarge { limit } => ProviderError::response_parse(format!(
                "response body exceeded the {limit} byte limit"
            )),
            TransportError::InvalidRequest(m) => ProviderError::configuration(m),
            TransportError::Other(m) => ProviderError::network(m),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryability() {
        assert!(ProviderError::rate_limited(None, "").is_retryable());
        assert!(ProviderError::server(503, "").is_retryable());
        assert!(ProviderError::network("x").is_retryable());
        assert!(ProviderError::timeout("x").is_retryable());
        assert!(ProviderError::stream_interrupted("x").is_retryable());
        for e in [
            ProviderError::authentication("x"),
            ProviderError::authorization("x"),
            ProviderError::invalid_request("x"),
            ProviderError::context_length_exceeded("x"),
            ProviderError::model_not_found("x"),
            ProviderError::response_parse("x"),
            ProviderError::cancelled(),
            ProviderError::unsupported("tools", "x"),
            ProviderError::configuration("x"),
            ProviderError::unavailable(None, "x"),
        ] {
            assert!(!e.is_retryable(), "{e}");
        }
    }

    #[test]
    fn retry_after_exposed() {
        let e = ProviderError::rate_limited(Some(Duration::from_secs(7)), "slow down");
        assert_eq!(e.retry_after(), Some(Duration::from_secs(7)));
        assert_eq!(ProviderError::network("x").retry_after(), None);
    }

    #[test]
    fn auth_message_is_withheld_from_display() {
        let e = ProviderError::authentication("bad key fragment abc***xyz").with_status(401);
        let shown = e.to_string();
        assert!(!shown.contains("abc***xyz"));
        assert!(shown.contains("401"));
        assert_eq!(e.detail(), "bad key fragment abc***xyz");
    }

    #[test]
    fn message_is_cleaned_and_truncated() {
        let long = "x".repeat(1000);
        let e = ProviderError::invalid_request(format!("a\n\tb\u{7}{long}"));
        assert!(e.detail().starts_with("a b"));
        assert!(e.detail().chars().count() <= MAX_MESSAGE_CHARS + 1);
    }

    #[test]
    fn redaction_applies() {
        let r = Redactor::new().unwrap();
        r.register_secret("literal-test-secret-value");
        let e = ProviderError::invalid_request("echo literal-test-secret-value here").redacted(&r);
        assert!(!e.to_string().contains("literal-test-secret-value"));
    }

    #[test]
    fn json_error_summary_does_not_echo_data() {
        let err = serde_json::from_str::<u32>("\"super-secret-token\"").unwrap_err();
        let e = ProviderError::from_json_error("response", &err);
        assert!(!e.to_string().contains("super-secret-token"));
    }

    #[test]
    fn serde_roundtrip() {
        let e = ProviderError::rate_limited(Some(Duration::from_secs(2)), "x")
            .with_status(429)
            .with_request_id("req_1");
        let j = serde_json::to_string(&e).unwrap();
        assert_eq!(serde_json::from_str::<ProviderError>(&j).unwrap(), e);
    }

    #[test]
    fn transport_error_mapping() {
        assert!(matches!(
            ProviderError::from(TransportError::Cancelled).kind(),
            ProviderErrorKind::Cancelled
        ));
        assert!(matches!(
            ProviderError::from(TransportError::Timeout(TimeoutPhase::Idle)).kind(),
            ProviderErrorKind::Timeout
        ));
        assert!(matches!(
            ProviderError::from(TransportError::Connect("x".into())).kind(),
            ProviderErrorKind::Network
        ));
    }
}
