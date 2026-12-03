//! [`ApiError`]: a provider-native error, rendered per dialect by
//! [`openai::error`](super::openai::error) and [`anthropic::error`](super::anthropic::error).

use std::time::Duration;

/// The class of an [`ApiError`]. Each maps to a status and error type in the provider's
/// own schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiErrorKind {
    /// 401: missing or invalid credentials.
    Authentication,
    /// 403: the credentials are valid but not allowed to do this.
    Permission,
    /// 400: the request is malformed or unsupported.
    InvalidRequest,
    /// 404: the named model does not exist.
    ModelNotFound,
    /// 429: rate limited, optionally with `retry-after`.
    RateLimited,
    /// 400: the prompt exceeds the model's context window.
    ContextLengthExceeded,
    /// 5xx with the given status (500, 502, 503, ...).
    Server(u16),
    /// The provider is overloaded (Anthropic `529 overloaded_error`; OpenAI `503`).
    Overloaded,
}

/// A provider-native error response (or in-stream error event).
///
/// ```
/// use std::time::Duration;
/// use craft_provider_testing::server::emulation::{openai, ApiError};
///
/// let spec = openai::error(&ApiError::rate_limited().retry_after(Duration::from_secs(2)));
/// assert_eq!(spec.status(), Some(429));
/// assert_eq!(spec.headers().and_then(|h| h.get("retry-after")), Some("2"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub(crate) kind: ApiErrorKind,
    pub(crate) message: Option<String>,
    pub(crate) retry_after: Option<Duration>,
    pub(crate) request_id: Option<String>,
}

impl ApiError {
    fn of(kind: ApiErrorKind) -> Self {
        Self {
            kind,
            message: None,
            retry_after: None,
            request_id: None,
        }
    }

    /// 401.
    #[must_use]
    pub fn authentication() -> Self {
        Self::of(ApiErrorKind::Authentication)
    }

    /// 403.
    #[must_use]
    pub fn permission() -> Self {
        Self::of(ApiErrorKind::Permission)
    }

    /// 400.
    #[must_use]
    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::of(ApiErrorKind::InvalidRequest).message(message)
    }

    /// 404 for a model.
    #[must_use]
    pub fn model_not_found(model: &str) -> Self {
        Self::of(ApiErrorKind::ModelNotFound).message(format!(
            "The model `{model}` does not exist or you do not have access to it."
        ))
    }

    /// 429.
    #[must_use]
    pub fn rate_limited() -> Self {
        Self::of(ApiErrorKind::RateLimited)
    }

    /// 400 with a context-length message.
    #[must_use]
    pub fn context_length_exceeded() -> Self {
        Self::of(ApiErrorKind::ContextLengthExceeded)
    }

    /// A server error with this status (clamped to 500..=599).
    #[must_use]
    pub fn server(status: u16) -> Self {
        Self::of(ApiErrorKind::Server(status.clamp(500, 599)))
    }

    /// Provider overloaded.
    #[must_use]
    pub fn overloaded() -> Self {
        Self::of(ApiErrorKind::Overloaded)
    }

    /// Overrides the human-readable message.
    #[must_use]
    pub fn message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }

    /// Adds a `retry-after` header (whole seconds, rounded up). Meaningful for 429 and
    /// overload responses.
    #[must_use]
    pub fn retry_after(mut self, after: Duration) -> Self {
        self.retry_after = Some(after);
        self
    }

    /// Sets the provider request id (response header and, for Anthropic, body field).
    #[must_use]
    pub fn request_id(mut self, id: impl Into<String>) -> Self {
        self.request_id = Some(id.into());
        self
    }

    /// The class of the error.
    #[must_use]
    pub fn kind(&self) -> ApiErrorKind {
        self.kind
    }

    pub(crate) fn retry_after_header(&self) -> Option<String> {
        self.retry_after
            .map(|d| (d.as_secs() + u64::from(d.subsec_nanos() > 0)).to_string())
    }
}
