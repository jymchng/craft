//! The Streamable HTTP transport (MCP 2025-11-25).
//!
//! * Every client message is a POST to the MCP endpoint with
//!   `Accept: application/json, text/event-stream`.
//! * A request is answered with either one JSON body or an SSE stream that may
//!   carry notifications and server requests before the response. When the
//!   server closes such a stream before the response, the client resumes it
//!   with a GET carrying `Last-Event-ID` (bounded attempts, honouring
//!   `retry`).
//! * Notifications and responses are answered with `202 Accepted`.
//! * `MCP-Session-Id` from the initialize response is sent on every later
//!   request; `404` on a request carrying it means the session is gone and
//!   closes the connection (the manager reconnects with a new handshake).
//!   `MCP-Protocol-Version` is sent after the handshake.
//! * After the handshake an optional GET stream receives server-initiated
//!   messages (`405` means the server offers none).
//! * Redirects are only followed within the configured origin, so headers
//!   carrying credentials never travel to another origin. Every body and
//!   event is bounded.

use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Method, StatusCode};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::sse::SseParser;
use super::{Inbound, NamedValue, OutKind, Outgoing, Transport};
use crate::error::McpError;
use crate::jsonrpc::{Incoming, parse_message};
use crate::limits::McpLimits;
use crate::protocol::methods;

const SESSION_HEADER: &str = "mcp-session-id";
const VERSION_HEADER: &str = "mcp-protocol-version";
const LAST_EVENT_ID: &str = "last-event-id";
/// Resume attempts of one request stream.
const MAX_RESUMES: u32 = 5;
/// Upper bound of a server-requested `retry` delay.
const MAX_RETRY: Duration = Duration::from_secs(30);
/// Extra time a request's transport task may run after its caller's timeout.
const REQUEST_SLACK: Duration = Duration::from_secs(5);
/// Consecutive failures after which the optional GET stream is given up.
const MAX_LISTEN_FAILURES: u32 = 5;

/// How to reach an HTTP server.
#[derive(Clone)]
pub struct HttpSpec {
    /// The MCP endpoint.
    pub url: Url,
    /// Headers sent with every request (credentials included, marked secret).
    pub headers: Vec<NamedValue>,
    /// TCP connect timeout.
    pub connect_timeout: Duration,
}

impl fmt::Debug for HttpSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpSpec")
            .field("url", &self.url.as_str())
            .field("headers", &self.headers)
            .finish_non_exhaustive()
    }
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.origin() == b.origin()
}

struct Shared {
    client: reqwest::Client,
    url: Url,
    headers: HeaderMap,
    session: StdMutex<Option<HeaderValue>>,
    version: StdMutex<Option<HeaderValue>>,
    inbound: mpsc::Sender<Inbound>,
    limits: McpLimits,
    stop: CancellationToken,
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpShared")
            .field("url", &self.url.as_str())
            .finish_non_exhaustive()
    }
}

/// Outcome of consuming one SSE response.
struct StreamEnd {
    answered: bool,
    last_event_id: Option<String>,
    retry: Option<Duration>,
}

impl Shared {
    fn lock<T>(m: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn has_session(&self) -> bool {
        Self::lock(&self.session).is_some()
    }

    fn request(&self, method: Method) -> reqwest::RequestBuilder {
        let mut headers = self.headers.clone();
        if let Some(s) = Self::lock(&self.session).clone() {
            headers.insert(HeaderName::from_static(SESSION_HEADER), s);
        }
        if let Some(v) = Self::lock(&self.version).clone() {
            headers.insert(HeaderName::from_static(VERSION_HEADER), v);
        }
        self.client
            .request(method, self.url.clone())
            .headers(headers)
    }

    async fn deliver(&self, inbound: Inbound) -> bool {
        self.inbound.send(inbound).await.is_ok()
    }

    async fn fail(&self, id: u64, error: McpError) {
        let _ = self.deliver(Inbound::RequestFailed { id, error }).await;
    }

    async fn post(&self, body: Vec<u8>) -> Result<reqwest::Response, McpError> {
        self.request(Method::POST)
            .header(ACCEPT, "application/json, text/event-stream")
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| McpError::Connect(describe_reqwest(&e)))
    }

    /// Read a JSON body of at most `max_message_bytes`.
    async fn read_body(&self, mut resp: reqwest::Response) -> Result<Vec<u8>, McpError> {
        let max = self.limits.max_message_bytes;
        if resp.content_length().is_some_and(|n| n > max as u64) {
            return Err(McpError::Closed(format!(
                "protocol violation: response body larger than {max} bytes"
            )));
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| McpError::Closed(describe_reqwest(&e)))?
        {
            if body.len() + chunk.len() > max {
                return Err(McpError::Closed(format!(
                    "protocol violation: response body larger than {max} bytes"
                )));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    /// Parse and forward one message; `Err` is a protocol violation.
    async fn forward(&self, bytes: &[u8], waiting_for: Option<u64>) -> Result<bool, String> {
        match parse_message(
            bytes,
            self.limits.max_message_bytes,
            self.limits.max_json_depth,
        ) {
            Ok(message) => {
                let answers = matches!(
                    (&message, waiting_for),
                    (Incoming::Response { id, .. }, Some(w)) if id.as_client_id() == Some(w)
                );
                self.deliver(Inbound::Message(message)).await;
                Ok(answers)
            }
            Err(e) if e.is_violation() => Err(format!("protocol violation: {e}")),
            Err(e) => {
                tracing::debug!(error = %e, "ignoring an invalid MCP message from an HTTP server");
                Ok(false)
            }
        }
    }

    /// Consume an SSE response, forwarding its messages.
    async fn consume_sse(
        &self,
        mut resp: reqwest::Response,
        waiting_for: Option<u64>,
    ) -> Result<StreamEnd, String> {
        let mut parser = SseParser::new(self.limits.max_message_bytes);
        let mut answered = false;
        loop {
            let chunk = tokio::select! {
                () = self.stop.cancelled() => break,
                c = resp.chunk() => c,
            };
            let chunk = match chunk {
                Ok(Some(c)) => c,
                Ok(None) | Err(_) => break,
            };
            let events = parser.push(&chunk).map_err(|_| {
                format!(
                    "protocol violation: SSE event larger than {} bytes",
                    self.limits.max_message_bytes
                )
            })?;
            for event in events {
                if event.event.as_deref().is_some_and(|e| e != "message") {
                    continue;
                }
                if self.forward(event.data.as_bytes(), waiting_for).await? {
                    answered = true;
                }
            }
            if answered {
                // The response is the last message of a request stream.
                break;
            }
        }
        Ok(StreamEnd {
            answered,
            last_event_id: parser.last_event_id().map(str::to_owned),
            retry: parser.retry_ms().map(Duration::from_millis),
        })
    }

    fn is_sse(resp: &reqwest::Response) -> bool {
        resp.headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/event-stream"))
    }

    fn capture_session(&self, resp: &reqwest::Response) {
        if let Some(v) = resp.headers().get(SESSION_HEADER) {
            let valid = !v.is_empty()
                && v.len() <= 512
                && v.as_bytes().iter().all(|b| (0x21..=0x7E).contains(b));
            if valid {
                let mut v = v.clone();
                v.set_sensitive(true);
                *Self::lock(&self.session) = Some(v);
            } else {
                tracing::warn!("ignoring an invalid MCP-Session-Id from the server");
            }
        }
    }

    async fn status_error(&self, status: StatusCode) -> McpError {
        if status == StatusCode::NOT_FOUND && self.has_session() {
            let _ = self
                .deliver(Inbound::Closed(
                    "the server ended the MCP session (HTTP 404)".to_owned(),
                ))
                .await;
            return McpError::Closed("the server ended the MCP session".to_owned());
        }
        if status.is_redirection() {
            return McpError::Connect(format!(
                "HTTP {status}: redirects to another origin are not followed"
            ));
        }
        McpError::Connect(format!("HTTP {status}"))
    }

    async fn run_request(self: Arc<Self>, id: u64, method: String, body: Vec<u8>) {
        let resp = match self.post(body).await {
            Ok(r) => r,
            Err(e) => return self.fail(id, e).await,
        };
        if method == methods::INITIALIZE {
            self.capture_session(&resp);
        }
        let status = resp.status();
        if !status.is_success() {
            let e = self.status_error(status).await;
            return self.fail(id, e).await;
        }
        if status == StatusCode::ACCEPTED || status == StatusCode::NO_CONTENT {
            return self
                .fail(
                    id,
                    McpError::InvalidResponse("the server did not answer the request".to_owned()),
                )
                .await;
        }
        if !Self::is_sse(&resp) {
            match self.read_body(resp).await {
                Ok(bytes) => match self.forward(&bytes, Some(id)).await {
                    Ok(true) => {}
                    Ok(false) => {
                        self.fail(
                            id,
                            McpError::InvalidResponse(
                                "the response body is not the answer to the request".to_owned(),
                            ),
                        )
                        .await;
                    }
                    Err(v) => {
                        let _ = self.deliver(Inbound::Closed(v)).await;
                    }
                },
                Err(McpError::Closed(v)) if v.starts_with("protocol violation") => {
                    let _ = self.deliver(Inbound::Closed(v)).await;
                }
                Err(e) => self.fail(id, e).await,
            }
            return;
        }
        let mut end = match self.consume_sse(resp, Some(id)).await {
            Ok(end) => end,
            Err(violation) => {
                let _ = self.deliver(Inbound::Closed(violation)).await;
                return;
            }
        };
        let mut resumes = 0;
        while !end.answered && !self.stop.is_cancelled() {
            let Some(last) = end.last_event_id.clone() else {
                break;
            };
            if resumes == MAX_RESUMES {
                break;
            }
            resumes += 1;
            let wait = end.retry.unwrap_or(Duration::from_secs(1)).min(MAX_RETRY);
            tokio::select! {
                () = self.stop.cancelled() => return,
                () = tokio::time::sleep(wait) => {}
            }
            match self.get_stream(Some(&last)).await {
                Ok(Some(resp)) => match self.consume_sse(resp, Some(id)).await {
                    Ok(next) => {
                        end = StreamEnd {
                            answered: next.answered,
                            last_event_id: next.last_event_id.or(Some(last)),
                            retry: next.retry.or(end.retry),
                        };
                    }
                    Err(violation) => {
                        let _ = self.deliver(Inbound::Closed(violation)).await;
                        return;
                    }
                },
                Ok(None) => break,
                Err(e) => return self.fail(id, e).await,
            }
        }
        if !end.answered {
            self.fail(
                id,
                McpError::Closed("the response stream ended without an answer".to_owned()),
            )
            .await;
        }
    }

    /// Open a GET event stream. `Ok(None)`: the server offers none (405).
    async fn get_stream(
        &self,
        last_event_id: Option<&str>,
    ) -> Result<Option<reqwest::Response>, McpError> {
        let mut req = self
            .request(Method::GET)
            .header(ACCEPT, "text/event-stream");
        if let Some(id) = last_event_id
            && let Ok(v) = HeaderValue::from_str(id)
        {
            req = req.header(LAST_EVENT_ID, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| McpError::Connect(describe_reqwest(&e)))?;
        let status = resp.status();
        if status == StatusCode::METHOD_NOT_ALLOWED {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(self.status_error(status).await);
        }
        if !Self::is_sse(&resp) {
            return Err(McpError::InvalidResponse(
                "the GET stream is not an event stream".to_owned(),
            ));
        }
        Ok(Some(resp))
    }

    /// The optional server-to-client stream, reconnected with backoff.
    async fn listen(self: Arc<Self>) {
        let mut last: Option<String> = None;
        let mut failures = 0u32;
        loop {
            if self.stop.is_cancelled() || failures >= MAX_LISTEN_FAILURES {
                return;
            }
            let mut wait = Duration::from_secs(1) * 2u32.saturating_pow(failures);
            match self.get_stream(last.as_deref()).await {
                Ok(None) => return,
                Ok(Some(resp)) => match self.consume_sse(resp, None).await {
                    Ok(end) => {
                        failures = 0;
                        last = end.last_event_id.or(last);
                        if let Some(r) = end.retry {
                            wait = r.min(MAX_RETRY);
                        }
                    }
                    Err(violation) => {
                        let _ = self.deliver(Inbound::Closed(violation)).await;
                        return;
                    }
                },
                Err(McpError::Closed(_)) => return,
                Err(e) => {
                    failures += 1;
                    tracing::debug!(error = %e, "MCP GET stream failed");
                }
            }
            tokio::select! {
                () = self.stop.cancelled() => return,
                () = tokio::time::sleep(wait.min(MAX_RETRY)) => {}
            }
        }
    }

    async fn post_message(self: Arc<Self>, body: Vec<u8>) {
        match self.post(body).await {
            Ok(resp) if resp.status().is_success() => {}
            Ok(resp) => {
                let e = self.status_error(resp.status()).await;
                tracing::debug!(error = %e, "MCP server refused a notification");
            }
            Err(e) => tracing::debug!(error = %e, "MCP notification could not be sent"),
        }
    }
}

fn describe_reqwest(e: &reqwest::Error) -> String {
    // Never include the URL's query or headers; reqwest's Display may contain
    // the URL, which is user configuration without credentials (credentials
    // travel in headers only).
    let kind = if e.is_timeout() {
        "timed out"
    } else if e.is_connect() {
        "connection failed"
    } else if e.is_redirect() {
        "redirect refused"
    } else if e.is_body() || e.is_decode() {
        "reading the body failed"
    } else {
        "request failed"
    };
    match e.status() {
        Some(s) => format!("{kind} (HTTP {s})"),
        None => kind.to_owned(),
    }
}

#[derive(Debug)]
pub(crate) struct HttpTransport {
    shared: Arc<Shared>,
    tasks: StdMutex<JoinSet<()>>,
}

impl HttpTransport {
    pub(crate) fn new(
        spec: &HttpSpec,
        inbound: mpsc::Sender<Inbound>,
        limits: &McpLimits,
    ) -> Result<Self, McpError> {
        if !matches!(spec.url.scheme(), "http" | "https") {
            return Err(McpError::Config(format!(
                "unsupported URL scheme `{}`",
                spec.url.scheme()
            )));
        }
        let mut headers = HeaderMap::new();
        for h in &spec.headers {
            let name = HeaderName::from_str(&h.name)
                .map_err(|_| McpError::Config(format!("invalid header name `{}`", h.name)))?;
            let mut value = HeaderValue::from_str(h.value.expose())
                .map_err(|_| McpError::Config(format!("invalid value for header `{}`", h.name)))?;
            value.set_sensitive(h.secret);
            headers.insert(name, value);
        }
        let policy = reqwest::redirect::Policy::custom(|attempt| {
            let allowed = attempt.previous().len() < 5
                && attempt
                    .previous()
                    .first()
                    .is_some_and(|first| same_origin(first, attempt.url()));
            if allowed {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });
        let client = reqwest::Client::builder()
            .redirect(policy)
            .connect_timeout(spec.connect_timeout)
            .user_agent(concat!("craft-mcp/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| McpError::Config(format!("HTTP client: {}", describe_reqwest(&e))))?;
        Ok(Self {
            shared: Arc::new(Shared {
                client,
                url: spec.url.clone(),
                headers,
                session: StdMutex::new(None),
                version: StdMutex::new(None),
                inbound,
                limits: limits.clone(),
                stop: CancellationToken::new(),
            }),
            tasks: StdMutex::new(JoinSet::new()),
        })
    }

    fn spawn(&self, fut: impl std::future::Future<Output = ()> + Send + 'static) {
        let stop = self.shared.stop.clone();
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        while tasks.try_join_next().is_some() {}
        tasks.spawn(async move {
            tokio::select! {
                () = stop.cancelled() => {}
                () = fut => {}
            }
        });
    }
}

#[async_trait]
impl Transport for HttpTransport {
    async fn send(&self, message: Outgoing) -> Result<(), McpError> {
        if self.shared.stop.is_cancelled() {
            return Err(McpError::Closed("the transport is closed".to_owned()));
        }
        let shared = Arc::clone(&self.shared);
        match message.kind {
            OutKind::Request {
                id,
                method,
                timeout,
            } => {
                // Bounded, so a server that never answers cannot accumulate
                // tasks after the caller gave up.
                let bound = timeout.saturating_add(REQUEST_SLACK);
                self.spawn(async move {
                    let _ =
                        tokio::time::timeout(bound, shared.run_request(id, method, message.body))
                            .await;
                });
            }
            // Sent inline (the caller bounds the wait), so a notification such
            // as `notifications/initialized` reaches the server before any
            // request issued after it.
            OutKind::Notification | OutKind::Response => shared.post_message(message.body).await,
        }
        Ok(())
    }

    fn on_initialized(&self, protocol_version: &str) {
        if let Ok(v) = HeaderValue::from_str(protocol_version) {
            *Shared::lock(&self.shared.version) = Some(v);
        }
        self.spawn(Arc::clone(&self.shared).listen());
    }

    async fn close(&self, grace: Duration) {
        if self.shared.stop.is_cancelled() {
            return;
        }
        if self.shared.has_session() {
            let delete = self.shared.request(Method::DELETE).send();
            let _ = tokio::time::timeout(grace, delete).await;
        }
        self.shared.stop.cancel();
        let mut tasks =
            std::mem::take(&mut *self.tasks.lock().unwrap_or_else(PoisonError::into_inner));
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
    }

    fn kill(&self) {
        self.abort_tasks();
    }
}

impl HttpTransport {
    fn abort_tasks(&self) {
        self.shared.stop.cancel();
        if let Ok(mut tasks) = self.tasks.try_lock() {
            tasks.abort_all();
        }
    }
}

impl Drop for HttpTransport {
    fn drop(&mut self) {
        self.shared.stop.cancel();
    }
}
