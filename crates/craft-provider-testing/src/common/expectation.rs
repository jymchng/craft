//! Expectations: "a request like this gets a response like that, this many times".
//!
//! An [`Expectation`] couples a [`RequestMatcher`], a [`Responder`] and a [`Times`]
//! bound. [`ExpectationBuilder`] is the fluent front end shared by all mock layers; it
//! is generic over the parent builder (an [`ExpectationSink`]) so that
//! `builder.expect_request()....respond_with_json(..)` returns to the parent builder.
//!
//! # Selection rules (summary; the engine documents the full algorithm)
//!
//! 1. Expectations are tried in declaration order; the first one whose matcher matches
//!    **and** that is not exhausted **and** is not blocked by ordering wins.
//! 2. An expectation is exhausted when its [`Times`] maximum is reached or its response
//!    sequence ran out ([`OnExhausted::Error`](crate::common::OnExhausted)).
//! 3. `in_sequence` expectations must be hit in declaration order: one is blocked until
//!    every earlier `in_sequence` expectation has reached its minimum, and is closed
//!    once any later `in_sequence` expectation has been hit.
//! 4. Default [`Times`]: exactly once for a single response or function; exactly the
//!    sequence length for a [`ResponseSequence`] (at least that many with
//!    [`OnExhausted::RepeatLast`]).

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use serde_json::Value;

use super::matcher::RequestMatcher;
use super::request::RecordedRequest;
use super::response::{ResponseSpec, SseEvent, StreamStep, TransportFailure};
use super::sequence::{OnExhausted, ResponseSequence};

/// Stable identifier of an expectation within one mock: its declaration index.
///
/// The ordered shorthand sequence (responses added without a matcher) gets the id after
/// the last explicit expectation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExpectationId(usize);

impl ExpectationId {
    /// Wraps a declaration index.
    #[must_use]
    pub fn new(index: usize) -> Self {
        Self(index)
    }

    /// The declaration index.
    #[must_use]
    pub fn index(self) -> usize {
        self.0
    }
}

impl fmt::Display for ExpectationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "expectation #{}", self.0)
    }
}

/// How many times an expectation may / must be hit.
///
/// `min` is checked by `verify_expectations`; `max` bounds selection (a request is never
/// assigned to an expectation that already reached its maximum).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    /// Minimum number of hits for the expectation to be satisfied.
    pub min: usize,
    /// Maximum number of hits; `None` for unbounded.
    pub max: Option<usize>,
}

impl Times {
    /// Exactly `n` times.
    #[must_use]
    pub fn exactly(n: usize) -> Self {
        Self {
            min: n,
            max: Some(n),
        }
    }

    /// At least `n` times, no upper bound.
    #[must_use]
    pub fn at_least(n: usize) -> Self {
        Self { min: n, max: None }
    }

    /// At most `n` times (zero hits is fine).
    #[must_use]
    pub fn at_most(n: usize) -> Self {
        Self {
            min: 0,
            max: Some(n),
        }
    }

    /// Between `min` and `max` times, inclusive (`max` is raised to `min` if smaller).
    #[must_use]
    pub fn between(min: usize, max: usize) -> Self {
        Self {
            min,
            max: Some(max.max(min)),
        }
    }

    /// Any number of times, including never.
    #[must_use]
    pub fn any() -> Self {
        Self { min: 0, max: None }
    }

    /// Whether `calls` hits satisfy the minimum.
    #[must_use]
    pub fn is_satisfied_by(&self, calls: usize) -> bool {
        calls >= self.min
    }

    /// Whether `calls` hits reached the maximum.
    #[must_use]
    pub fn is_exhausted_at(&self, calls: usize) -> bool {
        self.max.is_some_and(|m| calls >= m)
    }
}

impl fmt::Display for Times {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.min, self.max) {
            (a, Some(b)) if a == b => write!(f, "exactly {a}"),
            (0, None) => f.write_str("any number of times"),
            (a, None) => write!(f, "at least {a}"),
            (0, Some(b)) => write!(f, "at most {b}"),
            (a, Some(b)) => write!(f, "between {a} and {b}"),
        }
    }
}

/// A function that computes a response from the matched request.
///
/// Called **outside** the engine's lock, so it may take its own locks, but it must not
/// block for long.
pub type ResponseFn = Arc<dyn Fn(&RecordedRequest) -> ResponseSpec + Send + Sync>;

/// How an expectation produces responses.
#[derive(Clone)]
pub enum Responder {
    /// The same response for every hit.
    Single(ResponseSpec),
    /// Responses consumed FIFO, one per hit.
    Sequence(ResponseSequence),
    /// A function of the request.
    Dynamic(ResponseFn),
}

impl fmt::Debug for Responder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Single(s) => f.debug_tuple("Single").field(s).finish(),
            Self::Sequence(s) => f.debug_tuple("Sequence").field(s).finish(),
            Self::Dynamic(_) => f.write_str("Dynamic(..)"),
        }
    }
}

/// A matcher, a responder and a hit bound.
#[derive(Debug, Clone)]
pub struct Expectation {
    pub(crate) matcher: RequestMatcher,
    pub(crate) responder: Responder,
    pub(crate) times: Option<Times>,
    pub(crate) in_sequence: bool,
    pub(crate) label: Option<String>,
}

impl Expectation {
    /// An expectation with default [`Times`] (see the [module docs](self)).
    #[must_use]
    pub fn new(matcher: RequestMatcher, responder: Responder) -> Self {
        Self {
            matcher,
            responder,
            times: None,
            in_sequence: false,
            label: None,
        }
    }

    /// Overrides the hit bound.
    #[must_use]
    pub fn times(mut self, times: Times) -> Self {
        self.times = Some(times);
        self
    }

    /// Marks the expectation as part of the ordered chain.
    #[must_use]
    pub fn in_sequence(mut self) -> Self {
        self.in_sequence = true;
        self
    }

    /// Names the expectation in diagnostics (defaults to the matcher description).
    #[must_use]
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// The matcher.
    #[must_use]
    pub fn matcher(&self) -> &RequestMatcher {
        &self.matcher
    }

    /// The effective hit bound (explicit or default).
    #[must_use]
    pub fn effective_times(&self) -> Times {
        self.times.unwrap_or_else(|| match &self.responder {
            Responder::Single(_) | Responder::Dynamic(_) => Times::exactly(1),
            Responder::Sequence(s) => match s.policy() {
                OnExhausted::Error => Times::exactly(s.len()),
                OnExhausted::RepeatLast => Times::at_least(s.len()),
            },
        })
    }

    /// The label used in diagnostics.
    #[must_use]
    pub fn display_label(&self) -> String {
        self.label
            .clone()
            .unwrap_or_else(|| self.matcher.describe())
    }
}

/// A snapshot of one expectation's progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectationStatus {
    /// Identity.
    pub id: ExpectationId,
    /// Diagnostic label.
    pub label: String,
    /// Required / permitted hits.
    pub times: Times,
    /// Requests assigned so far.
    pub calls: usize,
    /// Whether it takes part in the ordered chain.
    pub in_sequence: bool,
    /// Whether this is the shorthand "any request" sequence.
    pub catch_all: bool,
    /// Whether it can no longer be selected.
    pub exhausted: bool,
}

impl ExpectationStatus {
    /// Whether the minimum was reached.
    #[must_use]
    pub fn is_satisfied(&self) -> bool {
        self.times.is_satisfied_by(self.calls)
    }

    /// Hits still needed to reach the minimum.
    #[must_use]
    pub fn missing(&self) -> usize {
        self.times.min.saturating_sub(self.calls)
    }
}

/// Something that can collect expectations: a mock's builder.
pub trait ExpectationSink: Sized {
    /// Adds `expectation` in declaration order and returns the builder.
    #[must_use]
    fn add_expectation(self, expectation: Expectation) -> Self;
}

/// Fluent construction of one [`Expectation`], returning to the parent builder `P` when a
/// `respond_with_*` method is called.
///
/// All matcher methods mirror [`RequestMatcher`].
///
/// # Example
///
/// ```
/// use craft_provider_testing::transport::MockedTransport;
/// use serde_json::json;
///
/// let transport = MockedTransport::builder()
///     .expect_request()
///         .method("POST")
///         .path("/v1/chat/completions")
///         .json_body_contains(json!({"model": "mock-model"}))
///         .times(2)
///         .respond_with_json(200, json!({"ok": true}))
///     .build();
/// assert_eq!(transport.request_count(), 0);
/// ```
pub struct ExpectationBuilder<P: ExpectationSink> {
    parent: P,
    matcher: RequestMatcher,
    times: Option<Times>,
    in_sequence: bool,
    label: Option<String>,
    delay: Option<Duration>,
}

impl<P: ExpectationSink> fmt::Debug for ExpectationBuilder<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExpectationBuilder")
            .field("matcher", &self.matcher)
            .field("times", &self.times)
            .field("in_sequence", &self.in_sequence)
            .finish_non_exhaustive()
    }
}

macro_rules! forward_matcher {
    ($($(#[$m:meta])* $name:ident($($arg:ident: $ty:ty),*) => $inner:ident;)*) => {
        $(
            $(#[$m])*
            #[must_use]
            pub fn $name(mut self, $($arg: $ty),*) -> Self {
                self.matcher = self.matcher.$inner($($arg),*);
                self
            }
        )*
    };
}

impl<P: ExpectationSink> ExpectationBuilder<P> {
    /// Starts an expectation that returns to `parent` when finished.
    #[must_use]
    pub fn new(parent: P) -> Self {
        Self {
            parent,
            matcher: RequestMatcher::new(),
            times: None,
            in_sequence: false,
            label: None,
            delay: None,
        }
    }

    forward_matcher! {
        /// See [`RequestMatcher::method`].
        method(method: impl AsRef<str>) => method;
        /// See [`RequestMatcher::url`].
        url(url: impl Into<String>) => url;
        /// See [`RequestMatcher::path`].
        path(path: impl Into<String>) => path;
        /// See [`RequestMatcher::path_prefix`].
        path_prefix(prefix: impl Into<String>) => path_prefix;
        /// See [`RequestMatcher::path_glob`].
        path_glob(pattern: impl Into<String>) => path_glob;
        /// See [`RequestMatcher::query`].
        query(name: impl Into<String>, value: impl Into<String>) => query;
        /// See [`RequestMatcher::query_present`].
        query_present(name: impl Into<String>) => query_present;
        /// See [`RequestMatcher::query_absent`].
        query_absent(name: impl Into<String>) => query_absent;
        /// See [`RequestMatcher::header`].
        header(name: impl Into<String>, value: impl Into<String>) => header;
        /// See [`RequestMatcher::header_present`].
        header_present(name: impl Into<String>) => header_present;
        /// See [`RequestMatcher::header_absent`].
        header_absent(name: impl Into<String>) => header_absent;
        /// See [`RequestMatcher::header_contains`].
        header_contains(name: impl Into<String>, needle: impl Into<String>) => header_contains;
        /// See [`RequestMatcher::json_body`].
        json_body(expected: Value) => json_body;
        /// See [`RequestMatcher::json_body_contains`].
        json_body_contains(expected: Value) => json_body_contains;
        /// See [`RequestMatcher::json_pointer`].
        json_pointer(pointer: impl Into<String>, expected: Value) => json_pointer;
        /// See [`RequestMatcher::json_pointer_present`].
        json_pointer_present(pointer: impl Into<String>) => json_pointer_present;
        /// See [`RequestMatcher::body`].
        body(body: impl Into<Bytes>) => body;
        /// See [`RequestMatcher::body_contains`].
        body_contains(needle: impl Into<Bytes>) => body_contains;
        /// See [`RequestMatcher::body_empty`].
        body_empty() => body_empty;
        /// See [`RequestMatcher::request_sequence`].
        request_sequence(n: u64) => request_sequence;
    }

    /// See [`RequestMatcher::predicate`].
    #[must_use]
    pub fn predicate(
        mut self,
        label: impl Into<String>,
        f: impl Fn(&RecordedRequest) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.matcher = self.matcher.predicate(label, f);
        self
    }

    /// Adds every criterion of `matcher` ("and").
    #[must_use]
    pub fn matching(mut self, matcher: RequestMatcher) -> Self {
        self.matcher = self.matcher.and(matcher);
        self
    }

    /// Exactly `n` hits.
    #[must_use]
    pub fn times(mut self, n: usize) -> Self {
        self.times = Some(Times::exactly(n));
        self
    }

    /// Exactly one hit (the default for a single response).
    #[must_use]
    pub fn once(self) -> Self {
        self.times(1)
    }

    /// At least `n` hits, unbounded above.
    #[must_use]
    pub fn at_least(mut self, n: usize) -> Self {
        self.times = Some(Times::at_least(n));
        self
    }

    /// At most `n` hits.
    #[must_use]
    pub fn at_most(mut self, n: usize) -> Self {
        self.times = Some(Times::at_most(n));
        self
    }

    /// Any number of hits, including none.
    #[must_use]
    pub fn any_times(mut self) -> Self {
        self.times = Some(Times::any());
        self
    }

    /// An explicit [`Times`] bound.
    #[must_use]
    pub fn times_bound(mut self, times: Times) -> Self {
        self.times = Some(times);
        self
    }

    /// Joins the ordered chain: this expectation can only be hit after every earlier
    /// `in_sequence` expectation reached its minimum, and closes once a later one is hit.
    #[must_use]
    pub fn in_sequence(mut self) -> Self {
        self.in_sequence = true;
        self
    }

    /// Names the expectation in diagnostics.
    #[must_use]
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Delays the response head of every response this expectation produces.
    #[must_use]
    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }

    fn finish(self, responder: Responder) -> P {
        let delay = self.delay;
        let responder = match (delay, responder) {
            (None, r) => r,
            (Some(d), Responder::Single(s)) => Responder::Single(s.delayed(d)),
            (Some(d), Responder::Sequence(s)) => Responder::Sequence(s.map(|r| r.delayed(d))),
            (Some(d), Responder::Dynamic(f)) => {
                Responder::Dynamic(Arc::new(move |req| f(req).delayed(d)))
            }
        };
        let mut e = Expectation::new(self.matcher, responder);
        e.times = self.times;
        e.in_sequence = self.in_sequence;
        e.label = self.label;
        self.parent.add_expectation(e)
    }

    /// Responds with `spec` on every hit.
    pub fn respond_with(self, spec: ResponseSpec) -> P {
        self.finish(Responder::Single(spec))
    }

    /// Responds with a JSON body ([`ResponseSpec::json`]).
    pub fn respond_with_json(self, status: u16, body: Value) -> P {
        self.respond_with(ResponseSpec::json(status, body))
    }

    /// Responds with a text body ([`ResponseSpec::text`]).
    pub fn respond_with_text(self, status: u16, body: impl Into<String>) -> P {
        self.respond_with(ResponseSpec::text(status, body))
    }

    /// Responds with raw bytes ([`ResponseSpec::raw`]).
    pub fn respond_with_raw(self, status: u16, body: impl Into<Bytes>) -> P {
        self.respond_with(ResponseSpec::raw(status, body))
    }

    /// Responds with no body ([`ResponseSpec::empty`]).
    pub fn respond_with_empty(self, status: u16) -> P {
        self.respond_with(ResponseSpec::empty(status))
    }

    /// Responds with an SSE stream ([`ResponseSpec::sse`]).
    pub fn respond_with_sse<I, E>(self, events: I) -> P
    where
        I: IntoIterator<Item = E>,
        E: Into<SseEvent>,
    {
        self.respond_with(ResponseSpec::sse(events))
    }

    /// Responds with a scripted stream ([`ResponseSpec::stream`]).
    pub fn respond_with_stream(self, status: u16, steps: Vec<StreamStep>) -> P {
        self.respond_with(ResponseSpec::stream(status, steps))
    }

    /// Fails the call with a transport error ([`ResponseSpec::error`]).
    pub fn respond_with_error(self, failure: TransportFailure) -> P {
        self.respond_with(ResponseSpec::error(failure))
    }

    /// Responds from an ordered sequence, one response per hit.
    pub fn respond_with_sequence(self, sequence: ResponseSequence) -> P {
        self.finish(Responder::Sequence(sequence))
    }

    /// Computes each response from the request (see [`ResponseFn`]).
    pub fn respond_with_fn(
        self,
        f: impl Fn(&RecordedRequest) -> ResponseSpec + Send + Sync + 'static,
    ) -> P {
        self.finish(Responder::Dynamic(Arc::new(f)))
    }
}
