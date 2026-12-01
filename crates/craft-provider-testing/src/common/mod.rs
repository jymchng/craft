//! Shared building blocks for the transport and HTTP-server mocks (PRD 03 §2-§4, §10-§11).
//!
//! Nothing here depends on how a request arrives or how a response leaves, so
//! [`MockedTransport`](crate::transport::MockedTransport) (in-process) and the
//! loopback HTTP server share exactly one definition of matching, sequencing,
//! recording, strict/permissive behaviour and diagnostics.
//!
//! | Module | Contents |
//! |---|---|
//! | [`request`] | [`IncomingRequest`], [`RecordedRequest`], [`HeaderValue`] |
//! | [`matcher`] | [`RequestMatcher`], [`MatchOutcome`], [`MismatchReason`], JSON subset semantics |
//! | [`response`] | [`ResponseSpec`], [`StreamStep`], [`TransportFailure`], [`SseEvent`] |
//! | [`sequence`] | [`ResponseSequence`], [`OnExhausted`] |
//! | [`expectation`] | [`Expectation`], [`ExpectationBuilder`], [`Times`], [`ExpectationStatus`] |
//! | [`engine`] | [`MockEngine`]: record, select, verify |
//! | [`playback`] | [`StepPlayer`], [`PlayContext`], delay/timeout/cancel helpers |
//! | [`diagnostics`] | [`Diagnostics`], redaction rules |
//! | [`error`] | [`MockError`] |
//! | [`clock`] | [`Clock`], [`TokioClock`], [`ManualClock`] |
//!
//! # Building a new front end
//!
//! 1. Collect expectations with an [`ExpectationSink`] builder (usually wrapping a
//!    [`MockEngineBuilder`]).
//! 2. Convert each incoming request to an [`IncomingRequest`] and call
//!    [`MockEngine::handle`].
//! 3. Play the returned [`ResponseSpec`]: wait out [`ResponseSpec::delay`] with
//!    [`wait_for_head`], then either fail with the [`TransportFailure`] or send the
//!    head and drive the body with a [`StepPlayer`] (bytes bodies are a single chunk).
//! 4. For streaming bodies, take a [`StreamGuard`] from [`MockEngine::track_stream`].
//!
//! # Example: unit-testing a matcher
//!
//! ```
//! use craft_provider_testing::common::{IncomingRequest, MatchOutcome, RequestMatcher};
//! use serde_json::json;
//!
//! let req = IncomingRequest::parse("POST", "https://h.test/v1/x?stream=true")
//!     .unwrap()
//!     .with_json_body(&json!({"model": "m", "messages": [{"role": "user"}]}))
//!     .record(0, std::time::Duration::ZERO);
//!
//! let m = RequestMatcher::new()
//!     .path("/v1/x")
//!     .query("stream", "true")
//!     .json_body_contains(json!({"messages": [{"role": "user"}]}));
//! assert!(m.matches(&req));
//!
//! let wrong = RequestMatcher::new().method("GET").json_pointer("/model", json!("other"));
//! match wrong.explain(&req) {
//!     MatchOutcome::Mismatch { reasons } => assert_eq!(reasons.len(), 2),
//!     MatchOutcome::Match => unreachable!(),
//! }
//! ```

pub mod clock;
pub mod diagnostics;
pub mod engine;
pub mod error;
pub mod expectation;
pub mod matcher;
pub mod playback;
pub mod request;
pub mod response;
pub mod sequence;

pub use clock::{Clock, ManualClock, TokioClock};
pub use diagnostics::{Diagnostics, is_sensitive_name, redacted_url, truncate_chars};
pub use engine::{Handled, MockEngine, MockEngineBuilder, Mode, StreamGuard};
pub use error::{ExpectationMismatch, MockError, SequenceViolation};
pub use expectation::{
    Expectation, ExpectationBuilder, ExpectationId, ExpectationSink, ExpectationStatus, Responder,
    ResponseFn, Times,
};
pub use matcher::{MatchOutcome, MismatchReason, RequestMatcher, glob_match, json_subset_diff};
pub use playback::{PlayContext, Played, StepPlayer, wait, wait_for_head};
pub use request::{HeaderValue, IncomingRequest, RecordedRequest};
pub use response::{
    ResponseBody, ResponseKind, ResponseSpec, SseEvent, StreamStep, TransportFailure,
};
pub use sequence::{OnExhausted, ResponseSequence};
