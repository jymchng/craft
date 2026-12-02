//! `MockedProviderServer`: a real loopback HTTP server that emulates provider APIs.
//!
//! Point a production adapter's `base_url` at it and the **real**
//! [`ReqwestTransport`](craft_provider::ReqwestTransport) and the real adapter run end to
//! end over a socket: URL construction, headers, serialisation, response parsing,
//! streaming, error mapping, timeouts and cancellation. Use
//! [`MockedTransport`](crate::transport::MockedTransport) when no socket is needed and
//! [`MockedProvider`](crate::provider) when HTTP is irrelevant.
//!
//! The matching, sequencing, recording, strict/permissive and redaction semantics are
//! exactly those of [`MockedTransport`](crate::transport::MockedTransport): both are
//! front ends of the same [`MockEngine`](crate::common::MockEngine).
//!
//! # Example: the real OpenAI adapter against the server
//!
//! ```
//! use std::sync::Arc;
//! use craft_domain::names::ModelId;
//! use craft_provider::{CallContext, ChatRequest, Message, OpenAiCompatibleProvider, Provider,
//!     ReqwestTransport};
//! use craft_provider_testing::server::MockedProviderServer;
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! let server = MockedProviderServer::builder()
//!     .openai()
//!     .require_api_key("test-key")
//!     .respond_with_text("Hello from the mock!")
//!     .build()
//!     .await
//!     .unwrap();
//!
//! let provider = OpenAiCompatibleProvider::builder()
//!     .api_key("test-key")
//!     .base_url(server.openai_base_url())
//!     .transport(Arc::new(ReqwestTransport::new().unwrap()))
//!     .build()
//!     .unwrap();
//! let request = ChatRequest::new(ModelId::new("mock-model").unwrap(), vec![Message::user("hi")]);
//! let reply = provider.complete(request, &CallContext::new()).await.unwrap();
//! assert_eq!(reply.text(), "Hello from the mock!");
//!
//! server.assert_request_count(1);
//! server.request(0)
//!     .assert_method("POST")
//!     .assert_path("/v1/chat/completions")
//!     .assert_bearer_token("test-key")
//!     .assert_model("mock-model")
//!     .assert_messages_contain("user", "hi");
//! server.assert_all_expectations_matched();
//! server.shutdown().await;
//! # }
//! ```
//!
//! # Lifecycle
//!
//! * [`build`](MockedProviderServerBuilder::build) binds `127.0.0.1:0` (an ephemeral
//!   port, so parallel tests never collide) and starts one supervisor task. A
//!   non-loopback bind is refused unless
//!   [`dangerously_allow_non_loopback_bind`](MockedProviderServerBuilder::dangerously_allow_non_loopback_bind)
//!   is called. Bind failures are a structured [`ServerError::Bind`].
//! * [`shutdown`](MockedProviderServer::shutdown) is the explicit, graceful stop: it
//!   closes the listener (the port is free again), lets in-flight exchanges finish for
//!   the grace period, then cancels and aborts what is left, and returns only when
//!   **every** spawned task has ended ([`TaskMonitor::live`] is `0`). It is idempotent.
//! * **Dropping the handle without `shutdown`** cancels the server's tokens and aborts
//!   the supervisor task synchronously and without blocking; the supervisor's `JoinSet`
//!   aborts all connection tasks when it is dropped. Abort takes effect when the runtime
//!   next schedules those tasks, so the listening port is released *shortly after* the
//!   drop (on the runtime's next turn), not inside `drop` itself, and `Drop` never
//!   panics, even outside a runtime. In-flight exchanges end as
//!   [`ExchangeOutcome::ServerShutdown`]. Prefer `shutdown().await` when a test needs
//!   to know that everything has ended.
//! * There is no global state: every server owns its engine, log and tasks.
//!
//! # Concurrency
//!
//! Requests are handled concurrently, one connection task each. A request enters the
//! engine's single critical section once its head and body were read; that order is the
//! *arrival order*, which fixes sequence numbers and which scripted answer each request
//! gets (see [`MockEngine`](crate::common::MockEngine)). Delays and streaming happen
//! afterwards and never change who got what.
//!
//! # Wire behaviour
//!
//! * `ResponseSpec` bodies are sent as scripted. A streamed body is pulled from the script
//!   only as fast as the client reads it (no whole-stream buffering); every chunk is
//!   flushed separately.
//! * `text/event-stream` responses get `Cache-Control: no-cache`.
//! * A [`StreamStep::Error`](crate::common::StreamStep::Error) aborts the connection
//!   mid-body (the client sees a transport error, not a clean EOF); running out of steps
//!   is a clean close (truncation).
//! * A [`ResponseSpec::error`](crate::common::ResponseSpec::error) closes the connection
//!   before any response head, whatever the [`TransportFailure`](crate::common::TransportFailure)
//!   variant; a server cannot emulate a refused connection or a client-side timeout
//!   other than by delaying ([`ResponseSpec::delayed`](crate::common::ResponseSpec::delayed))
//!   or hanging ([`StreamStep::Hang`](crate::common::StreamStep::Hang)).
//! * A client that disconnects mid-response is detected: the body is dropped, the script
//!   stops, and the exchange ends as [`ExchangeOutcome::ClientDisconnected`]
//!   ([`wait_for_outcome`](MockedProviderServer::wait_for_outcome)); the engine reports
//!   the dropped body through
//!   [`interrupted_streams`](MockedProviderServer::interrupted_streams).
//!
//! # Security
//!
//! Loopback by default; dummy keys only; request bodies are never printed (diagnostics
//! show lengths unless opted in) and credentials are redacted everywhere; the configured
//! API key is never part of any `Debug`/`Display` output or answer body.

mod assertions;
mod builder;
pub mod emulation;
mod error;
mod path;
mod service;
mod state;

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;

pub use assertions::{AssertionError, RequestAssertions};
pub use builder::{
    DEFAULT_MAX_REQUEST_BODY, DEFAULT_MODEL, DEFAULT_SHUTDOWN_GRACE, DEFAULT_UNMATCHED_STATUS,
    MockedProviderServerBuilder,
};
pub use emulation::Dialect;
pub use error::ServerError;
pub use path::{PathParams, PathPattern};
pub use service::SupervisorReport;
pub use state::{Exchange, ExchangeOutcome, TaskMonitor};

use crate::common::{ExpectationStatus, MockEngine, MockError, RecordedRequest, RequestMatcher};
use service::Shared;

/// What [`MockedProviderServer::shutdown`] observed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShutdownReport {
    /// `true` when every in-flight exchange finished within the grace period; `false`
    /// when the grace period expired and the rest was cancelled and aborted.
    pub graceful: bool,
    /// Connection tasks aborted at the end of the grace period.
    pub connections_aborted: usize,
    /// Connection tasks that panicked (for example a panicking response function).
    pub connection_panics: usize,
    /// `accept()` failures during the server's life.
    pub accept_errors: usize,
}

/// A running mock provider server. See the [module docs](self).
///
/// Not `Clone`: the handle owns the server's lifetime. Share it by reference (it is
/// `Sync`) or in an `Arc`. Inspection methods keep working after `shutdown`.
pub struct MockedProviderServer {
    shared: Arc<Shared>,
    supervisor: AsyncMutex<Option<JoinHandle<SupervisorReport>>>,
    final_report: std::sync::Mutex<Option<ShutdownReport>>,
    grace: Duration,
    dialect: Option<Dialect>,
}

impl fmt::Debug for MockedProviderServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockedProviderServer")
            .field("addr", &self.shared.addr)
            .field("dialect", &self.dialect)
            .field("requests", &self.shared.engine.request_count())
            .field("live_tasks", &self.shared.tasks.live())
            .finish()
    }
}

impl MockedProviderServer {
    /// Starts building a server (strict mode, loopback, ephemeral port).
    #[must_use]
    pub fn builder() -> MockedProviderServerBuilder {
        MockedProviderServerBuilder::new()
    }

    pub(crate) fn from_parts(
        shared: Arc<Shared>,
        supervisor: JoinHandle<SupervisorReport>,
        grace: Duration,
        dialect: Option<Dialect>,
    ) -> Self {
        Self {
            shared,
            supervisor: AsyncMutex::new(Some(supervisor)),
            final_report: std::sync::Mutex::new(None),
            grace,
            dialect,
        }
    }

    // ----- addresses ----------------------------------------------------------------

    /// The address the listener is bound to (with the real port).
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.shared.addr
    }

    /// `http://127.0.0.1:PORT` (a client-usable address: an unspecified bind address is
    /// reported as the matching loopback address).
    #[must_use]
    pub fn base_url(&self) -> String {
        let a = self.shared.addr;
        let ip = if a.ip().is_unspecified() {
            match a.ip() {
                IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
                IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
            }
        } else {
            a.ip()
        };
        format!("http://{}", SocketAddr::new(ip, a.port()))
    }

    /// `base_url()` + `path` (`path` should start with `/`).
    #[must_use]
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url())
    }

    /// The base URL for `OpenAiCompatibleProvider::base_url`: `…/v1`.
    #[must_use]
    pub fn openai_base_url(&self) -> String {
        self.url("/v1")
    }

    /// The base URL for `AnthropicProvider::base_url`: `…/v1`.
    #[must_use]
    pub fn anthropic_base_url(&self) -> String {
        self.url("/v1")
    }

    /// The provider preset in use, if any.
    #[must_use]
    pub fn dialect(&self) -> Option<Dialect> {
        self.dialect
    }

    // ----- lifecycle ------------------------------------------------------------------

    /// Stops the server gracefully within the configured grace period (default 5 s).
    /// See [`shutdown_within`](Self::shutdown_within).
    pub async fn shutdown(&self) -> ShutdownReport {
        self.shutdown_within(self.grace).await
    }

    /// Stops the server.
    ///
    /// 1. The listener is closed (new connections are refused; the port is free).
    /// 2. Idle keep-alive connections close; in-flight exchanges may finish for up to
    ///    `grace`.
    /// 3. Whatever is left is cancelled (scripted waits end) and its tasks are aborted.
    ///
    /// Returns when **all** spawned tasks have ended. Idempotent: later calls return the
    /// first call's report immediately. Exchanges cut short by step 3 end as
    /// [`ExchangeOutcome::ServerShutdown`].
    pub async fn shutdown_within(&self, grace: Duration) -> ShutdownReport {
        let mut slot = self.supervisor.lock().await;
        let Some(mut handle) = slot.take() else {
            return self
                .final_report
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
                .unwrap_or_default();
        };
        self.shared.stop.cancel();
        let (joined, graceful) = match tokio::time::timeout(grace, &mut handle).await {
            Ok(r) => (r, true),
            Err(_elapsed) => {
                self.shared.hard.cancel();
                (handle.await, false)
            }
        };
        let supervisor = joined.unwrap_or_default();
        let report = ShutdownReport {
            graceful,
            connections_aborted: supervisor.connections_aborted,
            connection_panics: supervisor.connection_panics,
            accept_errors: supervisor.accept_errors,
        };
        *self
            .final_report
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(report.clone());
        report
    }

    /// Counts the server's live tasks; stays valid after `shutdown` or drop, so a test
    /// can prove nothing leaked.
    #[must_use]
    pub fn task_monitor(&self) -> TaskMonitor {
        self.shared.tasks.clone()
    }

    /// `accept()` failures so far.
    #[must_use]
    pub fn accept_errors(&self) -> usize {
        self.shared.accept_errors.load(Ordering::SeqCst)
    }

    /// TCP connections accepted so far. With HTTP/1.1 keep-alive, N sequential calls
    /// through one pooled client should need one connection; a count that grows with
    /// N means the client did not return its connection to the pool (for example
    /// because it stopped reading a body before its end).
    #[must_use]
    pub fn accepted_connections(&self) -> usize {
        self.shared.connections_accepted.load(Ordering::SeqCst)
    }

    // ----- inspection -------------------------------------------------------------------

    /// The shared mock core (for APIs not re-exported here).
    #[must_use]
    pub fn engine(&self) -> &MockEngine {
        &self.shared.engine
    }

    /// All recorded requests in arrival order (since the last `clear_requests`).
    #[must_use]
    pub fn received_requests(&self) -> Vec<RecordedRequest> {
        self.shared.engine.received_requests()
    }

    /// Number of recorded requests.
    #[must_use]
    pub fn request_count(&self) -> usize {
        self.shared.engine.request_count()
    }

    /// The most recent recorded request.
    #[must_use]
    pub fn last_request(&self) -> Option<RecordedRequest> {
        self.shared.engine.last_request()
    }

    /// Forgets recorded requests, recorded errors and exchange outcomes. Sequence numbers
    /// keep counting and expectation progress is not reset.
    pub fn clear_requests(&self) {
        self.shared.engine.clear_requests();
        self.shared.log.clear();
    }

    /// Requests no expectation answered (strict failures and permissive fallbacks).
    #[must_use]
    pub fn unmatched_requests(&self) -> Vec<RecordedRequest> {
        self.shared.engine.unmatched_requests()
    }

    /// Progress of every expectation, in declaration order.
    #[must_use]
    pub fn expectation_status(&self) -> Vec<ExpectationStatus> {
        self.shared.engine.expectation_status()
    }

    /// The label of the route that answered `request`, or `None` when it was unmatched.
    #[must_use]
    pub fn matched_route(&self, request: &RecordedRequest) -> Option<String> {
        let id = request.matched_expectation()?;
        self.expectation_status()
            .into_iter()
            .find(|s| s.id == id)
            .map(|s| s.label)
    }

    /// Structured failures reported to clients (strict mode).
    #[must_use]
    pub fn mock_errors(&self) -> Vec<MockError> {
        self.shared.engine.mock_errors()
    }

    /// Sequence numbers of streamed bodies dropped before their script finished: the
    /// client went away (or the server stopped) mid-stream.
    #[must_use]
    pub fn interrupted_streams(&self) -> Vec<u64> {
        self.shared.engine.interrupted_streams()
    }

    /// Streamed bodies currently alive (zero once every client released its connection).
    #[must_use]
    pub fn open_streams(&self) -> usize {
        self.shared.engine.open_streams()
    }

    /// What the server knows about request `sequence` beyond the recording: the status
    /// sent and how the exchange ended.
    #[must_use]
    pub fn exchange(&self, sequence: u64) -> Option<Exchange> {
        self.shared.log.get(sequence)
    }

    /// Every tracked exchange in sequence order.
    #[must_use]
    pub fn exchanges(&self) -> Vec<Exchange> {
        self.shared.log.all()
    }

    /// Resolves once at least one request is recorded (since the last `clear_requests`)
    /// and returns the first one. Notification based, no polling; wrap in
    /// `tokio::time::timeout` to bound the wait.
    pub async fn wait_for_request(&self) -> Option<RecordedRequest> {
        self.wait_for_request_count(1).await;
        self.shared.engine.request_at(0)
    }

    /// Resolves once at least `n` requests are recorded. Never misses requests that
    /// arrived before the call.
    pub async fn wait_for_request_count(&self, n: usize) {
        self.shared.engine.wait_for_request_count(n).await;
    }

    /// Resolves once request `sequence` ended with `outcome` (immediately if it already
    /// did). Never resolves for a sequence number that does not occur or ends otherwise:
    /// wrap in `tokio::time::timeout`.
    pub async fn wait_for_outcome(&self, sequence: u64, outcome: ExchangeOutcome) -> Exchange {
        self.shared
            .log
            .wait_for(sequence, |e| e.outcome == outcome)
            .await
    }

    /// Resolves once request `sequence` ended in any way.
    pub async fn wait_until_finished(&self, sequence: u64) -> Exchange {
        self.shared
            .log
            .wait_for(sequence, |e| e.outcome.is_final())
            .await
    }

    // ----- verification (Result) -----------------------------------------------------

    /// `Ok` when exactly `n` requests were recorded.
    ///
    /// # Errors
    /// [`MockError::CountMismatch`].
    pub fn verify_request_count(&self, n: usize) -> Result<(), MockError> {
        self.shared.engine.verify_request_count(n)
    }

    /// `Ok` when every expectation reached its minimum.
    ///
    /// # Errors
    /// The first [`MockError::ExpectationNotMet`].
    pub fn verify_expectations(&self) -> Result<(), MockError> {
        self.shared.engine.verify_expectations()
    }

    /// `Ok` when all expectations are met and no failure was reported.
    ///
    /// # Errors
    /// The first problem found.
    pub fn verify(&self) -> Result<(), MockError> {
        self.shared.engine.verify()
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
        self.shared.engine.verify_request_matches(index, matcher)
    }

    // ----- assertions (panic with the redacted diagnostic) -------------------------------

    /// Panics unless exactly `n` requests were recorded.
    pub fn assert_request_count(&self, n: usize) {
        self.shared.engine.assert_request_count(n);
    }

    /// Panics, listing every unmet expectation, unless all reached their minimum.
    pub fn assert_all_expectations_matched(&self) {
        self.shared.engine.assert_all_expectations_matched();
    }

    /// Panics if the server ever failed a request (strict mode).
    pub fn assert_no_mock_errors(&self) {
        self.shared.engine.assert_no_mock_errors();
    }

    /// Panics if any request went unanswered by an expectation.
    pub fn assert_no_unmatched_requests(&self) {
        self.shared.engine.assert_no_unmatched_requests();
    }

    /// Panics unless the `index`-th request satisfies `matcher`.
    pub fn assert_request_matches(&self, index: usize, matcher: &RequestMatcher) {
        self.shared.engine.assert_request_matches(index, matcher);
    }

    /// Panics if a streamed body was dropped before its script finished (a client
    /// disconnected or the server stopped mid-stream).
    pub fn assert_streams_completed(&self) {
        self.shared.engine.assert_streams_completed();
    }

    /// Assertions on the `index`-th recorded request (arrival order since the last
    /// `clear_requests`). The view is a snapshot; a missing request makes every
    /// assertion on it fail with a clear message.
    #[must_use]
    pub fn request(&self, index: usize) -> RequestAssertions {
        RequestAssertions::new(
            self.shared.engine.request_at(index),
            index,
            self.shared.engine.request_count(),
            self.shared.engine.diagnostics().clone(),
        )
    }

    /// Assertions on the most recent request.
    #[must_use]
    pub fn last(&self) -> RequestAssertions {
        let n = self.shared.engine.request_count();
        self.request(n.saturating_sub(1))
    }

    /// Panics unless the recorded requests contain, as a subsequence in arrival order, a
    /// request matching each of `matchers` (each matcher consumes one request; other
    /// requests may be interleaved).
    pub fn assert_requests_in_order(&self, matchers: &[RequestMatcher]) {
        if let Err(e) = self.check_requests_in_order(matchers) {
            panic!("{e}");
        }
    }

    /// Like [`assert_requests_in_order`](Self::assert_requests_in_order), returning the
    /// failure instead of panicking.
    ///
    /// # Errors
    /// [`AssertionError`] naming the first matcher that no later request satisfies.
    pub fn check_requests_in_order(
        &self,
        matchers: &[RequestMatcher],
    ) -> Result<(), AssertionError> {
        assertions::check_in_order(&self.shared.engine, matchers)
    }

    /// Panics unless exactly `n` recorded requests satisfy `matcher`.
    pub fn assert_request_count_matching(&self, matcher: &RequestMatcher, n: usize) {
        let actual = self
            .received_requests()
            .iter()
            .filter(|r| matcher.matches(r))
            .count();
        assert!(
            actual == n,
            "expected {n} request(s) matching `{}`, found {actual} of {} recorded",
            matcher.describe(),
            self.request_count()
        );
    }
}

impl Drop for MockedProviderServer {
    /// Cancels the server's tokens and aborts the supervisor task. Never blocks, never
    /// panics, works outside a runtime. The port is released when the runtime next
    /// schedules the aborted tasks; see the [module docs](self#lifecycle).
    fn drop(&mut self) {
        self.shared.stop.cancel();
        self.shared.hard.cancel();
        if let Ok(mut slot) = self.supervisor.try_lock()
            && let Some(handle) = slot.take()
        {
            handle.abort();
        }
    }
}
