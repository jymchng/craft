//! Requests as seen by a mock: [`IncomingRequest`] in, [`RecordedRequest`] out.
//!
//! A transport (or HTTP server) converts whatever it received into an
//! [`IncomingRequest`] and hands it to the [`MockEngine`](crate::common::MockEngine),
//! which assigns the sequence number and timestamp under its lock and stores the
//! resulting [`RecordedRequest`].
//!
//! # Redaction
//!
//! `Debug` and `Display` of [`RecordedRequest`] never print header values of
//! sensitive headers (see [`is_sensitive_name`]),
//! sensitive query values, URL credentials or the body (only its length). Raw values are
//! reachable only through explicitly named methods: [`HeaderValue::expose`],
//! [`RecordedRequest::headers_raw`], [`RecordedRequest::body`],
//! [`RecordedRequest::url`].

use std::fmt;
use std::time::Duration;

use bytes::Bytes;
use craft_provider::{Headers, HttpRequest, TransportError};
use serde_json::Value;
use url::Url;

use super::diagnostics::{is_sensitive_name, redacted_url};
use super::expectation::ExpectationId;

/// A header value that prints as `[REDACTED]` when the header is sensitive.
///
/// Obtained from [`RecordedRequest::header`]. The real value is available only via
/// [`expose`](Self::expose).
#[derive(Clone, Copy)]
pub struct HeaderValue<'a> {
    value: &'a str,
    sensitive: bool,
}

impl<'a> HeaderValue<'a> {
    /// The real value. Do not log it.
    #[must_use]
    pub fn expose(&self) -> &'a str {
        self.value
    }

    /// Whether this value is treated as a secret in diagnostics.
    #[must_use]
    pub fn is_sensitive(&self) -> bool {
        self.sensitive
    }
}

impl fmt::Debug for HeaderValue<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl fmt::Display for HeaderValue<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.sensitive {
            f.write_str(craft_observability::REDACTED)
        } else {
            f.write_str(self.value)
        }
    }
}

/// A request that has reached a mock but has not been recorded yet.
///
/// # Example
///
/// ```
/// use craft_provider_testing::common::IncomingRequest;
///
/// let req = IncomingRequest::parse("post", "https://api.example.test/v1/chat?a=1")
///     .unwrap()
///     .with_header("X-Test", "1")
///     .with_json_body(&serde_json::json!({"model": "m"}));
/// let recorded = req.record(0, std::time::Duration::ZERO);
/// assert_eq!(recorded.method(), "POST");
/// assert_eq!(recorded.path(), "/v1/chat");
/// ```
#[derive(Clone)]
pub struct IncomingRequest {
    method: String,
    url: Url,
    headers: Headers,
    body: Bytes,
}

impl fmt::Debug for IncomingRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IncomingRequest")
            .field("method", &self.method)
            .field("url", &redacted_url(&self.url))
            .field("headers", &self.headers)
            .field("body_len", &self.body.len())
            .finish()
    }
}

impl IncomingRequest {
    /// A request with no headers and no body. The method is upper-cased.
    #[must_use]
    pub fn new(method: impl AsRef<str>, url: Url) -> Self {
        Self {
            method: method.as_ref().to_ascii_uppercase(),
            url,
            headers: Headers::new(),
            body: Bytes::new(),
        }
    }

    /// Like [`new`](Self::new), parsing the URL.
    ///
    /// # Errors
    /// The URL does not parse.
    pub fn parse(method: impl AsRef<str>, url: &str) -> Result<Self, url::ParseError> {
        Ok(Self::new(method, Url::parse(url)?))
    }

    /// Converts a production [`HttpRequest`].
    ///
    /// A JSON body without an explicit `content-type` gets `application/json`, exactly as
    /// the production `ReqwestTransport` does.
    ///
    /// # Errors
    /// [`TransportError::InvalidRequest`] when the body cannot be serialised.
    pub fn from_http(req: &HttpRequest) -> Result<Self, TransportError> {
        let body = req.body.to_bytes()?;
        let mut headers = req.headers.clone();
        if matches!(req.body, craft_provider::RequestBody::Json(_))
            && !headers.contains("content-type")
        {
            headers.insert("content-type", "application/json");
        }
        Ok(Self {
            method: req.method.as_str().to_owned(),
            url: req.url.clone(),
            headers,
            body,
        })
    }

    /// Sets a header (replacing existing values of the same name).
    #[must_use]
    pub fn with_header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Replaces all headers.
    #[must_use]
    pub fn with_headers(mut self, headers: Headers) -> Self {
        self.headers = headers;
        self
    }

    /// Sets the raw body.
    #[must_use]
    pub fn with_body(mut self, body: impl Into<Bytes>) -> Self {
        self.body = body.into();
        self
    }

    /// Sets a JSON body and `content-type: application/json` (unless already set).
    #[must_use]
    pub fn with_json_body(mut self, body: &Value) -> Self {
        self.body = Bytes::from(serde_json::to_vec(body).unwrap_or_default());
        if !self.headers.contains("content-type") {
            self.headers.insert("content-type", "application/json");
        }
        self
    }

    /// Turns this into a [`RecordedRequest`] with the given sequence number and timestamp.
    ///
    /// The engine does this for you; call it directly to unit-test matchers.
    #[must_use]
    pub fn record(self, sequence: u64, received_at: Duration) -> RecordedRequest {
        let path = self.url.path().to_owned();
        let query = self
            .url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let content_type = self.headers.get("content-type").map(str::to_owned);
        RecordedRequest {
            sequence,
            method: self.method,
            url: self.url,
            path,
            query,
            headers: self.headers,
            body: self.body,
            content_type,
            received_at,
            matched_expectation: None,
        }
    }
}

/// A request captured by a mock.
///
/// Created by the [`MockEngine`](crate::common::MockEngine); immutable once stored.
/// See the [module docs](self) for redaction behaviour.
#[derive(Clone)]
pub struct RecordedRequest {
    sequence: u64,
    method: String,
    url: Url,
    path: String,
    query: Vec<(String, String)>,
    headers: Headers,
    body: Bytes,
    content_type: Option<String>,
    received_at: Duration,
    pub(crate) matched_expectation: Option<ExpectationId>,
}

impl RecordedRequest {
    /// Zero-based arrival index, unique per mock and never reused (it keeps counting
    /// after `clear_requests`).
    #[must_use]
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Upper-case HTTP method.
    #[must_use]
    pub fn method(&self) -> &str {
        &self.method
    }

    /// The full URL **including** query string and any credentials.
    ///
    /// Raw access; use [`redacted_url`](Self::redacted_url) for diagnostics.
    #[must_use]
    pub fn url(&self) -> &Url {
        &self.url
    }

    /// The URL with sensitive query values and URL credentials replaced.
    #[must_use]
    pub fn redacted_url(&self) -> String {
        redacted_url(&self.url)
    }

    /// The (percent-encoded) URL path, without query.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Query parameters in order of appearance, percent-decoded; repeated names stay
    /// repeated.
    #[must_use]
    pub fn query(&self) -> &[(String, String)] {
        &self.query
    }

    /// All values of a query parameter, in order.
    pub fn query_values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.query
            .iter()
            .filter(move |(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// The first value of a query parameter.
    #[must_use]
    pub fn query_param(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// Headers. `Debug` of [`Headers`] redacts sensitive values; iteration yields raw
    /// values, so treat it as raw access. Alias: [`headers_raw`](Self::headers_raw).
    #[must_use]
    pub fn headers(&self) -> &Headers {
        &self.headers
    }

    /// Raw headers (explicitly named alias of [`headers`](Self::headers)).
    #[must_use]
    pub fn headers_raw(&self) -> &Headers {
        &self.headers
    }

    /// Case-insensitive header lookup. The returned value redacts itself in
    /// `Debug`/`Display` when the header is sensitive; call
    /// [`HeaderValue::expose`] for the real value.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<HeaderValue<'_>> {
        let value = self.headers.get(name)?;
        Some(HeaderValue {
            value,
            sensitive: self.header_is_sensitive(name),
        })
    }

    /// All values of a header, in order (raw).
    pub fn header_values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.headers
            .iter()
            .filter(move |(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    }

    /// `(lower-case name, value)` pairs with sensitive values replaced by `[REDACTED]`.
    #[must_use]
    pub fn redacted_headers(&self) -> Vec<(String, String)> {
        self.headers.redacted()
    }

    fn header_is_sensitive(&self, name: &str) -> bool {
        // `Headers::redacted` knows about values inserted with `insert_sensitive`.
        is_sensitive_name(name)
            || self
                .headers
                .redacted()
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case(name) && v == craft_observability::REDACTED)
                && self.headers.get(name) != Some(craft_observability::REDACTED)
    }

    /// The raw request body.
    #[must_use]
    pub fn body(&self) -> &Bytes {
        &self.body
    }

    /// The body as UTF-8, when valid.
    #[must_use]
    pub fn body_text(&self) -> Option<&str> {
        std::str::from_utf8(&self.body).ok()
    }

    /// The body parsed as JSON.
    ///
    /// # Errors
    /// The body is not valid JSON.
    pub fn json_body(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    /// The `content-type` header value, if any.
    #[must_use]
    pub fn content_type(&self) -> Option<&str> {
        self.content_type.as_deref()
    }

    /// When the mock received the request: offset from its [`Clock`](crate::common::Clock)
    /// epoch.
    #[must_use]
    pub fn received_at(&self) -> Duration {
        self.received_at
    }

    /// The expectation that produced the response, or `None` when the request was
    /// unmatched (or has not been matched yet).
    #[must_use]
    pub fn matched_expectation(&self) -> Option<ExpectationId> {
        self.matched_expectation
    }
}

impl fmt::Display for RecordedRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "#{} {} {}",
            self.sequence,
            self.method,
            self.redacted_url()
        )?;
        match self.matched_expectation {
            Some(id) => write!(f, " (matched {id})"),
            None => f.write_str(" (unmatched)"),
        }
    }
}

impl fmt::Debug for RecordedRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let query: Vec<(String, String)> = self
            .query
            .iter()
            .map(|(k, v)| {
                let v = if is_sensitive_name(k) {
                    craft_observability::REDACTED.to_owned()
                } else {
                    v.clone()
                };
                (k.clone(), v)
            })
            .collect();
        f.debug_struct("RecordedRequest")
            .field("sequence", &self.sequence)
            .field("method", &self.method)
            .field("url", &self.redacted_url())
            .field("path", &self.path)
            .field("query", &query)
            .field("headers", &self.headers)
            .field("body_len", &self.body.len())
            .field("content_type", &self.content_type)
            .field("received_at", &self.received_at)
            .field("matched_expectation", &self.matched_expectation)
            .finish()
    }
}
