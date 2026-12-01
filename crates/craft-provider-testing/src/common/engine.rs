//! The transport-agnostic mock core: record, match, select, verify.
//!
//! [`MockEngine`] is what [`MockedTransport`](crate::transport::MockedTransport) and the
//! HTTP-server layer share. A front end converts what it received into an
//! [`IncomingRequest`], calls [`MockEngine::handle`], and plays the returned
//! [`ResponseSpec`] (see [`playback`](crate::common::playback)).
//!
//! # Concurrency semantics
//!
//! * `handle` takes one `std::sync::Mutex` for a short, **non-async** critical section.
//!   Inside it the engine assigns the next sequence number, stamps the clock, records the
//!   request, selects an expectation and consumes one response. The lock is never held
//!   across an `.await`, and user code (response functions) runs after it is released.
//! * *Arrival order* is the order in which concurrent `handle` calls acquire that lock.
//!   Sequence numbers are unique and gap-free in arrival order, and every response of an
//!   ordered sequence is handed out exactly once, FIFO.
//! * Selection is deterministic given arrival order: expectations are tried in
//!   declaration order and the first non-exhausted, non-blocked match wins.
//!   Response *delays* are applied after assignment, so a slow response never changes
//!   which request received which response.
//! * `std::sync::Mutex` poisoning is ignored (the state is always left consistent before
//!   user code runs), so a panicking test thread cannot wedge other tests.
//!
//! # Selection algorithm
//!
//! For a request, in order:
//!
//! 1. Explicit expectations in declaration order: the first that matches, is not
//!    exhausted ([`Times`] maximum / sequence length) and is not
//!    blocked by `in_sequence` ordering is **selected**.
//! 2. Otherwise the ordered shorthand sequence (responses added without a matcher), if
//!    any, and if it still has responses.
//! 3. Otherwise a failure, chosen by priority: a matching expectation that is exhausted
//!    ([`MockError::SequenceExhausted`]); a matching expectation blocked by ordering
//!    ([`MockError::OutOfSequence`]); an exhausted shorthand sequence
//!    ([`MockError::SequenceExhausted`]); no match at all
//!    ([`MockError::UnexpectedRequest`]).
//!
//! In **strict** mode a failure is recorded (see [`MockEngine::mock_errors`]) and
//! returned. In **permissive** mode the configured fallback response is returned instead
//! and no error is recorded; the request stays visible via
//! [`MockEngine::unmatched_requests`].

use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

use super::clock::{Clock, TokioClock};
use super::diagnostics::Diagnostics;
use super::error::{ExpectationMismatch, MockError, SequenceViolation};
use super::expectation::{
    Expectation, ExpectationId, ExpectationSink, ExpectationStatus, Responder, ResponseFn, Times,
};
use super::matcher::{MatchOutcome, RequestMatcher};
use super::request::{IncomingRequest, RecordedRequest};
use super::response::ResponseSpec;
use super::sequence::{OnExhausted, ResponseSequence};

/// How the engine treats requests no expectation can answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Unanswerable requests fail with a [`MockError`] (the default).
    Strict,
    /// Unanswerable requests get `fallback`; they are still recorded as unmatched.
    Permissive {
        /// The response for unanswerable requests.
        fallback: ResponseSpec,
    },
}

impl Mode {
    /// A permissive mode whose fallback is `404` with a small JSON error body.
    #[must_use]
    pub fn permissive() -> Self {
        Self::Permissive {
            fallback: ResponseSpec::json(
                404,
                serde_json::json!({"error": "no mock response configured"}),
            ),
        }
    }
}

/// Maximum number of near-miss expectations listed in an `UnexpectedRequest` error.
const MAX_NEAREST: usize = 5;

/// Builds a [`MockEngine`]. Front ends wrap it in their own fluent builder.
///
/// # Example
///
/// ```
/// use craft_provider_testing::common::{
///     Expectation, IncomingRequest, MockEngine, RequestMatcher, Responder, ResponseSpec,
/// };
/// use serde_json::json;
///
/// let engine = MockEngine::builder()
///     .expect(Expectation::new(
///         RequestMatcher::new().method("GET").path("/ping"),
///         Responder::Single(ResponseSpec::json(200, json!({"pong": true}))),
///     ))
///     .build();
///
/// let handled = engine.handle(IncomingRequest::parse("GET", "http://x.test/ping").unwrap());
/// assert_eq!(handled.outcome.unwrap().status(), Some(200));
/// assert_eq!(engine.request_count(), 1);
/// engine.assert_all_expectations_matched();
/// ```
pub struct MockEngineBuilder {
    expectations: Vec<Expectation>,
    ordered: Vec<ResponseSpec>,
    ordered_policy: OnExhausted,
    mode: Mode,
    clock: Arc<dyn Clock>,
    diagnostics: Diagnostics,
}

impl fmt::Debug for MockEngineBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockEngineBuilder")
            .field("expectations", &self.expectations.len())
            .field("ordered_responses", &self.ordered.len())
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

impl Default for MockEngineBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ExpectationSink for MockEngineBuilder {
    fn add_expectation(mut self, expectation: Expectation) -> Self {
        self.expectations.push(expectation);
        self
    }
}

impl MockEngineBuilder {
    /// Strict mode, [`TokioClock`], default [`Diagnostics`], no expectations.
    #[must_use]
    pub fn new() -> Self {
        Self {
            expectations: Vec::new(),
            ordered: Vec::new(),
            ordered_policy: OnExhausted::Error,
            mode: Mode::Strict,
            clock: Arc::new(TokioClock::new()),
            diagnostics: Diagnostics::new(),
        }
    }

    /// Starts a fluent expectation that returns to this builder when finished.
    #[must_use]
    pub fn expect_request(self) -> super::expectation::ExpectationBuilder<Self> {
        super::expectation::ExpectationBuilder::new(self)
    }

    /// Adds an expectation (declaration order matters).
    #[must_use]
    pub fn expect(self, expectation: Expectation) -> Self {
        self.add_expectation(expectation)
    }

    /// Appends a response to the ordered shorthand sequence: it answers any request not
    /// claimed by an explicit expectation, FIFO.
    #[must_use]
    pub fn respond(mut self, spec: ResponseSpec) -> Self {
        self.ordered.push(spec);
        self
    }

    /// What the ordered shorthand sequence does when it runs out (default: error).
    #[must_use]
    pub fn ordered_on_exhausted(mut self, policy: OnExhausted) -> Self {
        self.ordered_policy = policy;
        self
    }

    /// Sets the mode.
    #[must_use]
    pub fn mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    /// Replaces the clock used for `received_at`.
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Replaces the diagnostics policy.
    #[must_use]
    pub fn diagnostics(mut self, diagnostics: Diagnostics) -> Self {
        self.diagnostics = diagnostics;
        self
    }

    /// Registers an exact secret (for example the dummy API key handed to the code under
    /// test) so it is scrubbed from every rendered diagnostic. See
    /// [`Diagnostics::register_secret`].
    #[must_use]
    pub fn register_secret(self, secret: &str) -> Self {
        self.diagnostics.register_secret(secret);
        self
    }

    /// Builds the engine.
    #[must_use]
    pub fn build(self) -> MockEngine {
        let mut states: Vec<ExpectationState> = self
            .expectations
            .into_iter()
            .enumerate()
            .map(|(i, e)| ExpectationState::new(ExpectationId::new(i), e, false))
            .collect();
        if !self.ordered.is_empty() {
            let seq = ResponseSequence::new(self.ordered).on_exhausted(self.ordered_policy);
            let e = Expectation::new(RequestMatcher::new(), Responder::Sequence(seq))
                .label("ordered responses (any request)");
            states.push(ExpectationState::new(
                ExpectationId::new(states.len()),
                e,
                true,
            ));
        }
        let (count_tx, _) = watch::channel(0usize);
        MockEngine {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    next_sequence: 0,
                    requests: Vec::new(),
                    expectations: states,
                    errors: Vec::new(),
                    interrupted: Vec::new(),
                }),
                clock: self.clock,
                mode: self.mode,
                diagnostics: self.diagnostics,
                open_streams: AtomicUsize::new(0),
                count_tx,
            }),
        }
    }
}

struct ExpectationState {
    id: ExpectationId,
    expectation: Expectation,
    times: Times,
    label: String,
    catch_all: bool,
    calls: usize,
}

impl ExpectationState {
    fn new(id: ExpectationId, expectation: Expectation, catch_all: bool) -> Self {
        let times = expectation.effective_times();
        let label = expectation.display_label();
        Self {
            id,
            expectation,
            times,
            label,
            catch_all,
            calls: 0,
        }
    }

    fn is_exhausted(&self) -> bool {
        if self.times.is_exhausted_at(self.calls) {
            return true;
        }
        match &self.expectation.responder {
            Responder::Sequence(s) => s.select(self.calls).is_none(),
            Responder::Single(_) | Responder::Dynamic(_) => false,
        }
    }

    fn status(&self) -> ExpectationStatus {
        ExpectationStatus {
            id: self.id,
            label: self.label.clone(),
            times: self.times,
            calls: self.calls,
            in_sequence: self.expectation.in_sequence,
            catch_all: self.catch_all,
            exhausted: self.is_exhausted(),
        }
    }
}

struct State {
    next_sequence: u64,
    requests: Vec<RecordedRequest>,
    expectations: Vec<ExpectationState>,
    errors: Vec<MockError>,
    interrupted: Vec<u64>,
}

struct Shared {
    state: Mutex<State>,
    clock: Arc<dyn Clock>,
    mode: Mode,
    diagnostics: Diagnostics,
    open_streams: AtomicUsize,
    count_tx: watch::Sender<usize>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The result of [`MockEngine::handle`].
#[derive(Debug, Clone)]
pub struct Handled {
    /// The request as recorded (sequence number, timestamp, matched expectation).
    pub request: RecordedRequest,
    /// The response to play, or the failure to report.
    pub outcome: Result<ResponseSpec, MockError>,
}

enum Plan {
    Ready(ResponseSpec),
    Dynamic(ResponseFn),
    Fail(MockError),
}

enum Selection {
    Hit(usize),
    Miss(Miss),
}

enum Miss {
    Exhausted(usize),
    OutOfSequence {
        index: usize,
        blocked_by: usize,
        violation: SequenceViolation,
    },
    Unexpected,
}

/// The shared mock core. Cheap to clone; clones share all state.
///
/// See the [module docs](self) for the concurrency contract and the selection algorithm.
#[derive(Clone)]
pub struct MockEngine {
    shared: Arc<Shared>,
}

impl fmt::Debug for MockEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let st = self.shared.lock();
        f.debug_struct("MockEngine")
            .field("mode", &self.shared.mode)
            .field("expectations", &st.expectations.len())
            .field("requests", &st.requests.len())
            .field("errors", &st.errors.len())
            .finish()
    }
}

impl MockEngine {
    /// A builder (strict mode by default).
    #[must_use]
    pub fn builder() -> MockEngineBuilder {
        MockEngineBuilder::new()
    }

    /// The configured mode.
    #[must_use]
    pub fn mode(&self) -> &Mode {
        &self.shared.mode
    }

    /// The diagnostics policy used by the `assert_*` helpers.
    #[must_use]
    pub fn diagnostics(&self) -> &Diagnostics {
        &self.shared.diagnostics
    }

    /// Records `incoming` and selects its response. Never panics, never blocks beyond a
    /// short mutex hold, never awaits.
    #[must_use]
    pub fn handle(&self, incoming: IncomingRequest) -> Handled {
        let (request, plan) = self.record_and_select(incoming);
        let outcome = match plan {
            Plan::Ready(spec) => Ok(spec),
            Plan::Dynamic(f) => Ok(f(&request)),
            Plan::Fail(e) => Err(e),
        };
        Handled { request, outcome }
    }

    fn record_and_select(&self, incoming: IncomingRequest) -> (RecordedRequest, Plan) {
        let diag = &self.shared.diagnostics;
        let mut st = self.shared.lock();
        let sequence = st.next_sequence;
        st.next_sequence += 1;
        let mut request = incoming.record(sequence, self.shared.clock.now());

        let plan = match select(&st.expectations, &request) {
            Selection::Hit(i) => {
                let state = &mut st.expectations[i];
                let cursor = state.calls;
                state.calls += 1;
                request.matched_expectation = Some(state.id);
                match &state.expectation.responder {
                    Responder::Single(spec) => Plan::Ready(spec.clone()),
                    Responder::Sequence(seq) => match seq.select(cursor) {
                        Some(spec) => Plan::Ready(spec.clone()),
                        None => Plan::Fail(MockError::SequenceExhausted {
                            expectation: state.id,
                            label: state.label.clone(),
                            request: Box::new(request.clone()),
                        }),
                    },
                    Responder::Dynamic(f) => Plan::Dynamic(Arc::clone(f)),
                }
            }
            Selection::Miss(miss) => match &self.shared.mode {
                Mode::Strict => {
                    Plan::Fail(build_miss_error(&st.expectations, &request, miss, diag))
                }
                Mode::Permissive { fallback } => Plan::Ready(fallback.clone()),
            },
        };
        if let Plan::Fail(e) = &plan {
            st.errors.push(e.clone());
        }
        st.requests.push(request.clone());
        let n = st.requests.len();
        drop(st);
        self.shared.count_tx.send_replace(n);
        (request, plan)
    }

    // ----- inspection ---------------------------------------------------------------

    /// All recorded requests in arrival order (since the last `clear_requests`).
    #[must_use]
    pub fn received_requests(&self) -> Vec<RecordedRequest> {
        self.shared.lock().requests.clone()
    }

    /// Number of recorded requests (since the last `clear_requests`).
    #[must_use]
    pub fn request_count(&self) -> usize {
        self.shared.lock().requests.len()
    }

    /// The most recent recorded request.
    #[must_use]
    pub fn last_request(&self) -> Option<RecordedRequest> {
        self.shared.lock().requests.last().cloned()
    }

    /// The `index`-th recorded request (zero-based, since the last `clear_requests`).
    #[must_use]
    pub fn request_at(&self, index: usize) -> Option<RecordedRequest> {
        self.shared.lock().requests.get(index).cloned()
    }

    /// Forgets recorded requests and recorded errors. Sequence numbers keep counting and
    /// expectation progress is **not** reset.
    pub fn clear_requests(&self) {
        let mut st = self.shared.lock();
        st.requests.clear();
        st.errors.clear();
        st.interrupted.clear();
        drop(st);
        self.shared.count_tx.send_replace(0);
    }

    /// Recorded requests that no expectation produced a response for (strict-mode
    /// failures and permissive-mode fallbacks).
    #[must_use]
    pub fn unmatched_requests(&self) -> Vec<RecordedRequest> {
        self.shared
            .lock()
            .requests
            .iter()
            .filter(|r| r.matched_expectation().is_none())
            .cloned()
            .collect()
    }

    /// Progress of every expectation, in declaration order (the shorthand sequence
    /// last).
    #[must_use]
    pub fn expectation_status(&self) -> Vec<ExpectationStatus> {
        self.shared
            .lock()
            .expectations
            .iter()
            .map(ExpectationState::status)
            .collect()
    }

    /// Failures the engine reported to callers (strict mode), in order.
    #[must_use]
    pub fn mock_errors(&self) -> Vec<MockError> {
        self.shared.lock().errors.clone()
    }

    /// Sequence numbers of streaming bodies dropped before their script finished.
    #[must_use]
    pub fn interrupted_streams(&self) -> Vec<u64> {
        self.shared.lock().interrupted.clone()
    }

    /// Streaming bodies currently alive (created and not yet dropped).
    #[must_use]
    pub fn open_streams(&self) -> usize {
        self.shared.open_streams.load(Ordering::SeqCst)
    }

    /// Resolves once at least `n` requests are recorded. Wrap in `tokio::time::timeout`
    /// to bound the wait. Never misses a request that arrived before the call.
    pub async fn wait_for_request_count(&self, n: usize) {
        let mut rx = self.shared.count_tx.subscribe();
        // `wait_for` only errors when the sender is dropped; the engine owns it.
        let _ = rx.wait_for(|c| *c >= n).await;
    }

    /// Starts tracking a streaming response body for request `sequence`. Drop the guard
    /// when the body is dropped; call [`StreamGuard::finish`] when the script ended.
    #[must_use]
    pub fn track_stream(&self, sequence: u64) -> StreamGuard {
        self.shared.open_streams.fetch_add(1, Ordering::SeqCst);
        StreamGuard {
            shared: Arc::clone(&self.shared),
            sequence,
            finished: false,
        }
    }

    // ----- verification (Result) ----------------------------------------------------

    /// `Ok` when exactly `expected` requests are recorded.
    ///
    /// # Errors
    /// [`MockError::CountMismatch`].
    pub fn verify_request_count(&self, expected: usize) -> Result<(), MockError> {
        let actual = self.request_count();
        if actual == expected {
            Ok(())
        } else {
            Err(MockError::CountMismatch { expected, actual })
        }
    }

    /// Every expectation that has not reached its minimum, as errors.
    #[must_use]
    pub fn unmet_expectations(&self) -> Vec<MockError> {
        self.shared
            .lock()
            .expectations
            .iter()
            .filter(|s| !s.times.is_satisfied_by(s.calls))
            .map(|s| MockError::ExpectationNotMet {
                id: s.id,
                label: s.label.clone(),
                times: s.times,
                actual: s.calls,
                remaining: s.times.min.saturating_sub(s.calls),
            })
            .collect()
    }

    /// `Ok` when every expectation reached its minimum.
    ///
    /// # Errors
    /// The first [`MockError::ExpectationNotMet`]; use
    /// [`unmet_expectations`](Self::unmet_expectations) for all of them.
    pub fn verify_expectations(&self) -> Result<(), MockError> {
        self.unmet_expectations()
            .into_iter()
            .next()
            .map_or(Ok(()), Err)
    }

    /// `Ok` when the engine never reported a failure.
    ///
    /// # Errors
    /// The first recorded [`MockError`].
    pub fn verify_no_mock_errors(&self) -> Result<(), MockError> {
        self.mock_errors().into_iter().next().map_or(Ok(()), Err)
    }

    /// `Ok` when every recorded request was answered by an expectation.
    ///
    /// # Errors
    /// [`MockError::UnmatchedRequests`].
    pub fn verify_no_unmatched_requests(&self) -> Result<(), MockError> {
        let sequences: Vec<u64> = self
            .unmatched_requests()
            .iter()
            .map(RecordedRequest::sequence)
            .collect();
        if sequences.is_empty() {
            Ok(())
        } else {
            Err(MockError::UnmatchedRequests { sequences })
        }
    }

    /// `Ok` when no streaming body was dropped before its script finished.
    ///
    /// # Errors
    /// [`MockError::StreamTerminatedUnexpectedly`] for the first such stream.
    pub fn verify_streams_completed(&self) -> Result<(), MockError> {
        match self.interrupted_streams().first() {
            None => Ok(()),
            Some(&request_sequence) => {
                Err(MockError::StreamTerminatedUnexpectedly { request_sequence })
            }
        }
    }

    /// `Ok` when the `index`-th recorded request satisfies `matcher`.
    ///
    /// # Errors
    /// [`MockError::NoSuchRequest`] or [`MockError::RequestNotMatched`].
    pub fn verify_request_matches(
        &self,
        index: usize,
        matcher: &RequestMatcher,
    ) -> Result<(), MockError> {
        let st = self.shared.lock();
        let Some(req) = st.requests.get(index) else {
            return Err(MockError::NoSuchRequest {
                index,
                recorded: st.requests.len(),
            });
        };
        match matcher.explain(req) {
            MatchOutcome::Match => Ok(()),
            MatchOutcome::Mismatch { reasons } => Err(MockError::RequestNotMatched {
                sequence: req.sequence(),
                reasons: self.shared.diagnostics.redact_reasons(reasons),
            }),
        }
    }

    /// Everything a finished test should check: all expectations met and no failures
    /// reported.
    ///
    /// # Errors
    /// The first problem found.
    pub fn verify(&self) -> Result<(), MockError> {
        self.verify_expectations()?;
        self.verify_no_mock_errors()
    }

    // ----- assertions (panic) -------------------------------------------------------

    fn fail(&self, errors: &[MockError]) -> ! {
        let text = errors
            .iter()
            .map(|e| self.shared.diagnostics.render_error(e))
            .collect::<Vec<_>>()
            .join("\n\n");
        panic!("{text}");
    }

    /// Panics with the redacted diagnostic unless exactly `expected` requests were
    /// recorded.
    pub fn assert_request_count(&self, expected: usize) {
        if let Err(e) = self.verify_request_count(expected) {
            self.fail(&[e]);
        }
    }

    /// Panics listing **every** unmet expectation.
    pub fn assert_all_expectations_matched(&self) {
        let unmet = self.unmet_expectations();
        if !unmet.is_empty() {
            self.fail(&unmet);
        }
    }

    /// Panics listing every failure the engine reported.
    pub fn assert_no_mock_errors(&self) {
        let errors = self.mock_errors();
        if !errors.is_empty() {
            self.fail(&errors);
        }
    }

    /// Panics unless every recorded request was answered by an expectation.
    pub fn assert_no_unmatched_requests(&self) {
        if let Err(e) = self.verify_no_unmatched_requests() {
            self.fail(&[e]);
        }
    }

    /// Panics if a streaming body was dropped before its script finished.
    pub fn assert_streams_completed(&self) {
        if let Err(e) = self.verify_streams_completed() {
            self.fail(&[e]);
        }
    }

    /// Panics unless the `index`-th request satisfies `matcher`.
    pub fn assert_request_matches(&self, index: usize, matcher: &RequestMatcher) {
        if let Err(e) = self.verify_request_matches(index, matcher) {
            self.fail(&[e]);
        }
    }
}

/// Tracks one streaming response body. See [`MockEngine::track_stream`].
pub struct StreamGuard {
    shared: Arc<Shared>,
    sequence: u64,
    finished: bool,
}

impl fmt::Debug for StreamGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamGuard")
            .field("sequence", &self.sequence)
            .field("finished", &self.finished)
            .finish()
    }
}

impl StreamGuard {
    /// Marks the script as finished (every scripted chunk delivered, or ended, failed or
    /// cancelled): dropping the body afterwards is not an interruption.
    pub fn finish(&mut self) {
        self.finished = true;
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.shared.open_streams.fetch_sub(1, Ordering::SeqCst);
        if !self.finished {
            self.shared.lock().interrupted.push(self.sequence);
        }
    }
}

fn select(states: &[ExpectationState], req: &RecordedRequest) -> Selection {
    let mut exhausted_match: Option<usize> = None;
    let mut blocked_match: Option<(usize, usize, SequenceViolation)> = None;
    for (i, s) in states.iter().enumerate().filter(|(_, s)| !s.catch_all) {
        if !s.expectation.matcher.matches(req) {
            continue;
        }
        if s.is_exhausted() {
            exhausted_match.get_or_insert(i);
            continue;
        }
        if let Some((by, v)) = ordering_block(states, i) {
            blocked_match.get_or_insert((i, by, v));
            continue;
        }
        return Selection::Hit(i);
    }
    let catch_all = states.iter().position(|s| s.catch_all);
    let mut catch_all_exhausted = None;
    if let Some(i) = catch_all {
        if states[i].is_exhausted() {
            catch_all_exhausted = Some(i);
        } else {
            return Selection::Hit(i);
        }
    }
    if let Some(i) = exhausted_match {
        return Selection::Miss(Miss::Exhausted(i));
    }
    if let Some((index, blocked_by, violation)) = blocked_match {
        return Selection::Miss(Miss::OutOfSequence {
            index,
            blocked_by,
            violation,
        });
    }
    if let Some(i) = catch_all_exhausted {
        return Selection::Miss(Miss::Exhausted(i));
    }
    Selection::Miss(Miss::Unexpected)
}

fn ordering_block(states: &[ExpectationState], i: usize) -> Option<(usize, SequenceViolation)> {
    if !states[i].expectation.in_sequence {
        return None;
    }
    for (j, s) in states.iter().enumerate().take(i) {
        if s.expectation.in_sequence && !s.times.is_satisfied_by(s.calls) {
            return Some((j, SequenceViolation::PredecessorUnsatisfied));
        }
    }
    for (k, s) in states.iter().enumerate().skip(i + 1) {
        if s.expectation.in_sequence && s.calls > 0 {
            return Some((k, SequenceViolation::AlreadyAdvanced));
        }
    }
    None
}

fn build_miss_error(
    states: &[ExpectationState],
    req: &RecordedRequest,
    miss: Miss,
    diag: &Diagnostics,
) -> MockError {
    match miss {
        Miss::Exhausted(i) => MockError::SequenceExhausted {
            expectation: states[i].id,
            label: states[i].label.clone(),
            request: Box::new(req.clone()),
        },
        Miss::OutOfSequence {
            index,
            blocked_by,
            violation,
        } => MockError::OutOfSequence {
            request: Box::new(req.clone()),
            expectation: states[index].id,
            label: states[index].label.clone(),
            blocked_by: states[blocked_by].id,
            violation,
        },
        Miss::Unexpected => {
            let mut nearest: Vec<ExpectationMismatch> = states
                .iter()
                .filter(|s| !s.catch_all)
                .map(|s| ExpectationMismatch {
                    id: s.id,
                    label: s.label.clone(),
                    reasons: s.expectation.matcher.explain(req).reasons().to_vec(),
                })
                .collect();
            nearest.sort_by_key(|m| m.reasons.len());
            nearest.truncate(MAX_NEAREST);
            let nearest = nearest
                .into_iter()
                .map(|m| ExpectationMismatch {
                    reasons: diag.redact_reasons(m.reasons),
                    ..m
                })
                .collect();
            MockError::UnexpectedRequest {
                request: Box::new(req.clone()),
                nearest_expectation_mismatches: nearest,
            }
        }
    }
}
