//! Hooks through which the runtime observes provider traffic.
//!
//! The router reports **every attempt** (including retries, fallbacks and attempts
//! rejected by an open circuit) to an [`InvocationObserver`] so the runtime can
//! persist PRD 04 `ProviderInvocation` attempt records. Failed attempts are never
//! overwritten by a later successful retry: each has its own record.
//!
//! These traits are defined here, not in an application port crate, so that
//! `craft-provider` stays a leaf (ADR 0007). The runtime implements them on top of
//! its repositories.

use std::time::{Duration, SystemTime};

use craft_domain::names::{ModelId, ProviderId};

use crate::error::ProviderError;
use crate::types::{FinishReason, Usage};

/// Identifies an attempt that is about to start.
#[derive(Debug, Clone, PartialEq)]
pub struct AttemptStart {
    /// The invocation this attempt belongs to (`CallContext::invocation_id`).
    pub invocation_id: Option<String>,
    /// Correlation id from the call context.
    pub correlation_id: Option<String>,
    /// Trace id from the call context.
    pub trace_id: Option<String>,
    /// 1-based number across the whole invocation (retries and fallbacks included).
    pub attempt: u32,
    /// 1-based number within this provider.
    pub provider_attempt: u32,
    /// Provider used.
    pub provider: ProviderId,
    /// Model requested from it.
    pub model: ModelId,
    /// Whether this is a streaming call.
    pub streaming: bool,
    /// Wall-clock start.
    pub started_at: SystemTime,
    /// Time since the previous attempt of this invocation finished: the effective
    /// backoff. `None` for the first attempt.
    pub since_previous_attempt: Option<Duration>,
    /// `ProviderErrorKind::label()` of the previous attempt's failure (the retry reason).
    pub retry_reason: Option<String>,
    /// The provider whose failure caused a fallback to this one.
    pub fallback_from: Option<ProviderId>,
}

/// How an attempt ended.
#[derive(Debug, Clone, PartialEq)]
pub enum AttemptOutcome {
    /// Completed. `usage` is as reported by the provider (`None` if absent).
    Succeeded {
        /// Normalised finish reason.
        finish_reason: FinishReason,
        /// Provider-reported usage.
        usage: Option<Usage>,
    },
    /// Failed with an error (before or during the response).
    Failed {
        /// The error.
        error: ProviderError,
    },
    /// Not sent: the provider's circuit breaker was open.
    Rejected {
        /// The `Unavailable` error returned.
        error: ProviderError,
    },
    /// The caller cancelled, dropped the stream or the deadline elapsed.
    Cancelled,
}

/// A finished attempt.
#[derive(Debug, Clone, PartialEq)]
pub struct AttemptRecord {
    /// How it started.
    pub start: AttemptStart,
    /// Total time until the attempt ended (for streams: until the stream ended).
    pub latency: Duration,
    /// Time to the first content delta; `None` for non-streaming calls or when none arrived.
    pub time_to_first_token: Option<Duration>,
    /// Outcome.
    pub outcome: AttemptOutcome,
}

/// Receives attempt lifecycle notifications.
///
/// Methods are synchronous and must not block: hand the record to a channel or
/// queue. They may be called from `Drop` (when a stream is dropped mid-way).
pub trait InvocationObserver: Send + Sync + std::fmt::Debug {
    /// An attempt is about to be sent.
    fn attempt_started(&self, _start: &AttemptStart) {}

    /// An attempt ended; exactly one call per `attempt_started`.
    fn attempt_finished(&self, record: &AttemptRecord);
}

/// Usage reported to a [`UsageSink`].
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRecord {
    /// Invocation id, when the caller supplied one.
    pub invocation_id: Option<String>,
    /// Provider that served (or partly served) the call.
    pub provider: ProviderId,
    /// Model.
    pub model: ModelId,
    /// Attempt number this usage belongs to.
    pub attempt: u32,
    /// Reported usage, or an estimate with `source == Estimated`.
    pub usage: Usage,
    /// Whether the usage covers a response that did not complete.
    pub partial: bool,
}

/// Receives token usage for cost tracking.
pub trait UsageSink: Send + Sync + std::fmt::Debug {
    /// Records usage for one attempt that produced output.
    fn record_usage(&self, record: &UsageRecord);
}
