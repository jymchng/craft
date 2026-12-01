//! Scripted responses: [`ResponseSpec`], [`StreamStep`], [`TransportFailure`], [`SseEvent`].
//!
//! A [`ResponseSpec`] is pure data: what a mock should do when an expectation selects
//! it. It is executed by the transport (or HTTP server) with the helpers in
//! [`playback`](crate::common::playback).
//!
//! # Delays
//!
//! [`ResponseSpec::delayed`] delays the *response head* (status line and headers).
//! Delays inside a stream are [`StreamStep::Delay`]. All waits use
//! `tokio::time::sleep`, so tests can run under `tokio::time::pause()` and finish
//! instantly while still observing the scripted ordering.

use std::fmt;
use std::time::Duration;

use bytes::Bytes;
use craft_provider::{Headers, TimeoutPhase, TransportError};
use serde_json::Value;

/// A scripted transport-level failure.
///
/// Maps onto [`TransportError`] via [`to_transport_error`](Self::to_transport_error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportFailure {
    /// The connection was refused. Maps to [`TransportError::Connect`].
    ConnectionRefused,
    /// A timeout in the given phase. Maps to [`TransportError::Timeout`].
    /// [`TransportFailure::timeout`] is the common `Response` case.
    Timeout(TimeoutPhase),
    /// An I/O failure on an established connection (reset, truncated body). Maps to
    /// [`TransportError::Io`].
    Io(String),
    /// A TLS failure. Maps to [`TransportError::Tls`].
    Tls(String),
    /// The call was cancelled. Maps to [`TransportError::Cancelled`].
    Cancelled,
}

impl TransportFailure {
    /// A response-head timeout.
    #[must_use]
    pub fn timeout() -> Self {
        Self::Timeout(TimeoutPhase::Response)
    }

    /// An idle-body timeout.
    #[must_use]
    pub fn idle_timeout() -> Self {
        Self::Timeout(TimeoutPhase::Idle)
    }

    /// An I/O failure with a message.
    #[must_use]
    pub fn io(message: impl Into<String>) -> Self {
        Self::Io(message.into())
    }

    /// The equivalent [`TransportError`].
    #[must_use]
    pub fn to_transport_error(&self) -> TransportError {
        match self {
            Self::ConnectionRefused => TransportError::Connect("connection refused (mock)".into()),
            Self::Timeout(phase) => TransportError::Timeout(*phase),
            Self::Io(m) => TransportError::Io(m.clone()),
            Self::Tls(m) => TransportError::Tls(m.clone()),
            Self::Cancelled => TransportError::Cancelled,
        }
    }
}

impl From<TransportFailure> for TransportError {
    fn from(f: TransportFailure) -> Self {
        f.to_transport_error()
    }
}

impl fmt::Display for TransportFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConnectionRefused => f.write_str("connection refused"),
            Self::Timeout(p) => write!(f, "timeout ({p:?})"),
            Self::Io(m) => write!(f, "i/o error: {m}"),
            Self::Tls(m) => write!(f, "TLS error: {m}"),
            Self::Cancelled => f.write_str("cancelled"),
        }
    }
}

/// One step of a scripted streaming body.
///
/// Steps run in order. The stream ends when it reaches [`End`](Self::End), an
/// [`Error`](Self::Error), or runs out of steps (equivalent to `End`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamStep {
    /// Deliver these bytes as one body chunk.
    Chunk(Bytes),
    /// Stay silent for this long (virtual-time friendly). Consecutive delays add up to
    /// one silent period, which is what the request's idle timeout is measured against.
    Delay(Duration),
    /// Fail the body with a transport error; nothing is delivered afterwards.
    Error(TransportFailure),
    /// End the body cleanly. Later steps are ignored.
    End,
    /// Never deliver anything again: stay silent until the call is cancelled, the
    /// deadline or idle timeout elapses, or the body is dropped. Models a stalled
    /// connection.
    Hang,
}

impl StreamStep {
    /// A chunk from anything byte-like.
    #[must_use]
    pub fn chunk(bytes: impl Into<Bytes>) -> Self {
        Self::Chunk(bytes.into())
    }

    /// A delay in milliseconds.
    #[must_use]
    pub fn delay_ms(ms: u64) -> Self {
        Self::Delay(Duration::from_millis(ms))
    }

    /// Splits `data` into chunks of at most `size` bytes (at least 1).
    ///
    /// Useful for proving that a parser is insensitive to chunk boundaries.
    #[must_use]
    pub fn chunked(data: &[u8], size: usize) -> Vec<StreamStep> {
        data.chunks(size.max(1))
            .map(|c| Self::Chunk(Bytes::copy_from_slice(c)))
            .collect()
    }
}

/// A Server-Sent Event that renders to correct SSE framing.
///
/// Multi-line data is split into several `data:` lines; the event ends with a blank
/// line.
///
/// # Example
///
/// ```
/// use craft_provider_testing::common::SseEvent;
/// use serde_json::json;
///
/// assert_eq!(SseEvent::json(&json!({"a": 1})).render(), "data: {\"a\":1}\n\n");
/// assert_eq!(SseEvent::done().render(), "data: [DONE]\n\n");
/// assert_eq!(
///     SseEvent::data("hi").event("message_start").render(),
///     "event: message_start\ndata: hi\n\n"
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    event: Option<String>,
    id: Option<String>,
    retry: Option<u64>,
    data: String,
}

impl SseEvent {
    /// An event with the given `data` payload.
    #[must_use]
    pub fn data(data: impl Into<String>) -> Self {
        Self {
            event: None,
            id: None,
            retry: None,
            data: data.into(),
        }
    }

    /// An event whose data is the compact JSON serialisation of `value`.
    #[must_use]
    pub fn json(value: &Value) -> Self {
        Self::data(value.to_string())
    }

    /// The OpenAI-style terminal marker `data: [DONE]`.
    #[must_use]
    pub fn done() -> Self {
        Self::data("[DONE]")
    }

    /// Sets the `event:` field.
    #[must_use]
    pub fn event(mut self, name: impl Into<String>) -> Self {
        self.event = Some(name.into());
        self
    }

    /// Sets the `id:` field.
    #[must_use]
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Sets the `retry:` field (milliseconds).
    #[must_use]
    pub fn retry(mut self, ms: u64) -> Self {
        self.retry = Some(ms);
        self
    }

    /// Renders the wire form, ending with a blank line.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        // Field values must not contain line breaks: they would inject fields.
        let single = |s: &str| s.replace(['\r', '\n'], " ");
        if let Some(e) = &self.event {
            out.push_str("event: ");
            out.push_str(&single(e));
            out.push('\n');
        }
        if let Some(i) = &self.id {
            out.push_str("id: ");
            out.push_str(&single(i));
            out.push('\n');
        }
        if let Some(r) = self.retry {
            out.push_str(&format!("retry: {r}\n"));
        }
        for line in self.data.split('\n') {
            out.push_str("data: ");
            out.push_str(line.strip_suffix('\r').unwrap_or(line));
            out.push('\n');
        }
        out.push('\n');
        out
    }
}

impl From<&str> for SseEvent {
    fn from(s: &str) -> Self {
        Self::data(s)
    }
}

impl From<String> for SseEvent {
    fn from(s: String) -> Self {
        Self::data(s)
    }
}

impl From<Value> for SseEvent {
    fn from(v: Value) -> Self {
        Self::json(&v)
    }
}

/// The body of a scripted reply.
#[derive(Clone, PartialEq, Eq)]
pub enum ResponseBody {
    /// No body.
    Empty,
    /// A fully buffered body, delivered as a single chunk.
    Bytes(Bytes),
    /// A scripted stream.
    Stream(Vec<StreamStep>),
}

impl fmt::Debug for ResponseBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("Empty"),
            Self::Bytes(b) => write!(f, "Bytes({} bytes)", b.len()),
            Self::Stream(s) => write!(f, "Stream({} steps)", s.len()),
        }
    }
}

/// What a mock does with a request: reply, or fail at transport level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResponseKind {
    /// Reply with a status, headers and body.
    Reply {
        /// HTTP status.
        status: u16,
        /// Response headers.
        headers: Headers,
        /// Body.
        body: ResponseBody,
    },
    /// Fail the call before any response head arrives.
    Fail(TransportFailure),
}

/// A scripted response: [`ResponseKind`] plus an optional head delay.
///
/// # Example
///
/// ```
/// use std::time::Duration;
/// use craft_provider_testing::common::{ResponseSpec, SseEvent};
/// use serde_json::json;
///
/// let ok = ResponseSpec::json(200, json!({"ok": true}));
/// assert_eq!(ok.status(), Some(200));
///
/// let slow = ResponseSpec::text(200, "late").delayed(Duration::from_secs(2));
/// assert_eq!(slow.delay(), Duration::from_secs(2));
///
/// let sse = ResponseSpec::sse([SseEvent::data("a"), SseEvent::done()]);
/// assert_eq!(sse.headers().and_then(|h| h.get("content-type")), Some("text/event-stream"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseSpec {
    delay: Duration,
    kind: ResponseKind,
}

impl ResponseSpec {
    fn reply(status: u16, headers: Headers, body: ResponseBody) -> Self {
        Self {
            delay: Duration::ZERO,
            kind: ResponseKind::Reply {
                status,
                headers,
                body,
            },
        }
    }

    /// A JSON reply with `content-type: application/json`.
    #[must_use]
    pub fn json(status: u16, body: Value) -> Self {
        let bytes = Bytes::from(serde_json::to_vec(&body).unwrap_or_default());
        Self::reply(
            status,
            Headers::new().with("content-type", "application/json"),
            ResponseBody::Bytes(bytes),
        )
    }

    /// A UTF-8 text reply with `content-type: text/plain; charset=utf-8`.
    #[must_use]
    pub fn text(status: u16, body: impl Into<String>) -> Self {
        Self::reply(
            status,
            Headers::new().with("content-type", "text/plain; charset=utf-8"),
            ResponseBody::Bytes(Bytes::from(body.into())),
        )
    }

    /// A raw byte reply with no `content-type` (add one with
    /// [`with_content_type`](Self::with_content_type)).
    #[must_use]
    pub fn raw(status: u16, body: impl Into<Bytes>) -> Self {
        Self::reply(status, Headers::new(), ResponseBody::Bytes(body.into()))
    }

    /// A reply with no body.
    #[must_use]
    pub fn empty(status: u16) -> Self {
        Self::reply(status, Headers::new(), ResponseBody::Empty)
    }

    /// A `200` SSE reply, one body chunk per event, `content-type: text/event-stream`.
    #[must_use]
    pub fn sse<I, E>(events: I) -> Self
    where
        I: IntoIterator<Item = E>,
        E: Into<SseEvent>,
    {
        let steps = events
            .into_iter()
            .map(|e| StreamStep::Chunk(Bytes::from(e.into().render())))
            .collect();
        Self::stream(200, steps).with_content_type("text/event-stream")
    }

    /// A `200` SSE reply from an already framed body (for example a recorded `.sse`
    /// fixture), delivered in chunks of `chunk_size` bytes (clamped to at least 1).
    #[must_use]
    pub fn sse_body(body: impl AsRef<[u8]>, chunk_size: usize) -> Self {
        Self::stream(200, StreamStep::chunked(body.as_ref(), chunk_size))
            .with_content_type("text/event-stream")
    }

    /// A streaming reply scripted step by step. No `content-type` is set.
    #[must_use]
    pub fn stream(status: u16, steps: Vec<StreamStep>) -> Self {
        Self::reply(status, Headers::new(), ResponseBody::Stream(steps))
    }

    /// A transport failure instead of a response.
    #[must_use]
    pub fn error(failure: TransportFailure) -> Self {
        Self {
            delay: Duration::ZERO,
            kind: ResponseKind::Fail(failure),
        }
    }

    /// Delays the response head (or the failure) by `delay`.
    #[must_use]
    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Sets (replaces) a response header. No effect on failures.
    #[must_use]
    pub fn with_header(mut self, name: &str, value: impl Into<String>) -> Self {
        if let ResponseKind::Reply { headers, .. } = &mut self.kind {
            headers.insert(name, value);
        }
        self
    }

    /// Sets the `content-type` header. No effect on failures.
    #[must_use]
    pub fn with_content_type(self, content_type: impl Into<String>) -> Self {
        self.with_header("content-type", content_type)
    }

    /// Changes the status. No effect on failures.
    #[must_use]
    pub fn with_status(mut self, new_status: u16) -> Self {
        if let ResponseKind::Reply { status, .. } = &mut self.kind {
            *status = new_status;
        }
        self
    }

    /// The head delay.
    #[must_use]
    pub fn delay(&self) -> Duration {
        self.delay
    }

    /// What the response does.
    #[must_use]
    pub fn kind(&self) -> &ResponseKind {
        &self.kind
    }

    /// The status of a reply, `None` for a failure.
    #[must_use]
    pub fn status(&self) -> Option<u16> {
        match &self.kind {
            ResponseKind::Reply { status, .. } => Some(*status),
            ResponseKind::Fail(_) => None,
        }
    }

    /// The headers of a reply, `None` for a failure.
    #[must_use]
    pub fn headers(&self) -> Option<&Headers> {
        match &self.kind {
            ResponseKind::Reply { headers, .. } => Some(headers),
            ResponseKind::Fail(_) => None,
        }
    }

    /// The body of a reply, `None` for a failure.
    #[must_use]
    pub fn body(&self) -> Option<&ResponseBody> {
        match &self.kind {
            ResponseKind::Reply { body, .. } => Some(body),
            ResponseKind::Fail(_) => None,
        }
    }

    /// The failure, `None` for a reply.
    #[must_use]
    pub fn failure(&self) -> Option<&TransportFailure> {
        match &self.kind {
            ResponseKind::Fail(f) => Some(f),
            ResponseKind::Reply { .. } => None,
        }
    }
}
