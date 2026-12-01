//! Redacted rendering of requests, mismatches and errors.
//!
//! Policy (PRD 03 §4.2, §5.8, §6.8, §11):
//!
//! * Header and query values are redacted by **name**
//!   ([`is_sensitive_name`]): `authorization`, `proxy-authorization`, `x-api-key`,
//!   `api-key`, `cookie`, `set-cookie` and anything containing `token`, `secret` or `key`.
//! * Free text is passed through [`craft_observability::Redactor`], which also scrubs
//!   well-known credential shapes and any literal registered with
//!   [`Diagnostics::register_secret`].
//! * Request bodies are **not printed by default** (only their size). Opt in with
//!   [`Diagnostics::with_bodies`]; bodies are then redacted and truncated.
//! * URL credentials (`user:pass@`) are always removed.

use std::borrow::Cow;
use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use craft_observability::{REDACTED, Redactor};
use url::Url;

use super::error::MockError;
use super::matcher::MismatchReason;
use super::request::RecordedRequest;

/// Whether a header or query-parameter *name* denotes a secret value.
///
/// Case-insensitive. True for `authorization`, `proxy-authorization`, `x-api-key`,
/// `api-key`, `cookie`, `set-cookie`, and any name containing `token`, `secret` or `key`.
///
/// # Example
///
/// ```
/// use craft_provider_testing::common::is_sensitive_name;
/// assert!(is_sensitive_name("Authorization"));
/// assert!(is_sensitive_name("x-goog-api-key"));
/// assert!(is_sensitive_name("X-Auth-Token"));
/// assert!(!is_sensitive_name("content-type"));
/// ```
#[must_use]
pub fn is_sensitive_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(
        n.as_str(),
        "authorization" | "proxy-authorization" | "x-api-key" | "api-key" | "cookie" | "set-cookie"
    ) || n.contains("token")
        || n.contains("secret")
        || n.contains("key")
}

/// The URL with credentials removed and sensitive query values replaced by `[REDACTED]`.
#[must_use]
pub fn redacted_url(url: &Url) -> String {
    let mut base = url.clone();
    base.set_query(None);
    base.set_fragment(None);
    let _ = base.set_password(None);
    let _ = base.set_username("");
    let mut out = base.to_string();
    let pairs: Vec<String> = url
        .query_pairs()
        .map(|(k, v)| {
            if is_sensitive_name(&k) {
                format!("{k}={REDACTED}")
            } else {
                format!("{k}={v}")
            }
        })
        .collect();
    if !pairs.is_empty() {
        out.push('?');
        out.push_str(&pairs.join("&"));
    }
    out
}

/// Truncates to at most `max` characters, appending `...(+N chars)` when cut.
#[must_use]
pub fn truncate_chars(s: &str, max: usize) -> String {
    let total = s.chars().count();
    if total <= max {
        return s.to_owned();
    }
    let head: String = s.chars().take(max).collect();
    format!("{head}...(+{} chars)", total - max)
}

/// Renders requests and errors with secrets redacted.
///
/// Cheap to clone (the redactor is shared).
///
/// # Example
///
/// ```
/// use craft_provider_testing::common::{Diagnostics, IncomingRequest};
///
/// let diag = Diagnostics::new();
/// let req = IncomingRequest::parse("POST", "https://api.example.test/v1/x?api_key=hunter2hunter2")
///     .unwrap()
///     .with_header("Authorization", "Bearer dummy-token-0123456789")
///     .with_body("my private prompt")
///     .record(0, std::time::Duration::ZERO);
///
/// let text = diag.render_request(&req);
/// assert!(!text.contains("dummy-token"));
/// assert!(!text.contains("hunter2"));
/// assert!(!text.contains("private prompt")); // bodies are opt-in
///
/// let with_body = Diagnostics::new().with_bodies().render_request(&req);
/// assert!(with_body.contains("private prompt"));
/// ```
#[derive(Debug, Clone)]
pub struct Diagnostics {
    redactor: Arc<LazyRedactor>,
    include_bodies: bool,
    max_body_chars: usize,
}

/// Compiles the (comparatively expensive) redaction rules on first use: most mocks never
/// render a diagnostic.
#[derive(Default)]
struct LazyRedactor {
    cell: OnceLock<Option<Redactor>>,
    pending: Mutex<Vec<String>>,
}

impl fmt::Debug for LazyRedactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LazyRedactor")
    }
}

impl LazyRedactor {
    fn get(&self) -> Option<&Redactor> {
        self.cell
            .get_or_init(|| {
                let r = Redactor::new().ok()?;
                let pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
                for s in pending.iter() {
                    r.register_secret(s);
                }
                Some(r)
            })
            .as_ref()
    }

    fn register(&self, secret: &str) {
        if let Some(Some(r)) = self.cell.get() {
            r.register_secret(secret);
            return;
        }
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        pending.push(secret.to_owned());
        // Initialisation may have completed before we took the lock; make sure it sees us.
        if let Some(Some(r)) = self.cell.get() {
            r.register_secret(secret);
        }
    }
}

impl Default for Diagnostics {
    fn default() -> Self {
        Self::new()
    }
}

impl Diagnostics {
    /// Default policy: built-in redaction rules, no bodies, 512-character body limit if
    /// bodies are enabled.
    ///
    /// If the redactor cannot be built (not expected), every free-text value is
    /// replaced by `[REDACTED]` rather than printed unredacted.
    #[must_use]
    pub fn new() -> Self {
        Self {
            redactor: Arc::new(LazyRedactor::default()),
            include_bodies: false,
            max_body_chars: 512,
        }
    }

    /// Includes (redacted, truncated) request bodies in rendered requests and errors.
    #[must_use]
    pub fn with_bodies(mut self) -> Self {
        self.include_bodies = true;
        self
    }

    /// Sets the maximum number of body characters rendered when bodies are enabled.
    #[must_use]
    pub fn with_max_body_chars(mut self, max: usize) -> Self {
        self.max_body_chars = max;
        self
    }

    /// Whether bodies are rendered.
    #[must_use]
    pub fn includes_bodies(&self) -> bool {
        self.include_bodies
    }

    /// Registers an exact secret (for example the dummy API key a test gives the
    /// provider) to be scrubbed wherever it appears. Values shorter than six characters
    /// are ignored by the redactor.
    pub fn register_secret(&self, secret: &str) {
        self.redactor.register(secret);
    }

    /// Redacts free text.
    #[must_use]
    pub fn redact<'a>(&self, text: &'a str) -> Cow<'a, str> {
        match self.redactor.get() {
            Some(r) => r.redact_str(text),
            None => Cow::Borrowed(REDACTED),
        }
    }

    /// Redacts a value by its name first, then by content.
    #[must_use]
    pub fn redact_named(&self, name: &str, value: &str) -> String {
        if is_sensitive_name(name) {
            REDACTED.to_owned()
        } else {
            self.redact(value).into_owned()
        }
    }

    /// Redacts the details of mismatch reasons (they may echo non-sensitive but
    /// still secret-looking values).
    #[must_use]
    pub fn redact_reasons(&self, reasons: Vec<MismatchReason>) -> Vec<MismatchReason> {
        reasons
            .into_iter()
            .map(|r| MismatchReason {
                criterion: self.redact(&r.criterion).into_owned(),
                detail: self.redact(&r.detail).into_owned(),
            })
            .collect()
    }

    /// A multi-line rendering of a request: line, matched expectation, redacted headers
    /// and (opt-in) body.
    #[must_use]
    pub fn render_request(&self, req: &RecordedRequest) -> String {
        let mut out = String::new();
        let _ = write!(out, "{req}");
        let _ = write!(out, "\n  received_at: {:?}", req.received_at());
        for (k, v) in req.redacted_headers() {
            let _ = write!(out, "\n  {k}: {}", self.redact_named(&k, &v));
        }
        let len = req.body().len();
        if self.include_bodies && len > 0 {
            let text = String::from_utf8_lossy(req.body());
            let redacted = self.redact(&text);
            let _ = write!(
                out,
                "\n  body ({len} bytes): {}",
                truncate_chars(&redacted, self.max_body_chars)
            );
        } else {
            let _ = write!(out, "\n  body: {len} bytes (not shown)");
        }
        out
    }

    /// Renders mismatch reasons, one per line.
    #[must_use]
    pub fn render_reasons(&self, reasons: &[MismatchReason]) -> String {
        reasons
            .iter()
            .map(|r| {
                format!(
                    "  - {}: {}",
                    self.redact(&r.criterion),
                    self.redact(&r.detail)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The error's `Display`, passed through the redactor, followed by the full request
    /// rendering when the error concerns a request.
    #[must_use]
    pub fn render_error(&self, err: &MockError) -> String {
        let mut out = self.redact(&err.to_string()).into_owned();
        if let Some(req) = err.request() {
            out.push_str("\nrequest:\n");
            out.push_str(&self.render_request(req));
        }
        out
    }
}
