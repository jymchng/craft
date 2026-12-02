//! Machinery shared by the HTTP adapters: configuration, request construction,
//! status handling, retry-after parsing and capability lookup.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use craft_domain::entities::{ModelCapabilities, ModelInfo};
use craft_domain::names::{ModelId, ProviderId};
use craft_observability::{Redactor, Secret};
use serde::de::DeserializeOwned;
use serde_json::Value;
use url::Url;

use crate::context::CallContext;
use crate::error::{ProviderError, ProviderResult};
use crate::transport::{
    Headers, HttpMethod, HttpRequest, HttpResponse, HttpTransport, RequestBody,
};
use crate::types::Metadata;

/// Largest error body read (64 KiB).
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
/// Longest server-suggested wait honoured.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(3600);

/// How credentials are attached to requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthScheme {
    /// No credentials (local endpoints).
    None,
    /// `authorization: Bearer <key>`.
    Bearer,
    /// `<name>: <prefix><key>`, for example `x-api-key: <key>`.
    Header {
        /// Header name.
        name: String,
        /// Text placed before the key.
        prefix: Option<String>,
    },
}

/// Timeouts applied by an adapter. The connect timeout belongs to the transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// Wait for the response head.
    pub response: Duration,
    /// Silence tolerated between streamed chunks.
    pub stream_idle: Duration,
    /// Overall limit for a non-streaming call, if any.
    pub total: Option<Duration>,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            response: Duration::from_secs(120),
            stream_idle: Duration::from_secs(60),
            total: Some(Duration::from_secs(300)),
        }
    }
}

/// HTTP-level configuration of an adapter.
#[derive(Debug, Clone)]
pub struct ProviderConfig {
    /// Base URL including any path prefix, for example `https://api.openai.com/v1`.
    pub base_url: Url,
    /// Credential placement.
    pub auth: AuthScheme,
    /// Headers sent with every request.
    pub default_headers: Headers,
    /// Query parameters appended to every request (for example Azure `api-version`).
    pub query: Vec<(String, String)>,
    /// Timeouts.
    pub timeouts: Timeouts,
    /// Maximum size of a non-streaming response body.
    pub max_response_bytes: usize,
}

impl ProviderConfig {
    /// A configuration with default timeouts and a 32 MiB body limit.
    ///
    /// # Errors
    /// `Configuration` when `base_url` is not an absolute http(s) URL.
    pub fn new(base_url: &str, auth: AuthScheme) -> ProviderResult<Self> {
        Ok(Self {
            base_url: parse_base_url(base_url)?,
            auth,
            default_headers: Headers::new(),
            query: Vec::new(),
            timeouts: Timeouts::default(),
            max_response_bytes: 32 * 1024 * 1024,
        })
    }
}

/// Parses and validates a base URL.
pub(crate) fn parse_base_url(raw: &str) -> ProviderResult<Url> {
    let url = Url::parse(raw.trim())
        .map_err(|_| ProviderError::configuration("base_url is not a valid absolute URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ProviderError::configuration(
            "base_url must use http or https",
        ));
    }
    if url.host_str().is_none() {
        return Err(ProviderError::configuration("base_url has no host"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ProviderError::configuration(
            "base_url must not embed credentials; use an API key instead",
        ));
    }
    Ok(url)
}

/// Maps an HTTP status (and optional message) to an error kind. Adapters refine the
/// result using provider-specific codes first.
pub(crate) fn error_for_status(
    status: u16,
    message: &str,
    retry_after: Option<Duration>,
) -> ProviderError {
    let e = match status {
        401 => ProviderError::authentication(message),
        403 => ProviderError::authorization(message),
        // A bare 404 names no model: the request went to a path the server does not
        // serve. Adapters single out the bodies that do identify a model first.
        404 => endpoint_not_found(),
        408 => ProviderError::timeout(message),
        429 => ProviderError::rate_limited(retry_after, message),
        400 | 405 | 409 | 413 | 415 | 422 => ProviderError::invalid_request(message),
        500..=599 => ProviderError::server(status, message),
        300..=399 => ProviderError::configuration(format!(
            "unexpected redirect (HTTP {status}); check the configured base_url"
        )),
        _ => ProviderError::invalid_request(message),
    };
    e.with_status(status)
}

/// The error for a 404 that does not identify a model: almost always a wrong
/// `base_url` (or path prefix). The body is never echoed: an unknown-route page can
/// be large, HTML, or name internal hosts.
pub(crate) fn endpoint_not_found() -> ProviderError {
    ProviderError::configuration(
        "endpoint not found (HTTP 404); check the configured base_url and its path prefix",
    )
    .with_status(404)
}

/// Whether a provider error message names a model as the problem
/// ("model: claude-x", "The model `gpt-x` does not exist", "model \"llama\" not
/// found"). Words inside URL paths do not count, so an unknown-route message such as
/// "No route for GET /v1/models" is not mistaken for a missing model.
pub(crate) fn mentions_model(message: &str) -> bool {
    message
        .split_whitespace()
        .filter(|w| !w.contains('/'))
        .any(|w| w.to_ascii_lowercase().contains("model"))
}

/// Whether `message` describes an exceeded context window, the one case providers
/// report as a generic 400.
pub(crate) fn looks_like_context_length(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("context length")
        || m.contains("context window")
        || m.contains("context_length")
        || m.contains("maximum context")
        || m.contains("prompt is too long")
        || m.contains("too many tokens")
        || m.contains("reduce the length")
}

/// The provider's request id from response headers.
pub(crate) fn request_id(headers: &Headers) -> Option<String> {
    ["x-request-id", "request-id", "x-amzn-requestid", "cf-ray"]
        .iter()
        .find_map(|h| headers.get(h))
        .map(str::to_owned)
}

/// Parses `retry-after-ms` / `retry-after` (delta-seconds, fractional seconds or an
/// IMF-fixdate HTTP date) relative to `now`. Results are capped at one hour.
pub fn parse_retry_after(headers: &Headers, now: SystemTime) -> Option<Duration> {
    let parsed = if let Some(ms) = headers
        .get("retry-after-ms")
        .and_then(|v| v.trim().parse::<f64>().ok())
    {
        secs(ms / 1000.0)
    } else {
        let v = headers.get("retry-after")?.trim();
        if let Ok(s) = v.parse::<f64>() {
            secs(s)
        } else {
            let at = parse_http_date(v)?;
            Some(at.duration_since(now).unwrap_or(Duration::ZERO))
        }
    }?;
    Some(parsed.min(MAX_RETRY_AFTER))
}

fn secs(s: f64) -> Option<Duration> {
    if s.is_finite() && s >= 0.0 {
        Duration::try_from_secs_f64(s).ok()
    } else {
        None
    }
}

/// Parses an HTTP-date (RFC 9110 §5.6.7). Senders use the IMF-fixdate
/// `Sun, 06 Nov 1994 08:49:37 GMT`; recipients must also accept the obsolete
/// RFC 850 form `Sunday, 06-Nov-94 08:49:37 GMT` and the asctime form
/// `Sun Nov  6 08:49:37 1994`.
fn parse_http_date(s: &str) -> Option<SystemTime> {
    let s = s.trim();
    if let Some((_, rest)) = s.split_once(", ") {
        let mut parts = rest.split_whitespace();
        let date = parts.next()?;
        let (day, month, year) = if date.contains('-') {
            // RFC 850: dd-Mon-yy; a two-digit year below 70 is 20yy.
            let mut d = date.split('-');
            let day: i64 = d.next()?.parse().ok()?;
            let month = month_number(d.next()?)?;
            let yy: i64 = d.next()?.parse().ok()?;
            let year = match yy {
                0..=69 => 2000 + yy,
                70..=99 => 1900 + yy,
                _ => yy,
            };
            (day, month, year)
        } else {
            let day: i64 = date.parse().ok()?;
            let month = month_number(parts.next()?)?;
            let year: i64 = parts.next()?.parse().ok()?;
            (day, month, year)
        };
        let time = parts.next()?;
        if parts.next()? != "GMT" || parts.next().is_some() {
            return None;
        }
        return civil_time(year, month, day, time);
    }
    // asctime: `Sun Nov  6 08:49:37 1994`.
    let mut parts = s.split_whitespace();
    let _weekday = parts.next()?;
    let month = month_number(parts.next()?)?;
    let day: i64 = parts.next()?.parse().ok()?;
    let time = parts.next()?;
    let year: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    civil_time(year, month, day, time)
}

fn month_number(m: &str) -> Option<i64> {
    Some(match m {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    })
}

/// `year-month-day` at `hh:mm:ss` UTC.
fn civil_time(year: i64, month: i64, day: i64, hms: &str) -> Option<SystemTime> {
    let mut hms = hms.split(':');
    let h: u64 = hms.next()?.parse().ok()?;
    let m: u64 = hms.next()?.parse().ok()?;
    let sec: u64 = hms.next()?.parse().ok()?;
    if hms.next().is_some() || h > 23 || m > 59 || sec > 60 || !(1..=31).contains(&day) {
        return None;
    }
    // Days since the Unix epoch (Howard Hinnant's civil-from-days inverse).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let total = u64::try_from(days).ok()?.checked_mul(86_400)? + h * 3600 + m * 60 + sec;
    Some(UNIX_EPOCH + Duration::from_secs(total))
}

/// Everything an adapter needs to talk HTTP.
pub(crate) struct HttpCore {
    pub provider_id: ProviderId,
    pub config: ProviderConfig,
    pub transport: Arc<dyn HttpTransport>,
    api_key: Option<Secret<String>>,
    pub redactor: Arc<Redactor>,
}

impl std::fmt::Debug for HttpCore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpCore")
            .field("provider_id", &self.provider_id)
            .field("base_url", &self.config.base_url.as_str())
            .field("auth", &self.config.auth)
            .field("has_api_key", &self.api_key.is_some())
            .finish_non_exhaustive()
    }
}

/// Parses an error body into provider-specific details.
pub(crate) type ErrorParser = fn(status: u16, body: &[u8]) -> ProviderError;

impl HttpCore {
    pub fn new(
        provider_id: ProviderId,
        config: ProviderConfig,
        transport: Arc<dyn HttpTransport>,
        api_key: Option<Secret<String>>,
        redactor: Arc<Redactor>,
    ) -> ProviderResult<Self> {
        match (&config.auth, &api_key) {
            (AuthScheme::None, Some(_)) => {
                return Err(ProviderError::configuration(
                    "an API key was supplied but auth is disabled",
                ));
            }
            (AuthScheme::Bearer | AuthScheme::Header { .. }, None) => {
                return Err(ProviderError::configuration(
                    "this auth scheme needs an API key (or disable auth explicitly for keyless endpoints)",
                ));
            }
            _ => {}
        }
        if let Some(k) = &api_key {
            if k.expose().trim().is_empty() {
                return Err(ProviderError::configuration("the API key is empty"));
            }
            if k.expose().chars().any(char::is_control) {
                return Err(ProviderError::configuration(
                    "the API key contains control characters",
                ));
            }
            redactor.register_secret(k.expose());
        }
        Ok(Self {
            provider_id,
            config,
            transport,
            api_key,
            redactor,
        })
    }

    /// `base_url` + `path` (relative, no leading slash) + configured query.
    pub fn url(&self, path: &str, extra_query: &[(&str, &str)]) -> ProviderResult<Url> {
        let mut base = self.config.base_url.clone();
        if !base.path().ends_with('/') {
            let p = format!("{}/", base.path());
            base.set_path(&p);
        }
        let mut url = base
            .join(path.trim_start_matches('/'))
            .map_err(|_| ProviderError::configuration("cannot build request URL"))?;
        if !self.config.query.is_empty() || !extra_query.is_empty() {
            let mut q = url.query_pairs_mut();
            for (k, v) in &self.config.query {
                q.append_pair(k, v);
            }
            for (k, v) in extra_query {
                q.append_pair(k, v);
            }
        }
        Ok(url)
    }

    /// Builds a request with headers, auth and timeouts applied.
    pub fn request(
        &self,
        method: HttpMethod,
        url: Url,
        body: Option<Value>,
        extra_headers: &[(&str, &str)],
    ) -> HttpRequest {
        let mut req = HttpRequest::new(method, url);
        for (k, v) in self.config.default_headers.iter() {
            req.headers.insert(k, v);
        }
        for (k, v) in extra_headers {
            req.headers.insert(k, *v);
        }
        if let Some(key) = &self.api_key {
            match &self.config.auth {
                AuthScheme::None => {}
                AuthScheme::Bearer => req
                    .headers
                    .insert_sensitive("authorization", format!("Bearer {}", key.expose())),
                AuthScheme::Header { name, prefix } => req.headers.insert_sensitive(
                    name,
                    format!("{}{}", prefix.as_deref().unwrap_or(""), key.expose()),
                ),
            }
        }
        if let Some(b) = body {
            req.body = RequestBody::Json(b);
        }
        req.timeout = Some(self.config.timeouts.response);
        req.idle_timeout = Some(self.config.timeouts.stream_idle);
        req
    }

    /// Finishes an error: provider id, request id, redaction.
    pub fn finish_error(&self, e: ProviderError, headers: Option<&Headers>) -> ProviderError {
        let mut e = e.with_provider(self.provider_id.as_str());
        if let Some(h) = headers
            && let Some(id) = request_id(h)
        {
            e = e.with_request_id(id);
        }
        e.redacted(&self.redactor)
    }

    /// Sends a request; non-2xx responses become errors via `parse_error`.
    pub async fn send_checked(
        &self,
        req: HttpRequest,
        ctx: &CallContext,
        parse_error: ErrorParser,
    ) -> ProviderResult<HttpResponse> {
        ctx.check().map_err(|e| self.finish_error(e, None))?;
        let resp = self
            .transport
            .send(req, ctx)
            .await
            .map_err(|e| self.finish_error(e.into(), None))?;
        if resp.is_success() {
            return Ok(resp);
        }
        let status = resp.status;
        let headers = resp.headers.clone();
        let body = resp
            .collect_body(MAX_ERROR_BODY_BYTES)
            .await
            .unwrap_or_default();
        let mut err = parse_error(status, &body);
        if let Some(after) = parse_retry_after(&headers, SystemTime::now()) {
            err = err.with_retry_after(after);
        }
        Err(self.finish_error(err, Some(&headers)))
    }

    /// Sends and decodes a JSON response body.
    pub async fn send_json<T: DeserializeOwned>(
        &self,
        req: HttpRequest,
        ctx: &CallContext,
        parse_error: ErrorParser,
    ) -> ProviderResult<(T, Headers)> {
        let resp = self.send_checked(req, ctx, parse_error).await?;
        let headers = resp.headers.clone();
        let bytes = resp
            .collect_body(self.config.max_response_bytes)
            .await
            .map_err(|e| self.finish_error(e.into(), Some(&headers)))?;
        let value = serde_json::from_slice::<T>(&bytes).map_err(|e| {
            self.finish_error(
                ProviderError::from_json_error("response body", &e),
                Some(&headers),
            )
        })?;
        Ok((value, headers))
    }

    /// A context bounded by the configured total timeout (for non-streaming calls).
    pub fn bounded(&self, ctx: &CallContext) -> CallContext {
        let mut c = ctx.clone();
        if let Some(total) = self.config.timeouts.total {
            let limit = tokio::time::Instant::now() + total;
            c.deadline = Some(c.deadline.map_or(limit, |d| d.min(limit)));
        }
        c
    }
}

/// Resolution of model capabilities: explicit overrides, then a built-in table of
/// well-known models, then the configured default.
#[derive(Clone)]
pub(crate) struct CapabilityCatalog {
    overrides: BTreeMap<String, ModelCapabilities>,
    default: ModelCapabilities,
    builtin: fn(&str) -> Option<ModelCapabilities>,
}

impl std::fmt::Debug for CapabilityCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapabilityCatalog")
            .field("overrides", &self.overrides.len())
            .finish_non_exhaustive()
    }
}

fn tag(mut caps: ModelCapabilities, source: &str) -> ModelCapabilities {
    caps.provider_specific.insert(
        "capability_source".to_owned(),
        Value::String(source.to_owned()),
    );
    caps
}

impl CapabilityCatalog {
    pub fn new(default: ModelCapabilities, builtin: fn(&str) -> Option<ModelCapabilities>) -> Self {
        Self {
            overrides: BTreeMap::new(),
            default,
            builtin,
        }
    }

    pub fn set_override(&mut self, model: &ModelId, caps: ModelCapabilities) {
        self.overrides.insert(model.as_str().to_owned(), caps);
    }

    pub fn caps_for(&self, model: &str) -> ModelCapabilities {
        if let Some(c) = self.overrides.get(model) {
            return tag(c.clone(), "override");
        }
        if let Some(c) = (self.builtin)(model) {
            return tag(c, "builtin");
        }
        tag(self.default.clone(), "default")
    }

    pub fn info_for(&self, provider: &ProviderId, model: &ModelId) -> ModelInfo {
        ModelInfo {
            id: model.clone(),
            provider_id: provider.clone(),
            display_name: model.as_str().to_owned(),
            capabilities: self.caps_for(model.as_str()),
        }
    }
}

/// A JSON number for an `f32` parameter without `f32 -> f64` widening noise
/// (`0.7` stays `0.7`, not `0.699999988...`).
pub(crate) fn float(v: f32) -> Value {
    let rounded = (f64::from(v) * 1e6).round() / 1e6;
    serde_json::Number::from_f64(rounded).map_or(Value::Null, Value::Number)
}

/// Merges `extra` into a JSON object body without overriding existing keys.
pub(crate) fn merge_extra(body: &mut serde_json::Map<String, Value>, extra: &Metadata) {
    for (k, v) in extra {
        body.entry(k.clone()).or_insert_with(|| v.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&str, &str)]) -> Headers {
        pairs.iter().copied().collect()
    }

    #[test]
    fn retry_after_seconds_ms_and_date() {
        let now = UNIX_EPOCH + Duration::from_secs(784_111_777 - 10); // 10s before the date below
        assert_eq!(
            parse_retry_after(&h(&[("retry-after", "7")]), now),
            Some(Duration::from_secs(7))
        );
        assert_eq!(
            parse_retry_after(&h(&[("retry-after", "1.5")]), now),
            Some(Duration::from_millis(1500))
        );
        assert_eq!(
            parse_retry_after(&h(&[("retry-after-ms", "250"), ("retry-after", "9")]), now),
            Some(Duration::from_millis(250))
        );
        assert_eq!(
            parse_retry_after(&h(&[("retry-after", "Sun, 06 Nov 1994 08:49:37 GMT")]), now),
            Some(Duration::from_secs(10))
        );
        // A date in the past means "now".
        let later = UNIX_EPOCH + Duration::from_secs(900_000_000);
        assert_eq!(
            parse_retry_after(
                &h(&[("retry-after", "Sun, 06 Nov 1994 08:49:37 GMT")]),
                later
            ),
            Some(Duration::ZERO)
        );
        assert_eq!(parse_retry_after(&h(&[("retry-after", "soon")]), now), None);
        assert_eq!(parse_retry_after(&h(&[("retry-after", "-5")]), now), None);
        assert_eq!(parse_retry_after(&h(&[]), now), None);
        assert_eq!(
            parse_retry_after(&h(&[("retry-after", "999999")]), now),
            Some(MAX_RETRY_AFTER)
        );
    }

    #[test]
    fn http_date_known_value() {
        // 06 Nov 1994 08:49:37 GMT == 784111777
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(UNIX_EPOCH + Duration::from_secs(784_111_777))
        );
        assert!(parse_http_date("garbage").is_none());
    }

    #[test]
    fn obsolete_http_date_forms_are_accepted() {
        let at = Some(UNIX_EPOCH + Duration::from_secs(784_111_777));
        assert_eq!(parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"), at);
        assert_eq!(parse_http_date("Sun Nov  6 08:49:37 1994"), at);
        assert_eq!(
            parse_http_date("Thursday, 01-Jan-26 00:00:00 GMT"),
            Some(UNIX_EPOCH + Duration::from_secs(1_767_225_600))
        );
        let now = UNIX_EPOCH + Duration::from_secs(784_111_777 - 3);
        assert_eq!(
            parse_retry_after(&h(&[("retry-after", "Sun Nov  6 08:49:37 1994")]), now),
            Some(Duration::from_secs(3))
        );
        for bad in [
            "Sun, 06 Nov 1994 08:49:37 UTC",
            "Sun, 06 Nov 1994 08:49:37 GMT extra",
            "Sunday, 06-Foo-94 08:49:37 GMT",
            "Sun Nov 6 08:49 1994",
            "Sun, 32 Nov 1994 08:49:37 GMT",
        ] {
            assert!(parse_http_date(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn status_mapping() {
        use crate::ProviderErrorKind as K;
        assert!(matches!(
            error_for_status(401, "", None).kind(),
            K::Authentication
        ));
        assert!(matches!(
            error_for_status(403, "", None).kind(),
            K::Authorization
        ));
        assert!(matches!(
            error_for_status(429, "", None).kind(),
            K::RateLimited { .. }
        ));
        assert!(matches!(
            error_for_status(503, "", None).kind(),
            K::Server { status: 503 }
        ));
        assert!(matches!(
            error_for_status(400, "", None).kind(),
            K::InvalidRequest
        ));
        assert!(matches!(
            error_for_status(302, "", None).kind(),
            K::Configuration
        ));
    }

    #[test]
    fn base_url_validation() {
        assert!(parse_base_url("https://api.example.test/v1").is_ok());
        assert!(parse_base_url("ftp://x").is_err());
        assert!(parse_base_url("not a url").is_err());
        assert!(parse_base_url("https://user:placeholder-password@host/v1").is_err());
    }

    #[test]
    fn model_mentions_ignore_url_paths() {
        assert!(mentions_model("model: claude-imaginary-9"));
        assert!(mentions_model("The model `gpt-x` does not exist"));
        assert!(mentions_model("Model \"llama9\" not found"));
        assert!(!mentions_model("No route for GET /v1/models"));
        assert!(!mentions_model("Not Found"));
        assert!(!mentions_model(""));
        let e = error_for_status(404, "anything", None);
        assert!(matches!(e.kind(), crate::ProviderErrorKind::Configuration));
        assert_eq!(e.status(), Some(404));
    }

    #[test]
    fn context_length_detection() {
        assert!(looks_like_context_length(
            "This model's maximum context length is 8192 tokens"
        ));
        assert!(looks_like_context_length(
            "prompt is too long: 300000 tokens > 200000 maximum"
        ));
        assert!(!looks_like_context_length("bad temperature"));
    }
}
