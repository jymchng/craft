//! Error simulation: [`MockError`] maps scripted failures onto the production
//! [`ProviderError`] kinds.
//!
//! The mapping is deliberate. The router's retry, fallback and circuit-breaker logic
//! classifies by [`ProviderErrorKind`](craft_provider::ProviderErrorKind), so a mocked
//! failure must be the *same kind* a real adapter would produce:
//!
//! | `MockError`                   | `ProviderErrorKind`     | HTTP status | retryable |
//! |-------------------------------|-------------------------|-------------|-----------|
//! | `Authentication`              | `Authentication`        | 401         | no        |
//! | `Authorization`               | `Authorization`         | 403         | no        |
//! | `InvalidRequest`              | `InvalidRequest`        | 400         | no        |
//! | `RateLimited { retry_after }` | `RateLimited`           | 429         | yes       |
//! | `ContextLengthExceeded`       | `ContextLengthExceeded` | 400         | no        |
//! | `ModelNotFound`               | `ModelNotFound`         | 404         | no        |
//! | `Server { status }`           | `Server`                | `status`    | yes       |
//! | `Network`                     | `Network`               | none        | yes       |
//! | `Timeout`                     | `Timeout`               | none        | yes       |
//! | `ResponseParse`               | `ResponseParse`         | none        | no        |
//! | `StreamInterrupted`           | `StreamInterrupted`     | none        | yes       |
//! | `Cancelled`                   | `Cancelled`             | none        | no        |
//! | `Unsupported { .. }`          | `Unsupported`           | none        | no        |
//!
//! # Provider vs transport vs runtime
//!
//! `MockedProvider` sits *above* the HTTP transport, so it only ever produces
//! [`ProviderError`] (what an adapter hands to the runtime). A transport-level failure
//! is simulated by the adapter's interpretation of it: `Network` and `Timeout` are
//! what `From<TransportError> for ProviderError` yields for connect/I-O failures and
//! elapsed timeouts. To script an exact transport failure use
//! [`MockError::from_transport`]; to test the adapter's own mapping from raw HTTP use
//! `MockedTransport` instead. Runtime-originated conditions (caller cancellation, call
//! deadline) are produced by the mock itself from the
//! [`CallContext`](craft_provider::CallContext); they are not scripted failures.

use std::time::Duration;

use craft_domain::names::ProviderId;
use craft_provider::{ProviderError, TransportError};

/// A scripted failure. Convert with [`MockError::to_provider_error`].
///
/// ```
/// use std::time::Duration;
/// use craft_provider::ProviderErrorKind;
/// use craft_provider_testing::provider::MockError;
///
/// let e = MockError::RateLimited { retry_after: Some(Duration::from_secs(2)) }
///     .to_provider_error("mock");
/// assert!(matches!(e.kind(), ProviderErrorKind::RateLimited { .. }));
/// assert!(e.is_retryable());
/// assert_eq!(e.retry_after(), Some(Duration::from_secs(2)));
/// ```
#[derive(Debug, Clone, PartialEq)]
pub enum MockError {
    /// Credentials rejected (HTTP 401).
    Authentication,
    /// Credentials not permitted (HTTP 403).
    Authorization,
    /// Malformed request (HTTP 400).
    InvalidRequest,
    /// Throttled (HTTP 429) with an optional server-suggested wait.
    RateLimited {
        /// Suggested wait before retrying.
        retry_after: Option<Duration>,
    },
    /// Prompt too large for the model.
    ContextLengthExceeded,
    /// Unknown model (HTTP 404).
    ModelNotFound,
    /// Provider failure with the given HTTP status (for example 500, 503, 529).
    Server {
        /// HTTP status.
        status: u16,
    },
    /// Connection failure.
    Network,
    /// A timeout elapsed.
    Timeout,
    /// The response could not be parsed.
    ResponseParse,
    /// The stream ended before its terminal event.
    StreamInterrupted,
    /// The call was cancelled.
    Cancelled,
    /// The request needs a capability the provider lacks.
    Unsupported {
        /// Capability name, for example `"tool_calling"`.
        capability: String,
    },
    /// Any error value, used verbatim (the provider id is still attached when absent).
    Custom(ProviderError),
}

impl MockError {
    /// A failure derived from a [`TransportError`] exactly as the production
    /// `From<TransportError> for ProviderError` conversion does it.
    ///
    /// ```
    /// use craft_provider::{ProviderErrorKind, TransportError};
    /// use craft_provider_testing::provider::MockError;
    ///
    /// let e = MockError::from_transport(TransportError::Connect("refused".into()))
    ///     .to_provider_error("mock");
    /// assert_eq!(e.kind(), &ProviderErrorKind::Network);
    /// ```
    #[must_use]
    pub fn from_transport(e: TransportError) -> Self {
        Self::Custom(ProviderError::from(e))
    }

    /// Wraps an arbitrary [`ProviderError`] (used verbatim).
    #[must_use]
    pub fn custom(e: ProviderError) -> Self {
        Self::Custom(e)
    }

    /// Builds the production error. The message names the simulation and never
    /// carries request content; the provider id is attached like a real adapter does.
    ///
    /// ```
    /// use craft_provider::ProviderErrorKind;
    /// use craft_provider_testing::provider::MockError;
    ///
    /// let e = MockError::Server { status: 503 }.to_provider_error("mock");
    /// assert_eq!(e.kind(), &ProviderErrorKind::Server { status: 503 });
    /// assert_eq!(e.provider(), Some("mock"));
    /// ```
    #[must_use]
    pub fn to_provider_error(&self, provider: &str) -> ProviderError {
        const MSG: &str = "simulated by MockedProvider";
        let e = match self {
            Self::Authentication => ProviderError::authentication(MSG).with_status(401),
            Self::Authorization => ProviderError::authorization(MSG).with_status(403),
            Self::InvalidRequest => ProviderError::invalid_request(MSG).with_status(400),
            Self::RateLimited { retry_after } => {
                ProviderError::rate_limited(*retry_after, MSG).with_status(429)
            }
            Self::ContextLengthExceeded => {
                ProviderError::context_length_exceeded(MSG).with_status(400)
            }
            Self::ModelNotFound => ProviderError::model_not_found(MSG).with_status(404),
            Self::Server { status } => ProviderError::server(*status, MSG),
            Self::Network => ProviderError::network(MSG),
            Self::Timeout => ProviderError::timeout(MSG),
            Self::ResponseParse => ProviderError::response_parse(MSG),
            Self::StreamInterrupted => ProviderError::stream_interrupted(MSG),
            Self::Cancelled => ProviderError::cancelled(),
            Self::Unsupported { capability } => ProviderError::unsupported(capability, MSG),
            Self::Custom(e) => e.clone(),
        };
        e.with_provider(provider)
    }

    pub(crate) fn to_provider_error_for(&self, provider: &ProviderId, index: u64) -> ProviderError {
        let e = self.to_provider_error(provider.as_str());
        if e.request_id().is_some() || e.is_cancelled() {
            e
        } else {
            e.with_request_id(format!("mock-req-{index}"))
        }
    }
}

impl From<ProviderError> for MockError {
    fn from(e: ProviderError) -> Self {
        Self::Custom(e)
    }
}
