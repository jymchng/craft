//! The cassette data model and its on-disk format.
//!
//! A [`Cassette`] is an ordered list of HTTP [`Exchange`]s plus metadata. It is pure
//! data: everything in it has already been sanitised by the recorder (see
//! [`sanitize`](super::sanitize)), so a cassette can be committed.
//!
//! # Disk format (version 1)
//!
//! Pretty-printed JSON with sorted object keys and a trailing newline, so re-recording
//! produces reviewable diffs:
//!
//! ```json
//! {
//!   "format_version": 1,
//!   "meta": { "scenario": "text_complete", "provider": "anthropic", "model": "m",
//!             "endpoint_kind": "local-proxy", "origin": "live",
//!             "recorded_at": "2026-12-01T12:00:00Z" },
//!   "exchanges": [ {
//!     "request":  { "method": "POST", "path": "/v1/messages",
//!                   "headers": { "x-api-key": "[REDACTED]" },
//!                   "body": { "kind": "json", "json": { "model": "m" } } },
//!     "response": { "kind": "http", "status": 200,
//!                   "headers": { "content-type": "application/json" },
//!                   "body": { "kind": "json", "json": { "type": "message" } } },
//!     "meta": { "head_ms": 12, "total_ms": 12, "body_bytes": 18 }
//!   } ]
//! }
//! ```
//!
//! A streamed body is `{"kind": "chunks", "chunks": [{"text": "..", "delay_ms": 3}],
//! "end": "clean"}`: one entry per body chunk exactly as the transport delivered it
//! (boundaries preserved), `delay_ms` being the silence before the chunk. A chunk that
//! is not valid UTF-8 on its own (a multi-byte character cut by a chunk boundary) is
//! stored as `{"base64": ".."}`. A call that failed before any response is
//! `{"kind": "transport_error", "error": "timeout_response"}`.
//!
//! The loader rejects any `format_version` it does not know
//! ([`CassetteError::UnsupportedVersion`]) instead of guessing.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use craft_provider::{TimeoutPhase, TransportError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::common::TransportFailure;

/// The cassette format this crate reads and writes.
pub const CASSETTE_FORMAT_VERSION: u32 = 1;

/// Host that replaces the recorded endpoint's host: cassettes never name the machine
/// they were recorded against. `.invalid` is reserved (RFC 2606) and never resolves.
pub const PLACEHOLDER_HOST: &str = "recorded.invalid";

/// Why a cassette could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum CassetteError {
    /// Reading or writing the file failed.
    #[error("cassette i/o failed for {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// The cause.
        #[source]
        source: std::io::Error,
    },
    /// The file is not valid JSON or does not have the cassette shape.
    #[error("cassette is malformed: {0}")]
    Malformed(String),
    /// The file was written by a format this crate does not know.
    #[error("unsupported cassette format_version {found} (this build reads {supported})")]
    UnsupportedVersion {
        /// The version in the file (`0` when missing or not a number).
        found: u64,
        /// The version this build reads.
        supported: u32,
    },
    /// The cassette parsed but breaks an invariant (for example a chunk with neither
    /// `text` nor `base64`).
    #[error("cassette is invalid: {0}")]
    Invalid(String),
}

/// Whether a cassette holds real traffic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// Recorded from a live endpoint by [`RecordingTransport`](super::RecordingTransport).
    Live,
    /// Written by hand or generated from an emulation. Never passed off as a recording.
    Synthetic,
}

/// Cassette metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CassetteMeta {
    /// Scenario name (also the file stem).
    pub scenario: String,
    /// Provider dialect: `anthropic` or `openai`.
    pub provider: String,
    /// Model id requested.
    pub model: String,
    /// What kind of endpoint answered, for example `local-proxy`.
    pub endpoint_kind: String,
    /// Live recording or synthetic.
    pub origin: Origin,
    /// RFC 3339 UTC timestamp of the recording.
    pub recorded_at: String,
    /// Git revision of craft at recording time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub craft_git_rev: Option<String>,
    /// Free-form notes (deviations observed, what the scenario demonstrates).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
}

impl CassetteMeta {
    /// Metadata of a live recording made now.
    #[must_use]
    pub fn live(scenario: impl Into<String>, provider: impl Into<String>, model: &str) -> Self {
        Self {
            scenario: scenario.into(),
            provider: provider.into(),
            model: model.to_owned(),
            endpoint_kind: "local-proxy".to_owned(),
            origin: Origin::Live,
            recorded_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            craft_git_rev: None,
            notes: String::new(),
        }
    }

    /// Metadata of a hand-written or generated cassette.
    #[must_use]
    pub fn synthetic(
        scenario: impl Into<String>,
        provider: impl Into<String>,
        model: &str,
    ) -> Self {
        Self {
            endpoint_kind: "emulated".to_owned(),
            origin: Origin::Synthetic,
            ..Self::live(scenario, provider, model)
        }
    }

    /// Sets the endpoint kind.
    #[must_use]
    pub fn endpoint_kind(mut self, kind: impl Into<String>) -> Self {
        self.endpoint_kind = kind.into();
        self
    }

    /// Sets the git revision.
    #[must_use]
    pub fn git_rev(mut self, rev: Option<String>) -> Self {
        self.craft_git_rev = rev;
        self
    }

    /// Sets the notes.
    #[must_use]
    pub fn notes(mut self, notes: impl Into<String>) -> Self {
        self.notes = notes.into();
        self
    }
}

/// A recorded request body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecordedRequestBody {
    /// No body.
    Empty,
    /// A JSON document.
    Json {
        /// The document.
        json: Value,
    },
    /// Non-JSON text.
    Text {
        /// The text.
        text: String,
    },
    /// Bytes that are not UTF-8, base64 encoded.
    Base64 {
        /// Standard, padded base64.
        base64: String,
    },
}

impl RecordedRequestBody {
    /// The JSON document, if the body is one.
    #[must_use]
    pub fn json(&self) -> Option<&Value> {
        match self {
            Self::Json { json } => Some(json),
            _ => None,
        }
    }
}

/// A recorded, sanitised request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordedHttpRequest {
    /// Upper-case method.
    pub method: String,
    /// URL path. The host is not stored; see [`PLACEHOLDER_HOST`].
    pub path: String,
    /// Query pairs in order; values of sensitive names are `[REDACTED]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub query: Vec<(String, String)>,
    /// Lower-case header names. Credential values are `[REDACTED]`.
    pub headers: BTreeMap<String, String>,
    /// Body.
    pub body: RecordedRequestBody,
}

impl RecordedHttpRequest {
    /// The URL with the placeholder host, for diagnostics and replay.
    #[must_use]
    pub fn placeholder_url(&self) -> String {
        let mut url = format!("http://{PLACEHOLDER_HOST}{}", self.path);
        for (i, (k, v)) in self.query.iter().enumerate() {
            url.push(if i == 0 { '?' } else { '&' });
            url.push_str(k);
            url.push('=');
            url.push_str(v);
        }
        url
    }

    /// Whether the JSON body asks for a streamed response (`"stream": true`).
    #[must_use]
    pub fn wants_stream(&self) -> bool {
        self.body
            .json()
            .and_then(|b| b.get("stream"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
}

/// One body chunk as delivered by the transport.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    /// The chunk as text, when it is valid UTF-8.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The chunk as standard base64, when it is not valid UTF-8 on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base64: Option<String>,
    /// Silence before this chunk, in milliseconds.
    #[serde(default)]
    pub delay_ms: u64,
}

impl Chunk {
    /// A chunk from raw bytes: text when valid UTF-8, base64 otherwise.
    #[must_use]
    pub fn from_bytes(bytes: &[u8], delay_ms: u64) -> Self {
        match std::str::from_utf8(bytes) {
            Ok(s) => Self {
                text: Some(s.to_owned()),
                base64: None,
                delay_ms,
            },
            Err(_) => Self {
                text: None,
                base64: Some(BASE64.encode(bytes)),
                delay_ms,
            },
        }
    }

    /// The chunk's bytes.
    ///
    /// # Errors
    /// [`CassetteError::Invalid`] when the chunk has neither or both encodings, or the
    /// base64 does not decode.
    pub fn bytes(&self) -> Result<Bytes, CassetteError> {
        match (&self.text, &self.base64) {
            (Some(t), None) => Ok(Bytes::from(t.clone())),
            (None, Some(b)) => BASE64
                .decode(b)
                .map(Bytes::from)
                .map_err(|_| CassetteError::Invalid("chunk base64 does not decode".into())),
            _ => Err(CassetteError::Invalid(
                "a chunk needs exactly one of `text` and `base64`".into(),
            )),
        }
    }
}

/// A transport-level failure, by kind only. Messages are not recorded: they can name
/// hosts and ports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportErrorKind {
    /// Connection could not be established.
    Connect,
    /// Connect timeout.
    TimeoutConnect,
    /// No response head within the request timeout.
    TimeoutResponse,
    /// Silence between body chunks exceeded the idle timeout.
    TimeoutIdle,
    /// The call deadline elapsed.
    TimeoutDeadline,
    /// TLS failure.
    Tls,
    /// I/O failure on an established connection.
    Io,
    /// The caller cancelled.
    Cancelled,
    /// The body exceeded the caller's limit.
    BodyTooLarge,
    /// The request could not be built.
    InvalidRequest,
    /// Anything else.
    Other,
}

impl TransportErrorKind {
    /// Classifies a [`TransportError`].
    #[must_use]
    pub fn of(error: &TransportError) -> Self {
        match error {
            TransportError::Connect(_) => Self::Connect,
            TransportError::Timeout(TimeoutPhase::Connect) => Self::TimeoutConnect,
            TransportError::Timeout(TimeoutPhase::Response) => Self::TimeoutResponse,
            TransportError::Timeout(TimeoutPhase::Idle) => Self::TimeoutIdle,
            TransportError::Timeout(TimeoutPhase::Deadline) => Self::TimeoutDeadline,
            TransportError::Tls(_) => Self::Tls,
            TransportError::Io(_) => Self::Io,
            TransportError::Cancelled => Self::Cancelled,
            TransportError::BodyTooLarge { .. } => Self::BodyTooLarge,
            TransportError::InvalidRequest(_) => Self::InvalidRequest,
            TransportError::Other(_) => Self::Other,
        }
    }

    /// The scripted failure that replays this kind. Kinds a mock cannot express
    /// (`BodyTooLarge`, `InvalidRequest`, `Other`) replay as an I/O failure.
    #[must_use]
    pub fn to_failure(self) -> TransportFailure {
        match self {
            Self::Connect => TransportFailure::ConnectionRefused,
            Self::TimeoutConnect => TransportFailure::Timeout(TimeoutPhase::Connect),
            Self::TimeoutResponse => TransportFailure::Timeout(TimeoutPhase::Response),
            Self::TimeoutIdle => TransportFailure::Timeout(TimeoutPhase::Idle),
            Self::TimeoutDeadline => TransportFailure::Timeout(TimeoutPhase::Deadline),
            Self::Tls => TransportFailure::Tls("recorded TLS failure".into()),
            Self::Cancelled => TransportFailure::Cancelled,
            Self::Io | Self::BodyTooLarge | Self::InvalidRequest | Self::Other => {
                TransportFailure::Io("recorded transport failure".into())
            }
        }
    }
}

/// How a streamed body ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamEnd {
    /// The server closed the body cleanly.
    #[default]
    Clean,
    /// The body failed with a transport error after the recorded chunks.
    Error(TransportErrorKind),
    /// The consumer dropped the body before the server closed it. The recording holds
    /// everything the consumer read.
    ///
    /// This is **not** by itself a sign of cancellation. The adapters read a stream to
    /// its end after the protocol's terminal event (`message_stop`, `[DONE]`) within a
    /// small budget, so a successful stream normally ends `Clean`; it is `Dropped` with
    /// a complete event sequence when the server kept the body open past that budget,
    /// and in cassettes recorded before the adapters drained their bodies. A cancelled
    /// call is `Dropped` with a body that lacks the terminal event.
    Dropped,
}

/// A recorded response body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecordedBody {
    /// No body bytes.
    Empty,
    /// A complete JSON document (re-serialised on replay; byte layout is not kept).
    Json {
        /// The document.
        json: Value,
    },
    /// Complete non-JSON text.
    Text {
        /// The text.
        text: String,
    },
    /// A body kept chunk by chunk: streams (SSE), binary bodies and every body that did
    /// not end cleanly.
    Chunks {
        /// The chunks in order.
        chunks: Vec<Chunk>,
        /// How the body ended.
        #[serde(default)]
        end: StreamEnd,
    },
}

impl RecordedBody {
    /// All body bytes concatenated.
    ///
    /// # Errors
    /// [`CassetteError::Invalid`] for a malformed chunk.
    pub fn concat(&self) -> Result<Bytes, CassetteError> {
        match self {
            Self::Empty => Ok(Bytes::new()),
            Self::Json { json } => Ok(Bytes::from(json.to_string())),
            Self::Text { text } => Ok(Bytes::from(text.clone())),
            Self::Chunks { chunks, .. } => {
                let mut out = Vec::new();
                for c in chunks {
                    out.extend_from_slice(&c.bytes()?);
                }
                Ok(Bytes::from(out))
            }
        }
    }

    /// How the body ended (`Clean` for buffered bodies).
    #[must_use]
    pub fn end(&self) -> StreamEnd {
        match self {
            Self::Chunks { end, .. } => *end,
            _ => StreamEnd::Clean,
        }
    }
}

/// A recorded response, or the transport failure that happened instead.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecordedResponse {
    /// A response head arrived.
    Http {
        /// Status code.
        status: u16,
        /// Allow-listed headers; request ids are stable placeholders.
        headers: BTreeMap<String, String>,
        /// Body.
        body: RecordedBody,
    },
    /// The call failed before any response head.
    TransportError {
        /// What kind of failure.
        error: TransportErrorKind,
    },
}

impl RecordedResponse {
    /// The status, `None` for a transport failure.
    #[must_use]
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Http { status, .. } => Some(*status),
            Self::TransportError { .. } => None,
        }
    }

    /// The body, `None` for a transport failure.
    #[must_use]
    pub fn body(&self) -> Option<&RecordedBody> {
        match self {
            Self::Http { body, .. } => Some(body),
            Self::TransportError { .. } => None,
        }
    }

    /// A header value, `None` when absent or for a transport failure.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        match self {
            Self::Http { headers, .. } => headers.get(name).map(String::as_str),
            Self::TransportError { .. } => None,
        }
    }
}

/// Measurements and sanitisation notes of one exchange.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ExchangeMeta {
    /// Time until the response head (or the failure), in milliseconds.
    #[serde(default)]
    pub head_ms: u64,
    /// Time until the body ended, in milliseconds.
    #[serde(default)]
    pub total_ms: u64,
    /// Body bytes delivered.
    #[serde(default)]
    pub body_bytes: u64,
    /// Names (never values) of response headers the allow-list dropped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped_response_headers: Vec<String>,
    /// The recorder stopped keeping chunks at its size limit; the body is incomplete.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub body_truncated: bool,
    /// Fields the secret redactor changed (zero for a clean recording).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub redacted_fields: u32,
    /// Opaque tokens (signatures, encrypted blobs) replaced by a stable digest
    /// placeholder; see [`sanitize`](super::sanitize).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub opaque_tokens_scrubbed: u32,
    /// An over-long provider error message was cut by
    /// [`truncate_error_messages`](super::sanitize::truncate_error_messages).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub error_message_truncated: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's `skip_serializing_if` signature
fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// One request and what came back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Exchange {
    /// What was sent.
    pub request: RecordedHttpRequest,
    /// What came back.
    pub response: RecordedResponse,
    /// Measurements.
    #[serde(default)]
    pub meta: ExchangeMeta,
}

/// An ordered, sanitised recording of HTTP exchanges.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Cassette {
    /// Always [`CASSETTE_FORMAT_VERSION`] for cassettes this build produces.
    pub format_version: u32,
    /// Metadata.
    pub meta: CassetteMeta,
    /// Exchanges in the order the requests were sent.
    pub exchanges: Vec<Exchange>,
}

impl fmt::Debug for Cassette {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Bodies hold prompts: show the shape only.
        f.debug_struct("Cassette")
            .field("format_version", &self.format_version)
            .field("scenario", &self.meta.scenario)
            .field("provider", &self.meta.provider)
            .field("origin", &self.meta.origin)
            .field("exchanges", &self.exchanges.len())
            .finish()
    }
}

/// Rebuilds every object with its keys in sorted order, so the serialised form does not
/// depend on insertion order (or on `serde_json`'s `preserve_order` feature).
fn sort_keys(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(k, v)| (k, sort_keys(v)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sort_keys).collect()),
        other => other,
    }
}

/// Pretty JSON with sorted keys and a trailing newline.
pub(crate) fn stable_json<T: Serialize>(value: &T) -> Result<String, CassetteError> {
    let v = serde_json::to_value(value).map_err(|e| CassetteError::Malformed(e.to_string()))?;
    let mut text = serde_json::to_string_pretty(&sort_keys(v))
        .map_err(|e| CassetteError::Malformed(e.to_string()))?;
    text.push('\n');
    Ok(text)
}

/// Parses versioned JSON, rejecting unknown versions before looking at the rest.
pub(crate) fn parse_versioned<T: serde::de::DeserializeOwned>(
    text: &str,
    supported: u32,
) -> Result<T, CassetteError> {
    let raw: Value =
        serde_json::from_str(text).map_err(|e| CassetteError::Malformed(e.to_string()))?;
    let found = raw
        .get("format_version")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if found != u64::from(supported) {
        return Err(CassetteError::UnsupportedVersion { found, supported });
    }
    serde_json::from_value(raw).map_err(|e| CassetteError::Malformed(e.to_string()))
}

pub(crate) fn read_file(path: &Path) -> Result<String, CassetteError> {
    std::fs::read_to_string(path).map_err(|source| CassetteError::Io {
        path: path.to_path_buf(),
        source,
    })
}

pub(crate) fn write_file(path: &Path, text: &str) -> Result<(), CassetteError> {
    let io = |source| CassetteError::Io {
        path: path.to_path_buf(),
        source,
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    std::fs::write(path, text).map_err(io)
}

impl Cassette {
    /// An empty cassette.
    #[must_use]
    pub fn new(meta: CassetteMeta) -> Self {
        Self {
            format_version: CASSETTE_FORMAT_VERSION,
            meta,
            exchanges: Vec::new(),
        }
    }

    /// Number of exchanges.
    #[must_use]
    pub fn len(&self) -> usize {
        self.exchanges.len()
    }

    /// Whether there are no exchanges.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.exchanges.is_empty()
    }

    /// Whether any call failed at transport level: before a response head, or while
    /// the body streamed. Such exchanges replay faithfully through `MockedTransport`
    /// only: a server cannot make a client time out on its own clock.
    #[must_use]
    pub fn has_transport_errors(&self) -> bool {
        self.exchanges.iter().any(|e| match &e.response {
            RecordedResponse::TransportError { .. } => true,
            RecordedResponse::Http { body, .. } => matches!(body.end(), StreamEnd::Error(_)),
        })
    }

    /// Checks invariants the type system does not express.
    ///
    /// # Errors
    /// [`CassetteError::Invalid`] naming the first problem.
    pub fn validate(&self) -> Result<(), CassetteError> {
        for (i, ex) in self.exchanges.iter().enumerate() {
            if !ex.request.path.starts_with('/') {
                return Err(CassetteError::Invalid(format!(
                    "exchange {i}: path is not absolute"
                )));
            }
            if let Some(body) = ex.response.body() {
                body.concat()
                    .map_err(|e| CassetteError::Invalid(format!("exchange {i}: {e}")))?;
            }
        }
        Ok(())
    }

    /// The stable on-disk text.
    ///
    /// # Errors
    /// [`CassetteError::Malformed`] when serialisation fails (not expected).
    pub fn to_json(&self) -> Result<String, CassetteError> {
        stable_json(self)
    }

    /// Parses the on-disk text.
    ///
    /// # Errors
    /// [`CassetteError::UnsupportedVersion`] for any other `format_version`,
    /// [`CassetteError::Malformed`] / [`CassetteError::Invalid`] otherwise.
    pub fn from_json(text: &str) -> Result<Self, CassetteError> {
        let cassette: Self = parse_versioned(text, CASSETTE_FORMAT_VERSION)?;
        cassette.validate()?;
        Ok(cassette)
    }

    /// Loads a cassette file.
    ///
    /// # Errors
    /// See [`from_json`](Self::from_json); plus [`CassetteError::Io`].
    pub fn load(path: impl AsRef<Path>) -> Result<Self, CassetteError> {
        Self::from_json(&read_file(path.as_ref())?)
    }

    /// Writes the cassette, creating parent directories.
    ///
    /// # Errors
    /// [`CassetteError::Io`].
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), CassetteError> {
        self.validate()?;
        write_file(path.as_ref(), &self.to_json()?)
    }

    /// The path prefix the adapter's `base_url` had, derived from the first chat or
    /// models request (`/v1/messages` gives `/v1`). Empty when it cannot be derived.
    #[must_use]
    pub fn base_path(&self) -> String {
        const ENDPOINTS: [&str; 3] = ["/messages", "/chat/completions", "/models"];
        self.exchanges
            .iter()
            .find_map(|e| {
                ENDPOINTS
                    .iter()
                    .find_map(|suffix| e.request.path.strip_suffix(suffix))
            })
            .unwrap_or("")
            .to_owned()
    }

    /// The `base_url` to give an adapter that replays this cassette through a
    /// [`MockedTransport`](crate::transport::MockedTransport).
    #[must_use]
    pub fn placeholder_base_url(&self) -> String {
        format!("http://{PLACEHOLDER_HOST}{}", self.base_path())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Cassette {
        let mut c = Cassette::new(CassetteMeta::synthetic("sample", "anthropic", "m"));
        c.exchanges.push(Exchange {
            request: RecordedHttpRequest {
                method: "POST".into(),
                path: "/v1/messages".into(),
                query: vec![],
                headers: BTreeMap::from([("x-api-key".to_owned(), "[REDACTED]".to_owned())]),
                body: RecordedRequestBody::Json {
                    json: json!({"zeta": 1, "alpha": {"b": 1, "a": 2}, "stream": true}),
                },
            },
            response: RecordedResponse::Http {
                status: 200,
                headers: BTreeMap::new(),
                body: RecordedBody::Chunks {
                    chunks: vec![
                        Chunk::from_bytes(b"data: a\n\n", 0),
                        Chunk::from_bytes(&[0xE2, 0x82], 3),
                        Chunk::from_bytes(&[0xAC], 0),
                    ],
                    end: StreamEnd::Clean,
                },
            },
            meta: ExchangeMeta::default(),
        });
        c
    }

    #[test]
    fn round_trips_and_is_stable() {
        let c = sample();
        let text = c.to_json().unwrap();
        assert!(text.ends_with('\n'));
        let back = Cassette::from_json(&text).unwrap();
        assert_eq!(back, c);
        assert_eq!(back.to_json().unwrap(), text, "serialisation is a fixpoint");
        // Keys are sorted regardless of insertion order.
        let alpha = text.find("\"alpha\"").unwrap();
        let zeta = text.find("\"zeta\"").unwrap();
        assert!(alpha < zeta);
    }

    #[test]
    fn split_utf8_chunks_survive_as_base64() {
        let c = sample();
        let body = c.exchanges[0].response.body().unwrap();
        let RecordedBody::Chunks { chunks, .. } = body else {
            panic!("chunks expected")
        };
        assert!(chunks[0].text.is_some());
        assert!(chunks[1].base64.is_some(), "half a character is not text");
        assert_eq!(
            body.concat().unwrap(),
            Bytes::from("data: a\n\n\u{20ac}".as_bytes().to_vec())
        );
    }

    #[test]
    fn unknown_versions_are_rejected() {
        let mut v: Value = serde_json::from_str(&sample().to_json().unwrap()).unwrap();
        v["format_version"] = json!(2);
        let err = Cassette::from_json(&v.to_string()).unwrap_err();
        assert!(matches!(
            err,
            CassetteError::UnsupportedVersion {
                found: 2,
                supported: 1
            }
        ));
        v.as_object_mut().unwrap().remove("format_version");
        assert!(matches!(
            Cassette::from_json(&v.to_string()).unwrap_err(),
            CassetteError::UnsupportedVersion { found: 0, .. }
        ));
        assert!(matches!(
            Cassette::from_json("not json").unwrap_err(),
            CassetteError::Malformed(_)
        ));
    }

    #[test]
    fn invalid_chunks_are_rejected() {
        let mut c = sample();
        if let RecordedResponse::Http { body, .. } = &mut c.exchanges[0].response {
            *body = RecordedBody::Chunks {
                chunks: vec![Chunk {
                    text: None,
                    base64: None,
                    delay_ms: 0,
                }],
                end: StreamEnd::Clean,
            };
        }
        assert!(matches!(
            c.validate().unwrap_err(),
            CassetteError::Invalid(_)
        ));
        assert!(matches!(
            Cassette::from_json(&stable_json(&c).unwrap()).unwrap_err(),
            CassetteError::Invalid(_)
        ));
    }

    #[test]
    fn base_path_and_debug() {
        let c = sample();
        assert_eq!(c.base_path(), "/v1");
        assert_eq!(c.placeholder_base_url(), "http://recorded.invalid/v1");
        assert!(c.exchanges[0].request.wants_stream());
        let dbg = format!("{c:?}");
        assert!(dbg.contains("sample") && !dbg.contains("zeta"));
    }

    #[test]
    fn transport_error_kinds_map_both_ways() {
        for (err, kind) in [
            (
                TransportError::Timeout(TimeoutPhase::Response),
                TransportErrorKind::TimeoutResponse,
            ),
            (
                TransportError::Connect("x".into()),
                TransportErrorKind::Connect,
            ),
            (TransportError::Cancelled, TransportErrorKind::Cancelled),
        ] {
            assert_eq!(TransportErrorKind::of(&err), kind);
            assert_eq!(
                TransportErrorKind::of(&kind.to_failure().to_transport_error()),
                kind
            );
        }
    }
}
