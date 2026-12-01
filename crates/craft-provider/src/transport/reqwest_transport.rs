//! The production [`HttpTransport`](super::HttpTransport), built on `reqwest` with
//! rustls. This is the only module that names reqwest.

use std::error::Error as _;
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{
    BodyStream, Headers, HttpMethod, HttpRequest, HttpResponse, HttpTransport, RequestBody,
    TimeoutPhase, TransportError,
};
use crate::context::CallContext;

/// Redirects followed per request (same origin only).
const MAX_REDIRECTS: usize = 5;

/// Builder for [`ReqwestTransport`].
#[derive(Debug, Clone)]
pub struct ReqwestTransportBuilder {
    connect_timeout: Duration,
    pool_idle_timeout: Duration,
    user_agent: String,
    max_redirects: usize,
}

impl Default for ReqwestTransportBuilder {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(10),
            pool_idle_timeout: Duration::from_secs(60),
            user_agent: concat!("craft-provider/", env!("CARGO_PKG_VERSION")).to_owned(),
            max_redirects: MAX_REDIRECTS,
        }
    }
}

impl ReqwestTransportBuilder {
    /// TCP + TLS connect timeout (default 10 s).
    #[must_use]
    pub fn connect_timeout(mut self, d: Duration) -> Self {
        self.connect_timeout = d;
        self
    }

    /// Idle pooled-connection lifetime (default 60 s).
    #[must_use]
    pub fn pool_idle_timeout(mut self, d: Duration) -> Self {
        self.pool_idle_timeout = d;
        self
    }

    /// `user-agent` header value.
    #[must_use]
    pub fn user_agent(mut self, ua: impl Into<String>) -> Self {
        self.user_agent = ua.into();
        self
    }

    /// Maximum same-origin redirects to follow (0 disables following).
    #[must_use]
    pub fn max_redirects(mut self, n: usize) -> Self {
        self.max_redirects = n;
        self
    }

    /// Builds the transport.
    ///
    /// # Errors
    /// `InvalidRequest` when the TLS backend cannot be initialised.
    pub fn build(self) -> Result<ReqwestTransport, TransportError> {
        let max = self.max_redirects;
        // Credentials travel in headers (some of which reqwest does not know to
        // strip, e.g. `x-api-key`), so a redirect is followed only when it stays on
        // the same origin. A cross-origin redirect is *not* followed: the 3xx
        // response is returned and the adapter reports it as a configuration error.
        let policy = reqwest::redirect::Policy::custom(move |attempt| {
            let same_origin = attempt.previous().last().is_some_and(|prev| {
                let next = attempt.url();
                prev.scheme() == next.scheme()
                    && prev.host_str() == next.host_str()
                    && prev.port_or_known_default() == next.port_or_known_default()
            });
            if attempt.previous().len() >= max || !same_origin {
                attempt.stop()
            } else {
                attempt.follow()
            }
        });
        let client = reqwest::Client::builder()
            .connect_timeout(self.connect_timeout)
            .pool_idle_timeout(self.pool_idle_timeout)
            .user_agent(self.user_agent)
            .redirect(policy)
            .build()
            .map_err(|e| TransportError::InvalidRequest(describe(&e)))?;
        Ok(ReqwestTransport { client })
    }
}

/// HTTP transport over `reqwest` (rustls).
///
/// * Connect timeout from the builder; response-head and idle timeouts per request;
///   the call deadline and cancellation token are honoured throughout, including
///   while the body streams.
/// * Cross-origin redirects are never followed (see the builder).
/// * Cloning is cheap and shares the connection pool.
#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    /// A builder with defaults.
    #[must_use]
    pub fn builder() -> ReqwestTransportBuilder {
        ReqwestTransportBuilder::default()
    }

    /// A transport with default settings.
    ///
    /// # Errors
    /// See [`ReqwestTransportBuilder::build`].
    pub fn new() -> Result<Self, TransportError> {
        Self::builder().build()
    }
}

/// The error and its causes, without URLs.
fn describe(e: &reqwest::Error) -> String {
    let mut parts = Vec::new();
    let mut cur: Option<&(dyn std::error::Error + 'static)> = e.source();
    while let Some(err) = cur {
        parts.push(err.to_string());
        cur = err.source();
    }
    if parts.is_empty() {
        // `without_url` is applied by callers; this is the top-level message.
        e.to_string()
    } else {
        parts.join(": ")
    }
}

fn classify(e: reqwest::Error, during_body: bool) -> TransportError {
    let e = e.without_url();
    if e.is_timeout() {
        return TransportError::Timeout(if during_body {
            TimeoutPhase::Idle
        } else {
            TimeoutPhase::Response
        });
    }
    let msg = describe(&e);
    let lower = msg.to_ascii_lowercase();
    if lower.contains("certificate") || lower.contains("tls") || lower.contains("handshake") {
        return TransportError::Tls(msg);
    }
    if e.is_connect() {
        return TransportError::Connect(msg);
    }
    if e.is_builder() {
        return TransportError::InvalidRequest(msg);
    }
    if e.is_redirect() {
        return TransportError::Other(msg);
    }
    TransportError::Io(msg)
}

async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d).await,
        None => std::future::pending::<()>().await,
    }
}

async fn sleep_opt(d: Option<Duration>) {
    match d {
        Some(d) => tokio::time::sleep(d).await,
        None => std::future::pending::<()>().await,
    }
}

fn wrap_body(
    upstream: impl futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send + 'static,
    cancel: CancellationToken,
    deadline: Option<Instant>,
    idle: Option<Duration>,
) -> BodyStream {
    Box::pin(async_stream::stream! {
        let mut up = Box::pin(upstream);
        loop {
            let next = tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    yield Err(TransportError::Cancelled);
                    return;
                }
                () = sleep_until_opt(deadline) => {
                    yield Err(TransportError::Timeout(TimeoutPhase::Deadline));
                    return;
                }
                () = sleep_opt(idle) => {
                    yield Err(TransportError::Timeout(TimeoutPhase::Idle));
                    return;
                }
                n = up.next() => n,
            };
            match next {
                None => return,
                Some(Ok(b)) => yield Ok(b),
                Some(Err(e)) => {
                    yield Err(classify(e, true));
                    return;
                }
            }
        }
    })
}

#[async_trait]
impl HttpTransport for ReqwestTransport {
    async fn send(
        &self,
        req: HttpRequest,
        ctx: &CallContext,
    ) -> Result<HttpResponse, TransportError> {
        if ctx.cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        let method = match req.method {
            HttpMethod::Get => reqwest::Method::GET,
            HttpMethod::Post => reqwest::Method::POST,
            HttpMethod::Delete => reqwest::Method::DELETE,
        };
        let mut builder = self.client.request(method, req.url.clone());
        for (name, value) in req.headers.iter() {
            builder = builder.header(name, value);
        }
        let is_json = matches!(req.body, RequestBody::Json(_));
        let body = req.body.to_bytes()?;
        if is_json && !req.headers.contains("content-type") {
            builder = builder.header("content-type", "application/json");
        }
        if !body.is_empty() {
            builder = builder.body(body);
        }

        let sent = tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return Err(TransportError::Cancelled),
            () = sleep_until_opt(ctx.deadline) => {
                return Err(TransportError::Timeout(TimeoutPhase::Deadline));
            }
            () = sleep_opt(req.timeout) => {
                return Err(TransportError::Timeout(TimeoutPhase::Response));
            }
            r = builder.send() => r,
        };
        let resp = sent.map_err(|e| classify(e, false))?;

        let status = resp.status().as_u16();
        let mut headers = Headers::new();
        for (name, value) in resp.headers() {
            headers.append(name.as_str(), String::from_utf8_lossy(value.as_bytes()));
        }
        let body = wrap_body(
            resp.bytes_stream(),
            ctx.cancel.clone(),
            ctx.deadline,
            req.idle_timeout,
        );
        Ok(HttpResponse::new(status, headers, body))
    }
}
