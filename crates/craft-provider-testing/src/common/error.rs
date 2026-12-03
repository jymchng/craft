//! Structured mock failures.
//!
//! Mocks never panic. Everything that can go wrong is a [`MockError`]: returned from
//! `verify_*` methods, recorded by the engine when a request cannot be answered, and
//! summarised into the `TransportError` a strict
//! [`MockedTransport`](crate::transport::MockedTransport) returns. Tests decide whether
//! to panic (the `assert_*` convenience methods do, with the redacted diagnostic).
//!
//! `Display` output contains the request line, matcher descriptions and mismatch
//! reasons; it never contains header values of sensitive headers, sensitive query values
//! or request bodies. See [`Diagnostics`](crate::common::Diagnostics) for opt-in body
//! rendering.

use std::fmt::Write as _;

use super::expectation::{ExpectationId, Times};
use super::matcher::MismatchReason;
use super::request::RecordedRequest;

/// Why a request that matched an `in_sequence` expectation could not be assigned to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequenceViolation {
    /// An earlier `in_sequence` expectation has not reached its minimum yet.
    PredecessorUnsatisfied,
    /// A later `in_sequence` expectation was already hit, so this one is closed.
    AlreadyAdvanced,
}

/// How close an expectation came to matching an unexpected request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectationMismatch {
    /// The expectation.
    pub id: ExpectationId,
    /// Its diagnostic label.
    pub label: String,
    /// The criteria that failed (already free of bodies and sensitive values).
    pub reasons: Vec<MismatchReason>,
}

/// A failure detected by a mock or by one of its verification helpers.
#[derive(Debug, Clone, thiserror::Error)]
pub enum MockError {
    /// No expectation matched the request (strict mode).
    #[error("unexpected request {request}: no expectation matched{}", fmt_nearest(.nearest_expectation_mismatches))]
    UnexpectedRequest {
        /// The request that arrived.
        request: Box<RecordedRequest>,
        /// The closest expectations (fewest failed criteria first) and why each failed.
        nearest_expectation_mismatches: Vec<ExpectationMismatch>,
    },
    /// The request matched an `in_sequence` expectation that may not be hit yet (or any
    /// more).
    #[error(
        "request {request} matched {expectation} (`{label}`) but ordering forbids it: {}",
        fmt_violation(*.violation, *.blocked_by)
    )]
    OutOfSequence {
        /// The request that arrived.
        request: Box<RecordedRequest>,
        /// The expectation that matched.
        expectation: ExpectationId,
        /// Its label.
        label: String,
        /// The expectation causing the violation.
        blocked_by: ExpectationId,
        /// The kind of violation.
        violation: SequenceViolation,
    },
    /// An expectation did not receive its minimum number of requests.
    #[error(
        "{id} (`{label}`) not met: expected {times} request(s), received {actual}; {remaining} more required"
    )]
    ExpectationNotMet {
        /// The expectation.
        id: ExpectationId,
        /// Its label.
        label: String,
        /// The required bound.
        times: Times,
        /// Requests actually assigned.
        actual: usize,
        /// Requests still missing to reach the minimum.
        remaining: usize,
    },
    /// A request matched an expectation or response sequence that has no responses left
    /// (strict mode).
    #[error("{expectation} (`{label}`) is exhausted: no response left for request {request}")]
    SequenceExhausted {
        /// The exhausted expectation.
        expectation: ExpectationId,
        /// Its label.
        label: String,
        /// The request that found it exhausted.
        request: Box<RecordedRequest>,
    },
    /// The number of recorded requests differs from the expected number.
    #[error("request count mismatch: expected {expected}, actual {actual}")]
    CountMismatch {
        /// Expected count.
        expected: usize,
        /// Actual count.
        actual: usize,
    },
    /// A recorded request did not satisfy a matcher passed to a verification helper.
    #[error("request #{sequence} does not match: {}", fmt_reasons(.reasons))]
    RequestNotMatched {
        /// The request's sequence number.
        sequence: u64,
        /// The failed criteria.
        reasons: Vec<MismatchReason>,
    },
    /// No recorded request exists at the given index.
    #[error("no recorded request at index {index} ({recorded} recorded)")]
    NoSuchRequest {
        /// Requested index.
        index: usize,
        /// Number of recorded requests.
        recorded: usize,
    },
    /// Some recorded requests were answered by no expectation (permissive mode fallback or
    /// strict-mode errors).
    #[error("{} request(s) matched no expectation (sequence numbers: {sequences:?})", .sequences.len())]
    UnmatchedRequests {
        /// Sequence numbers of the unmatched requests.
        sequences: Vec<u64>,
    },
    /// A streaming response body was dropped before its script finished.
    #[error(
        "stream of request #{request_sequence} terminated unexpectedly: the body was dropped before the scripted stream finished"
    )]
    StreamTerminatedUnexpectedly {
        /// Sequence number of the request whose response stream was cut short.
        request_sequence: u64,
    },
}

impl MockError {
    /// The request involved, when there is one.
    #[must_use]
    pub fn request(&self) -> Option<&RecordedRequest> {
        match self {
            Self::UnexpectedRequest { request, .. }
            | Self::OutOfSequence { request, .. }
            | Self::SequenceExhausted { request, .. } => Some(request),
            _ => None,
        }
    }

    /// A single-line summary without nearest-expectation details, safe for embedding in
    /// a `TransportError` message (no query strings, headers or bodies).
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::UnexpectedRequest { request, .. } => format!(
                "unexpected request #{} {} {}: no expectation matched",
                request.sequence(),
                request.method(),
                request.path()
            ),
            Self::OutOfSequence {
                request,
                expectation,
                ..
            } => format!(
                "request #{} {} {} matched {} out of sequence",
                request.sequence(),
                request.method(),
                request.path(),
                expectation
            ),
            Self::SequenceExhausted {
                expectation,
                request,
                ..
            } => format!(
                "{} exhausted at request #{} {} {}",
                expectation,
                request.sequence(),
                request.method(),
                request.path()
            ),
            other => other.to_string(),
        }
    }
}

fn fmt_nearest(nearest: &[ExpectationMismatch]) -> String {
    if nearest.is_empty() {
        return " (no expectations are configured)".to_owned();
    }
    let mut out = String::new();
    for m in nearest {
        let _ = write!(out, "\n  - {} (`{}`):", m.id, m.label);
        for r in &m.reasons {
            let _ = write!(out, "\n      * {r}");
        }
    }
    out
}

fn fmt_violation(v: SequenceViolation, blocked_by: ExpectationId) -> String {
    match v {
        SequenceViolation::PredecessorUnsatisfied => {
            format!("{blocked_by} has not reached its minimum yet")
        }
        SequenceViolation::AlreadyAdvanced => format!("{blocked_by} was already hit"),
    }
}

fn fmt_reasons(reasons: &[MismatchReason]) -> String {
    reasons
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}
