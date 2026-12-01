//! `MockedTransport`: a deterministic [`HttpTransport`] with no network listener.
//!
//! Hand it to a production adapter (for example
//! `OpenAiCompatibleProvider::builder().transport(Arc::new(mock.clone()))`), run the
//! adapter, then inspect the recorded requests. Use it to test request construction,
//! authentication headers, serialisation, response parsing, error mapping and streaming
//! parsing of **provider adapters**. Use
//! [`MockedProvider`](crate::provider) when the HTTP layer is irrelevant, and
//! [`MockedProviderServer`](crate::server) when the production HTTP client itself must
//! be exercised.
//!
//! # Contract with `HttpTransport`
//!
//! * `send` resolves when the scripted response *head* is available; bodies stream.
//! * `ctx.cancel` aborts a delayed head or a stalled/delayed body promptly
//!   ([`TransportError::Cancelled`]); dropping the body frees the (simulated)
//!   connection, which [`open_streams`](MockedTransport::open_streams) makes observable.
//! * `req.timeout` bounds the head delay ([`TransportError::Timeout`] `Response`),
//!   `req.idle_timeout` bounds silence between body chunks (`Idle`), `ctx.deadline`
//!   bounds everything (`Deadline`). All use `tokio::time`, so tests can run under
//!   `tokio::time::pause()`.
//! * Non-2xx statuses are ordinary responses.
//! * A request whose token is already cancelled, or whose deadline already passed,
//!   fails immediately and is **not** recorded: it never reached the "network".
//!
//! # Strict mode failures
//!
//! A request nothing can answer fails with `TransportError::Other` whose message starts
//! with `mock error:` and summarises the [`MockError`] (method and path only, never
//! query, headers or body). The full structured error is recorded and available from
//! [`mock_errors`](MockedTransport::mock_errors).
//!
//! # Concurrency
//!
//! See [`MockEngine`]: responses are assigned in arrival
//! order under one short critical section, never across an `.await`; matcher
//! expectations are tried in declaration order; ordered sequences are consumed FIFO,
//! each response exactly once.
//!
//! # Example
//!
//! ```
//! use std::sync::Arc;
//! use craft_provider::{CallContext, HttpRequest, HttpTransport};
//! use craft_provider_testing::transport::MockedTransport;
//! use serde_json::json;
//! use url::Url;
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! let transport = MockedTransport::builder()
//!     .expect_request()
//!         .method("POST")
//!         .path("/v1/chat/completions")
//!         .header("x-test", "1")
//!         .json_body_contains(json!({"model": "mock-model"}))
//!         .respond_with_json(200, json!({"id": "c1"}))
//!     .build();
//!
//! let shared: Arc<dyn HttpTransport> = Arc::new(transport.clone());
//! let req = HttpRequest::post_json(
//!     Url::parse("https://api.example.test/v1/chat/completions").unwrap(),
//!     json!({"model": "mock-model", "messages": []}),
//! )
//! .with_header("x-test", "1");
//! let response = shared.send(req, &CallContext::new()).await.unwrap();
//! assert_eq!(response.status, 200);
//!
//! transport.assert_request_count(1);
//! transport.assert_all_expectations_matched();
//! # }
//! ```

mod builder;

use std::fmt;

use async_trait::async_trait;
use bytes::Bytes;
use craft_provider::{
    CallContext, HttpRequest, HttpResponse, HttpTransport, TimeoutPhase, TransportError,
};
use futures::StreamExt;
use futures::stream::BoxStream;

pub use builder::MockedTransportBuilder;

use crate::common::{
    ExpectationStatus, Handled, IncomingRequest, MockEngine, MockError, Mode, PlayContext, Played,
    RecordedRequest, RequestMatcher, ResponseBody, ResponseKind, StepPlayer, StreamGuard,
    wait_for_head,
};

/// A deterministic, in-process [`HttpTransport`]. Cheap to clone; clones share state, so
/// keep one clone for inspection after handing another to the code under test.
///
/// Build one with [`MockedTransport::builder`]. See the [module docs](self).
#[derive(Clone)]
pub struct MockedTransport {
    engine: MockEngine,
}

impl fmt::Debug for MockedTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockedTransport")
            .field("engine", &self.engine)
            .finish()
    }
}

/// The `TransportError` a strict mock returns for a [`MockError`].
///
/// The message holds [`MockError::summary`] only: no query string, headers or body.
#[must_use]
pub fn transport_error_for(err: &MockError) -> TransportError {
    TransportError::Other(format!(
        "mock error: {} (see MockedTransport::mock_errors())",
        err.summary()
    ))
}

impl MockedTransport {
    /// Starts building a transport (strict mode, no expectations).
    #[must_use]
    pub fn builder() -> MockedTransportBuilder {
        MockedTransportBuilder::new()
    }

    pub(crate) fn from_engine(engine: MockEngine) -> Self {
        Self { engine }
    }

    /// The shared mock core, for APIs not re-exported here (for example
    /// `verify_request_matches`).
    #[must_use]
    pub fn engine(&self) -> &MockEngine {
        &self.engine
    }

    /// The configured mode.
    #[must_use]
    pub fn mode(&self) -> &Mode {
        self.engine.mode()
    }

    // ----- inspection ---------------------------------------------------------------

    /// All recorded requests in arrival order (since the last `clear_requests`).
    #[must_use]
    pub fn received_requests(&self) -> Vec<RecordedRequest> {
        self.engine.received_requests()
    }

    /// Number of recorded requests.
    #[must_use]
    pub fn request_count(&self) -> usize {
        self.engine.request_count()
    }

    /// The most recent recorded request.
    #[must_use]
    pub fn last_request(&self) -> Option<RecordedRequest> {
        self.engine.last_request()
    }

    /// Forgets recorded requests and errors. Sequence numbers keep counting; expectation
    /// progress is not reset.
    pub fn clear_requests(&self) {
        self.engine.clear_requests();
    }

    /// Requests no expectation answered (strict failures and permissive fallbacks).
    #[must_use]
    pub fn unmatched_requests(&self) -> Vec<RecordedRequest> {
        self.engine.unmatched_requests()
    }

    /// Progress of every expectation (the ordered shorthand sequence last).
    #[must_use]
    pub fn expectation_status(&self) -> Vec<ExpectationStatus> {
        self.engine.expectation_status()
    }

    /// Structured failures reported to callers (strict mode).
    #[must_use]
    pub fn mock_errors(&self) -> Vec<MockError> {
        self.engine.mock_errors()
    }

    /// Response bodies currently alive: streaming bodies created and not yet dropped.
    /// Zero after the code under test released every connection.
    #[must_use]
    pub fn open_streams(&self) -> usize {
        self.engine.open_streams()
    }

    /// Resolves when at least `n` requests are recorded; wrap in `tokio::time::timeout`.
    pub async fn wait_for_request_count(&self, n: usize) {
        self.engine.wait_for_request_count(n).await;
    }

    // ----- verification (Result) ----------------------------------------------------

    /// `Ok` when exactly `n` requests were recorded.
    ///
    /// # Errors
    /// [`MockError::CountMismatch`].
    pub fn verify_request_count(&self, n: usize) -> Result<(), MockError> {
        self.engine.verify_request_count(n)
    }

    /// `Ok` when every expectation reached its minimum.
    ///
    /// # Errors
    /// The first [`MockError::ExpectationNotMet`].
    pub fn verify_expectations(&self) -> Result<(), MockError> {
        self.engine.verify_expectations()
    }

    /// `Ok` when all expectations are met and no failure was reported.
    ///
    /// # Errors
    /// The first problem found.
    pub fn verify(&self) -> Result<(), MockError> {
        self.engine.verify()
    }

    /// `Ok` when the `index`-th request satisfies `matcher`.
    ///
    /// # Errors
    /// [`MockError::NoSuchRequest`] or [`MockError::RequestNotMatched`].
    pub fn verify_request_matches(
        &self,
        index: usize,
        matcher: &RequestMatcher,
    ) -> Result<(), MockError> {
        self.engine.verify_request_matches(index, matcher)
    }

    /// `Ok` when no streaming body was dropped before its script finished.
    ///
    /// # Errors
    /// [`MockError::StreamTerminatedUnexpectedly`].
    pub fn verify_streams_completed(&self) -> Result<(), MockError> {
        self.engine.verify_streams_completed()
    }

    // ----- assertions (panic with the redacted diagnostic) --------------------------

    /// Panics unless exactly `n` requests were recorded.
    pub fn assert_request_count(&self, n: usize) {
        self.engine.assert_request_count(n);
    }

    /// Panics, listing every unmet expectation, unless all reached their minimum.
    pub fn assert_all_expectations_matched(&self) {
        self.engine.assert_all_expectations_matched();
    }

    /// Panics if the transport ever failed a request (strict mode).
    pub fn assert_no_mock_errors(&self) {
        self.engine.assert_no_mock_errors();
    }

    /// Panics if any request went unanswered by an expectation.
    pub fn assert_no_unmatched_requests(&self) {
        self.engine.assert_no_unmatched_requests();
    }

    /// Panics if a streaming body was dropped before its script finished.
    pub fn assert_streams_completed(&self) {
        self.engine.assert_streams_completed();
    }

    /// Panics unless the `index`-th request satisfies `matcher`.
    pub fn assert_request_matches(&self, index: usize, matcher: &RequestMatcher) {
        self.engine.assert_request_matches(index, matcher);
    }
}

struct BodyState {
    player: StepPlayer,
    ctx: PlayContext,
    guard: StreamGuard,
}

fn body_stream(state: BodyState) -> BoxStream<'static, Result<Bytes, TransportError>> {
    futures::stream::unfold(state, |mut st| async move {
        match st.player.next(&st.ctx).await {
            Played::Chunk(b) => {
                if st.player.is_drained() {
                    st.guard.finish();
                }
                Some((Ok(b), st))
            }
            Played::Failed(f) => {
                st.guard.finish();
                Some((Err(f.to_transport_error()), st))
            }
            Played::End => {
                st.guard.finish();
                None
            }
        }
    })
    .boxed()
}

#[async_trait]
impl HttpTransport for MockedTransport {
    async fn send(
        &self,
        req: HttpRequest,
        ctx: &CallContext,
    ) -> Result<HttpResponse, TransportError> {
        if ctx.cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        if ctx
            .deadline
            .is_some_and(|d| tokio::time::Instant::now() >= d)
        {
            return Err(TransportError::Timeout(TimeoutPhase::Deadline));
        }
        let play = PlayContext::from_call(ctx, req.timeout, req.idle_timeout);
        let incoming = IncomingRequest::from_http(&req)?;
        let Handled { request, outcome } = self.engine.handle(incoming);
        let spec = outcome.map_err(|e| transport_error_for(&e))?;

        wait_for_head(spec.delay(), &play)
            .await
            .map_err(|f| f.to_transport_error())?;

        match spec.kind().clone() {
            ResponseKind::Fail(f) => Err(f.to_transport_error()),
            ResponseKind::Reply {
                status,
                headers,
                body,
            } => match body {
                ResponseBody::Empty => Ok(HttpResponse::from_bytes(status, headers, Bytes::new())),
                ResponseBody::Bytes(b) => Ok(HttpResponse::from_bytes(status, headers, b)),
                ResponseBody::Stream(steps) => {
                    let guard = self.engine.track_stream(request.sequence());
                    let state = BodyState {
                        player: StepPlayer::new(steps),
                        ctx: play,
                        guard,
                    };
                    Ok(HttpResponse::new(status, headers, body_stream(state)))
                }
            },
        }
    }
}
