//! The HTTP seam.
//!
//! Every adapter talks to the network exclusively through [`HttpTransport`].
//! Streaming and non-streaming calls share one path: the response body is always a
//! stream of byte chunks; [`HttpResponse::collect_body`] buffers it (with a size
//! limit) for non-streaming calls.
//!
//! Production uses [`ReqwestTransport`](crate::ReqwestTransport) (feature
//! `reqwest-transport`). PRD 03's `MockedTransport` implements the same trait, so
//! adapters are tested without a network listener, and `MockedProviderServer`
//! exercises `ReqwestTransport` against a real loopback listener.

#[cfg(feature = "reqwest-transport")]
mod reqwest_transport;

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::Value;
use url::Url;

use crate::context::CallContext;
pub use crate::error::{TimeoutPhase, TransportError};

#[cfg(feature = "reqwest-transport")]
pub use reqwest_transport::{ReqwestTransport, ReqwestTransportBuilder};

/// HTTP method (only what providers need).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HttpMethod {
    /// GET.
    Get,
    /// POST.
    Post,
    /// DELETE.
    Delete,
}

impl HttpMethod {
    /// Upper-case name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Delete => "DELETE",
        }
    }
}

impl fmt::Display for HttpMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Header names whose values must never appear in diagnostics.
fn is_sensitive_header(name: &str) -> bool {
    matches!(
        name,
        "authorization"
            | "proxy-authorization"
            | "x-api-key"
            | "api-key"
            | "cookie"
            | "set-cookie"
            | "x-auth-token"
            | "x-goog-api-key"
    ) || name.contains("token")
        || name.contains("secret")
        || name.ends_with("-key")
}

#[derive(Clone, PartialEq, Eq)]
struct Header {
    name: String,
    value: String,
    sensitive: bool,
}

/// An ordered, case-insensitive header map that redacts sensitive values in `Debug`.
///
/// Sensitive means: well-known credential headers, names containing `token` or
/// `secret`, names ending in `-key`, or anything inserted with
/// [`insert_sensitive`](Self::insert_sensitive).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Headers(Vec<Header>);

impl Headers {
    /// An empty map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets a header, replacing existing values of the same name.
    pub fn insert(&mut self, name: &str, value: impl Into<String>) {
        let name = name.to_ascii_lowercase();
        let sensitive = is_sensitive_header(&name);
        self.0.retain(|h| h.name != name);
        self.0.push(Header {
            name,
            value: value.into(),
            sensitive,
        });
    }

    /// Sets a header whose value is always redacted in diagnostics.
    pub fn insert_sensitive(&mut self, name: &str, value: impl Into<String>) {
        self.insert(name, value);
        if let Some(h) = self.0.last_mut() {
            h.sensitive = true;
        }
    }

    /// Adds a header without removing existing values of the same name.
    pub fn append(&mut self, name: &str, value: impl Into<String>) {
        let name = name.to_ascii_lowercase();
        let sensitive = is_sensitive_header(&name);
        self.0.push(Header {
            name,
            value: value.into(),
            sensitive,
        });
    }

    /// Builder-style [`insert`](Self::insert).
    #[must_use]
    pub fn with(mut self, name: &str, value: impl Into<String>) -> Self {
        self.insert(name, value);
        self
    }

    /// The first value of `name` (case-insensitive).
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| h.value.as_str())
    }

    /// Whether `name` is present.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Removes all values of `name`.
    pub fn remove(&mut self, name: &str) {
        self.0.retain(|h| !h.name.eq_ignore_ascii_case(name));
    }

    /// Iterates `(name, value)` pairs with lower-case names. Values are real: do not
    /// log them.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|h| (h.name.as_str(), h.value.as_str()))
    }

    /// Whether the map has no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// A copy with sensitive values replaced by `[REDACTED]`, safe to log or record.
    #[must_use]
    pub fn redacted(&self) -> Vec<(String, String)> {
        self.0
            .iter()
            .map(|h| {
                let v = if h.sensitive {
                    craft_observability::REDACTED.to_owned()
                } else {
                    h.value.clone()
                };
                (h.name.clone(), v)
            })
            .collect()
    }
}

impl fmt::Debug for Headers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut m = f.debug_map();
        for (k, v) in self.redacted() {
            m.entry(&k, &v);
        }
        m.finish()
    }
}

impl<'a> FromIterator<(&'a str, &'a str)> for Headers {
    fn from_iter<T: IntoIterator<Item = (&'a str, &'a str)>>(iter: T) -> Self {
        let mut h = Headers::new();
        for (k, v) in iter {
            h.append(k, v);
        }
        h
    }
}

/// An HTTP request body.
#[derive(Clone, PartialEq)]
pub enum RequestBody {
    /// No body.
    Empty,
    /// Raw bytes (the caller sets `content-type`).
    Bytes(Bytes),
    /// A JSON document; sent with `content-type: application/json` unless a
    /// content type is already set.
    Json(Value),
}

impl fmt::Debug for RequestBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Bodies hold prompts: show only the shape.
        match self {
            Self::Empty => f.write_str("Empty"),
            Self::Bytes(b) => write!(f, "Bytes({} bytes)", b.len()),
            Self::Json(_) => f.write_str("Json(..)"),
        }
    }
}

impl RequestBody {
    /// The body as bytes.
    ///
    /// # Errors
    /// `InvalidRequest` when JSON serialisation fails.
    pub fn to_bytes(&self) -> Result<Bytes, TransportError> {
        match self {
            Self::Empty => Ok(Bytes::new()),
            Self::Bytes(b) => Ok(b.clone()),
            Self::Json(v) => serde_json::to_vec(v)
                .map(Bytes::from)
                .map_err(|_| TransportError::InvalidRequest("body is not serialisable".into())),
        }
    }
}

/// A request to send.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpRequest {
    /// Method.
    pub method: HttpMethod,
    /// Absolute URL.
    pub url: Url,
    /// Headers (credentials included; redacted in `Debug`).
    pub headers: Headers,
    /// Body.
    pub body: RequestBody,
    /// Maximum wait for the response head (status and headers).
    pub timeout: Option<Duration>,
    /// Maximum silence between body chunks.
    pub idle_timeout: Option<Duration>,
}

impl HttpRequest {
    /// A request without body, headers or timeouts.
    #[must_use]
    pub fn new(method: HttpMethod, url: Url) -> Self {
        Self {
            method,
            url,
            headers: Headers::new(),
            body: RequestBody::Empty,
            timeout: None,
            idle_timeout: None,
        }
    }

    /// A GET request.
    #[must_use]
    pub fn get(url: Url) -> Self {
        Self::new(HttpMethod::Get, url)
    }

    /// A POST request with a JSON body.
    #[must_use]
    pub fn post_json(url: Url, body: Value) -> Self {
        let mut r = Self::new(HttpMethod::Post, url);
        r.body = RequestBody::Json(body);
        r
    }

    /// Adds or replaces a header.
    #[must_use]
    pub fn with_header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Sets the response-head timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Sets the idle-body timeout.
    #[must_use]
    pub fn with_idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = Some(timeout);
        self
    }

    /// The URL without its query string, safe for diagnostics.
    #[must_use]
    pub fn display_url(&self) -> String {
        let mut u = self.url.clone();
        u.set_query(None);
        let _ = u.set_password(None);
        let _ = u.set_username("");
        u.to_string()
    }
}

/// A stream of body chunks.
pub type BodyStream = BoxStream<'static, Result<Bytes, TransportError>>;

/// A response whose body may still be arriving.
///
/// Dropping the response (or its body) closes the connection.
#[must_use]
pub struct HttpResponse {
    /// Status code.
    pub status: u16,
    /// Response headers.
    pub headers: Headers,
    /// Body chunks.
    pub body: BodyStream,
}

impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("headers", &self.headers)
            .finish_non_exhaustive()
    }
}

impl HttpResponse {
    /// A response with a streaming body.
    pub fn new(status: u16, headers: Headers, body: BodyStream) -> Self {
        Self {
            status,
            headers,
            body,
        }
    }

    /// A response with a fully buffered body.
    pub fn from_bytes(status: u16, headers: Headers, body: impl Into<Bytes>) -> Self {
        let b: Bytes = body.into();
        let items: Vec<Result<Bytes, TransportError>> = if b.is_empty() {
            Vec::new()
        } else {
            vec![Ok(b)]
        };
        Self::new(status, headers, futures::stream::iter(items).boxed())
    }

    /// Whether the status is 2xx.
    #[must_use]
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Buffers the body, failing with `BodyTooLarge` beyond `max_bytes`.
    ///
    /// # Errors
    /// Any body error, or `BodyTooLarge`.
    pub async fn collect_body(self, max_bytes: usize) -> Result<Bytes, TransportError> {
        collect_body(self.body, max_bytes).await
    }
}

/// Buffers a body stream with a size limit.
///
/// # Errors
/// The first body error, or `BodyTooLarge` once the limit is exceeded.
pub async fn collect_body(mut body: BodyStream, max_bytes: usize) -> Result<Bytes, TransportError> {
    let mut buf = BytesMut::new();
    while let Some(chunk) = body.next().await {
        let chunk = chunk?;
        if buf.len() + chunk.len() > max_bytes {
            return Err(TransportError::BodyTooLarge { limit: max_bytes });
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf.freeze())
}

/// Sends HTTP requests.
///
/// # Contract
///
/// * `send` resolves when the response *head* has arrived; the body is streamed.
/// * Honour `ctx.cancel` at every await point, including while reading the body:
///   a cancelled call yields [`TransportError::Cancelled`] and releases the
///   connection.
/// * Honour `req.timeout`, `req.idle_timeout` and `ctx.deadline`.
/// * Never include header values, bodies or query strings in error messages.
/// * Non-2xx statuses are **not** errors at this layer; adapters interpret them.
#[async_trait]
pub trait HttpTransport: Send + Sync + fmt::Debug {
    /// Sends `req`.
    async fn send(
        &self,
        req: HttpRequest,
        ctx: &CallContext,
    ) -> Result<HttpResponse, TransportError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_are_case_insensitive_and_redacted() {
        let mut h = Headers::new();
        h.insert("Authorization", "Bearer hunter2-secret");
        h.insert("X-Api-Key", "hunter2-secret");
        h.insert("Content-Type", "application/json");
        h.insert_sensitive("x-custom", "hunter2-secret");
        assert_eq!(h.get("authorization"), Some("Bearer hunter2-secret"));
        let dbg = format!("{h:?}");
        assert!(!dbg.contains("hunter2"));
        assert!(dbg.contains("application/json"));
        assert!(dbg.contains("[REDACTED]"));
    }

    #[test]
    fn insert_replaces_append_keeps() {
        let mut h = Headers::new();
        h.insert("a", "1");
        h.insert("A", "2");
        assert_eq!(h.len(), 1);
        h.append("a", "3");
        assert_eq!(h.len(), 2);
        h.remove("a");
        assert!(h.is_empty());
    }

    #[test]
    fn request_debug_hides_body_and_secrets() {
        let mut r = HttpRequest::post_json(
            Url::parse("https://example.test/v1/x?key=abc").unwrap(),
            serde_json::json!({"prompt": "very private prompt"}),
        );
        r.headers.insert("authorization", "Bearer hunter2-secret");
        let s = format!("{r:?}");
        assert!(!s.contains("private prompt"));
        assert!(!s.contains("hunter2"));
        assert_eq!(r.display_url(), "https://example.test/v1/x");
    }

    #[tokio::test]
    async fn collect_body_limits() {
        let r = HttpResponse::from_bytes(200, Headers::new(), Bytes::from_static(b"hello"));
        assert_eq!(
            r.collect_body(10).await.unwrap(),
            Bytes::from_static(b"hello")
        );
        let r = HttpResponse::from_bytes(200, Headers::new(), Bytes::from_static(b"hello"));
        assert!(matches!(
            r.collect_body(3).await,
            Err(TransportError::BodyTooLarge { limit: 3 })
        ));
    }
}
