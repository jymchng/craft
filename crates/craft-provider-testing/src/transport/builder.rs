//! [`MockedTransportBuilder`].

use std::fmt;
use std::sync::Arc;

use bytes::Bytes;
use serde_json::Value;

use super::MockedTransport;
use crate::common::{
    Clock, Diagnostics, Expectation, ExpectationBuilder, ExpectationSink, MockEngineBuilder, Mode,
    OnExhausted, ResponseSpec, SseEvent, StreamStep, TransportFailure,
};

/// Builds a [`MockedTransport`].
///
/// Two ways to define responses, which can be mixed:
///
/// * **Matcher expectations**: `.expect_request()` + matcher methods +
///   `.respond_with_*()` (see [`ExpectationBuilder`]). Tried first, in declaration order.
/// * **Ordered shorthand**: `.respond_with_json(..)` etc. directly on this builder append
///   to one anonymous sequence that answers any request not claimed by an expectation,
///   FIFO (one response per request).
///
/// Unanswerable requests fail in **strict** mode (the default) or receive a fallback in
/// **permissive** mode. See [`MockEngine`](crate::common::MockEngine) for the exact
/// selection algorithm and concurrency contract.
///
/// # Example
///
/// ```
/// use craft_provider_testing::transport::MockedTransport;
/// use craft_provider_testing::common::{ResponseSpec, TransportFailure};
/// use serde_json::json;
///
/// let transport = MockedTransport::builder()
///     // matcher expectation: answered first when it matches
///     .expect_request().method("GET").path("/v1/models")
///         .respond_with_json(200, json!({"data": []}))
///     // ordered shorthand: first request gets a 429, the second a 200
///     .respond_with_json(429, json!({"error": "rate limited"}))
///     .respond_with_json(200, json!({"ok": true}))
///     .build();
/// assert_eq!(transport.expectation_status().len(), 2);
/// ```
pub struct MockedTransportBuilder {
    engine: MockEngineBuilder,
}

impl fmt::Debug for MockedTransportBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockedTransportBuilder")
            .field("engine", &self.engine)
            .finish()
    }
}

impl Default for MockedTransportBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ExpectationSink for MockedTransportBuilder {
    fn add_expectation(mut self, expectation: Expectation) -> Self {
        self.engine = self.engine.expect(expectation);
        self
    }
}

impl MockedTransportBuilder {
    /// A strict builder with no expectations.
    #[must_use]
    pub fn new() -> Self {
        Self {
            engine: MockEngineBuilder::new(),
        }
    }

    /// Starts a request expectation; finish it with one of the `respond_with_*` methods.
    #[must_use]
    pub fn expect_request(self) -> ExpectationBuilder<Self> {
        ExpectationBuilder::new(self)
    }

    /// Adds a fully built [`Expectation`].
    #[must_use]
    pub fn expect(self, expectation: Expectation) -> Self {
        self.add_expectation(expectation)
    }

    /// Appends `spec` to the ordered shorthand sequence.
    #[must_use]
    pub fn respond_with(mut self, spec: ResponseSpec) -> Self {
        self.engine = self.engine.respond(spec);
        self
    }

    /// Appends a JSON response to the ordered sequence.
    #[must_use]
    pub fn respond_with_json(self, status: u16, body: Value) -> Self {
        self.respond_with(ResponseSpec::json(status, body))
    }

    /// Appends a text response to the ordered sequence.
    #[must_use]
    pub fn respond_with_text(self, status: u16, body: impl Into<String>) -> Self {
        self.respond_with(ResponseSpec::text(status, body))
    }

    /// Appends a raw-bytes response to the ordered sequence.
    #[must_use]
    pub fn respond_with_raw(self, status: u16, body: impl Into<Bytes>) -> Self {
        self.respond_with(ResponseSpec::raw(status, body))
    }

    /// Appends an empty response to the ordered sequence.
    #[must_use]
    pub fn respond_with_empty(self, status: u16) -> Self {
        self.respond_with(ResponseSpec::empty(status))
    }

    /// Appends an SSE response to the ordered sequence.
    #[must_use]
    pub fn respond_with_sse<I, E>(self, events: I) -> Self
    where
        I: IntoIterator<Item = E>,
        E: Into<SseEvent>,
    {
        self.respond_with(ResponseSpec::sse(events))
    }

    /// Appends a scripted streaming response to the ordered sequence.
    #[must_use]
    pub fn respond_with_stream(self, status: u16, steps: Vec<StreamStep>) -> Self {
        self.respond_with(ResponseSpec::stream(status, steps))
    }

    /// Appends a transport failure to the ordered sequence.
    #[must_use]
    pub fn respond_with_error(self, failure: TransportFailure) -> Self {
        self.respond_with(ResponseSpec::error(failure))
    }

    /// What the ordered shorthand sequence does after its last response (default: the
    /// next request is an error in strict mode).
    #[must_use]
    pub fn ordered_on_exhausted(mut self, policy: OnExhausted) -> Self {
        self.engine = self.engine.ordered_on_exhausted(policy);
        self
    }

    /// Strict mode (the default): unanswerable requests fail.
    #[must_use]
    pub fn strict(mut self) -> Self {
        self.engine = self.engine.mode(Mode::Strict);
        self
    }

    /// Permissive mode with the default fallback (`404` JSON error body).
    #[must_use]
    pub fn permissive(mut self) -> Self {
        self.engine = self.engine.mode(Mode::permissive());
        self
    }

    /// Permissive mode: unanswerable requests receive `fallback`.
    #[must_use]
    pub fn permissive_with(mut self, fallback: ResponseSpec) -> Self {
        self.engine = self.engine.mode(Mode::Permissive { fallback });
        self
    }

    /// Replaces the clock behind `RecordedRequest::received_at`.
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.engine = self.engine.clock(clock);
        self
    }

    /// Replaces the diagnostics policy (for example [`Diagnostics::with_bodies`]).
    #[must_use]
    pub fn diagnostics(mut self, diagnostics: Diagnostics) -> Self {
        self.engine = self.engine.diagnostics(diagnostics);
        self
    }

    /// Registers the dummy secret handed to the code under test so diagnostics scrub it
    /// wherever it appears.
    #[must_use]
    pub fn redact_secret(mut self, secret: &str) -> Self {
        self.engine = self.engine.register_secret(secret);
        self
    }

    /// Builds the transport.
    #[must_use]
    pub fn build(self) -> MockedTransport {
        MockedTransport::from_engine(self.engine.build())
    }
}
