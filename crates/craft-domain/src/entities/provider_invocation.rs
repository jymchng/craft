//! Provider invocations: one record per **attempt** (PRD 04 §3.7, §7).
//!
//! Every request to a model provider is recorded separately. A retry is a new
//! [`ProviderInvocation`] with `attempt + 1` and
//! [`original_invocation_id`](ProviderInvocation::original_invocation_id)
//! pointing at the first attempt; failed attempts are never overwritten, so the
//! debugging interface can show the whole retry chain.
//!
//! Raw and normalized payloads are separate artifact references: normalized
//! data can be retained without raw payloads, which are captured only under
//! [`CapturePolicy::Diagnostic`](super::CapturePolicy::Diagnostic).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::artifact::ArtifactRef;
use super::capture::CapturePolicy;
use super::common::{ErrorInfo, TokenUsage, validate_label};
use crate::errors::{ConflictError, DomainResult, ValidationError};
use crate::ids::{ExecutionId, ProviderInvocationId, RuntimeId, SessionId, TurnId};
use crate::names::{ModelId, ProviderId};
use crate::state::{ProviderInvocationStatus, StateMachine};
use crate::trace::{SpanId, TraceId};

/// Why a provider call finished (normalized across providers).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum FinishReason {
    /// Natural end of the response.
    Stop,
    /// Output token limit reached.
    Length,
    /// The model asked for tool calls.
    ToolCalls,
    /// Provider-side content filter.
    ContentFilter,
    /// Anything else, as reported by the provider.
    Other(String),
}

/// Token usage with the **source** made explicit (PRD 04 §3.7: do not assume
/// providers always report usage; distinguish reported from estimated).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProviderUsage {
    /// Numbers the provider reported.
    #[serde(default)]
    pub reported: Option<TokenUsage>,
    /// Numbers estimated locally (tokenizer) when the provider did not report.
    #[serde(default)]
    pub estimated: Option<TokenUsage>,
}

impl ProviderUsage {
    /// Provider-reported usage only.
    #[must_use]
    pub const fn reported(usage: TokenUsage) -> Self {
        Self {
            reported: Some(usage),
            estimated: None,
        }
    }

    /// Locally estimated usage only.
    #[must_use]
    pub const fn estimated(usage: TokenUsage) -> Self {
        Self {
            reported: None,
            estimated: Some(usage),
        }
    }

    /// Best available numbers: reported wins over estimated.
    #[must_use]
    pub const fn effective(&self) -> Option<TokenUsage> {
        match (self.reported, self.estimated) {
            (Some(r), _) => Some(r),
            (None, e) => e,
        }
    }

    /// Whether the effective numbers are estimates.
    #[must_use]
    pub const fn is_estimate(&self) -> bool {
        self.reported.is_none() && self.estimated.is_some()
    }
}

/// How the context engine filled the model's window for one request: the
/// estimated tokens of each part of the input, the window and the automatic
/// compaction threshold it held the request to. Every token number is the
/// runtime's **estimate** (its token counter), never provider-reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ContextAccounting {
    /// Effective context window in tokens (the model window, capped by the
    /// session's `max_context_tokens`).
    pub context_window: u64,
    /// Agent instructions and the remaining system prompt (headers and other
    /// contributed context).
    pub system_tokens: u64,
    /// Tool definitions.
    pub tools_tokens: u64,
    /// Skill instructions in the system prompt.
    pub skills_tokens: u64,
    /// Project instruction files (`AGENTS.md`, `CLAUDE.md`, ...).
    pub memory_tokens: u64,
    /// Conversation messages (including expanded file references), after
    /// pruning and truncation.
    pub messages_tokens: u64,
    /// Compaction summaries standing in for older conversation.
    pub summary_tokens: u64,
    /// Output reservation and safety margin: part of the window the input
    /// may never use.
    pub reserved_tokens: u64,
    /// Input tokens (system + tools + conversation) above which the engine
    /// starts automatic compaction; `None` when the session's strategy never
    /// compacts automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_compact_at_tokens: Option<u64>,
}

impl ContextAccounting {
    /// Estimated input tokens of the request.
    #[must_use]
    pub const fn input_tokens(&self) -> u64 {
        self.system_tokens
            .saturating_add(self.tools_tokens)
            .saturating_add(self.skills_tokens)
            .saturating_add(self.memory_tokens)
            .saturating_add(self.messages_tokens)
            .saturating_add(self.summary_tokens)
    }

    /// Window left after the input and the reservation (never negative).
    #[must_use]
    pub const fn free_tokens(&self) -> u64 {
        self.context_window
            .saturating_sub(self.input_tokens())
            .saturating_sub(self.reserved_tokens)
    }
}

/// Why an attempt is being retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryReason {
    /// HTTP 429 or equivalent.
    RateLimited,
    /// Request or stream timeout.
    Timeout,
    /// Provider 5xx.
    ServerError,
    /// Provider reported overload.
    Overloaded,
    /// Connection-level failure.
    Transport,
    /// Anything else.
    Other,
}

/// Retry metadata of an attempt that follows a failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryInfo {
    /// Why the previous attempt is being retried.
    pub reason: RetryReason,
    /// Name of the retry policy applied (`"exponential"`, ...).
    pub policy: String,
    /// Delay before this attempt, in milliseconds.
    pub backoff_ms: u64,
    /// The failed attempt that triggered this one.
    pub previous_invocation_id: ProviderInvocationId,
}

/// One attempt of a request to a model provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInvocation {
    /// Identity of **this attempt**.
    pub id: ProviderInvocationId,
    /// Session.
    pub session_id: SessionId,
    /// Logical execution it belongs to.
    pub execution_id: ExecutionId,
    /// Turn, when the call belongs to one.
    #[serde(default)]
    pub turn_id: Option<TurnId>,
    /// Runtime that made the call.
    #[serde(default)]
    pub runtime_id: Option<RuntimeId>,
    /// 1-based attempt number.
    pub attempt: u32,
    /// The first attempt of this logical request (`None` for attempt 1).
    #[serde(default)]
    pub original_invocation_id: Option<ProviderInvocationId>,
    /// Retry details (present from attempt 2).
    #[serde(default)]
    pub retry: Option<RetryInfo>,
    /// Provider.
    pub provider_id: ProviderId,
    /// Model.
    pub model_id: ModelId,
    /// Stable identifier of the API endpoint used (never a URL with secrets).
    #[serde(default)]
    pub endpoint_id: Option<String>,
    /// Generation parameters (temperature, max tokens, ...). No credentials.
    #[serde(default)]
    pub request_params: serde_json::Value,
    /// Craft's normalized request (comparable across providers).
    #[serde(default)]
    pub normalized_request: Option<ArtifactRef>,
    /// Craft's normalized response.
    #[serde(default)]
    pub normalized_response: Option<ArtifactRef>,
    /// Raw wire request; only under `Diagnostic` capture.
    #[serde(default)]
    pub raw_request: Option<ArtifactRef>,
    /// Raw wire response (or stream); only under `Diagnostic` capture.
    #[serde(default)]
    pub raw_response: Option<ArtifactRef>,
    /// Status.
    pub status: ProviderInvocationStatus,
    /// When the attempt was registered.
    pub started_at: DateTime<Utc>,
    /// When the request left the process.
    #[serde(default)]
    pub sent_at: Option<DateTime<Utc>>,
    /// Time from `sent_at` to the first token, in milliseconds.
    #[serde(default)]
    pub time_to_first_token_ms: Option<u64>,
    /// When it reached a terminal status.
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    /// Total latency (`started_at` to terminal), in milliseconds.
    #[serde(default)]
    pub latency_ms: Option<u64>,
    /// Why the response finished.
    #[serde(default)]
    pub finish_reason: Option<FinishReason>,
    /// Token usage, reported and/or estimated.
    #[serde(default)]
    pub usage: ProviderUsage,
    /// HTTP status of the response, if any.
    #[serde(default)]
    pub http_status: Option<u16>,
    /// Provider's own request id (for support tickets).
    #[serde(default)]
    pub provider_request_id: Option<String>,
    /// Failure details.
    #[serde(default)]
    pub error: Option<ErrorInfo>,
    /// Trace.
    #[serde(default)]
    pub trace_id: Option<TraceId>,
    /// Span of this attempt.
    #[serde(default)]
    pub span_id: Option<SpanId>,
    /// How the context engine filled the window for this request (absent
    /// for calls made outside the agent loop and in records written before
    /// the field existed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextAccounting>,
}

fn millis_between(from: DateTime<Utc>, to: DateTime<Utc>) -> u64 {
    u64::try_from((to - from).num_milliseconds().max(0)).unwrap_or(0)
}

impl ProviderInvocation {
    /// Register the first attempt of a request.
    pub fn start(
        session_id: SessionId,
        execution_id: ExecutionId,
        provider_id: ProviderId,
        model_id: ModelId,
        request_params: serde_json::Value,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            id: ProviderInvocationId::new(),
            session_id,
            execution_id,
            turn_id: None,
            runtime_id: None,
            attempt: 1,
            original_invocation_id: None,
            retry: None,
            provider_id,
            model_id,
            endpoint_id: None,
            request_params,
            normalized_request: None,
            normalized_response: None,
            raw_request: None,
            raw_response: None,
            status: ProviderInvocationStatus::INITIAL,
            started_at: now,
            sent_at: None,
            time_to_first_token_ms: None,
            completed_at: None,
            latency_ms: None,
            finish_reason: None,
            usage: ProviderUsage::default(),
            http_status: None,
            provider_request_id: None,
            error: None,
            trace_id: None,
            span_id: None,
            context: None,
        }
    }

    /// Register the next attempt after `self` failed.
    ///
    /// The new record copies the logical request (provider, model, params,
    /// normalized request) but is a distinct invocation; `self` is not
    /// modified. Only a `Failed` attempt can be retried.
    pub fn retry_after_failure(
        &self,
        reason: RetryReason,
        policy: impl Into<String>,
        backoff_ms: u64,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        if self.status != ProviderInvocationStatus::Failed {
            return Err(ConflictError::InvalidState {
                entity: "provider_invocation",
                state: self.status.to_string(),
            }
            .into());
        }
        let policy = policy.into();
        validate_label("policy", &policy, 64)?;
        let attempt = self
            .attempt
            .checked_add(1)
            .ok_or_else(|| ValidationError::new("attempt", "attempt counter overflow"))?;
        let mut next = Self::start(
            self.session_id,
            self.execution_id,
            self.provider_id.clone(),
            self.model_id.clone(),
            self.request_params.clone(),
            now,
        );
        next.turn_id = self.turn_id;
        next.runtime_id = self.runtime_id;
        next.attempt = attempt;
        next.original_invocation_id = Some(self.original_invocation_id.unwrap_or(self.id));
        next.endpoint_id.clone_from(&self.endpoint_id);
        next.normalized_request.clone_from(&self.normalized_request);
        next.trace_id = self.trace_id;
        next.retry = Some(RetryInfo {
            reason,
            policy,
            backoff_ms,
            previous_invocation_id: self.id,
        });
        Ok(next)
    }

    fn apply(&mut self, to: ProviderInvocationStatus, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(to)?;
        if self.status.is_terminal() {
            self.completed_at = Some(now);
            self.latency_ms = Some(millis_between(self.started_at, now));
        }
        Ok(())
    }

    /// `Started -> Prepared`, optionally recording the normalized request.
    pub fn mark_prepared(
        &mut self,
        normalized_request: Option<ArtifactRef>,
        now: DateTime<Utc>,
    ) -> DomainResult<()> {
        self.apply(ProviderInvocationStatus::Prepared, now)?;
        if normalized_request.is_some() {
            self.normalized_request = normalized_request;
        }
        Ok(())
    }

    /// `Prepared -> Sent`.
    pub fn mark_sent(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ProviderInvocationStatus::Sent, now)?;
        self.sent_at = Some(now);
        Ok(())
    }

    /// `Sent -> Streaming`; records time to first token (measured from the
    /// send time, or from `started_at` when the send time is unknown).
    pub fn mark_first_token(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ProviderInvocationStatus::Streaming, now)?;
        self.time_to_first_token_ms =
            Some(millis_between(self.sent_at.unwrap_or(self.started_at), now));
        Ok(())
    }

    /// Complete the attempt with a normalized outcome.
    pub fn complete(
        &mut self,
        finish_reason: FinishReason,
        usage: ProviderUsage,
        now: DateTime<Utc>,
    ) -> DomainResult<()> {
        self.apply(ProviderInvocationStatus::Completed, now)?;
        self.finish_reason = Some(finish_reason);
        self.usage = usage;
        Ok(())
    }

    /// Fail the attempt. Usage consumed before the failure may still be
    /// recorded.
    pub fn fail(
        &mut self,
        error: ErrorInfo,
        http_status: Option<u16>,
        usage: ProviderUsage,
        now: DateTime<Utc>,
    ) -> DomainResult<()> {
        self.apply(ProviderInvocationStatus::Failed, now)?;
        self.error = Some(error);
        self.http_status = http_status;
        self.usage = usage;
        Ok(())
    }

    /// Cancel the attempt.
    pub fn cancel(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ProviderInvocationStatus::Cancelled, now)
    }

    /// Attach raw wire payloads. Rejected unless the capture policy allows
    /// raw payload capture (the caller must not even have buffered them).
    pub fn attach_raw_payloads(
        &mut self,
        policy: CapturePolicy,
        request: Option<ArtifactRef>,
        response: Option<ArtifactRef>,
    ) -> DomainResult<()> {
        if !policy.captures_raw_payloads() {
            return Err(ValidationError::new(
                "capture_policy",
                format!("{policy:?} capture does not allow raw provider payloads"),
            )
            .into());
        }
        if request.is_some() {
            self.raw_request = request;
        }
        if response.is_some() {
            self.raw_response = response;
        }
        Ok(())
    }

    /// Whether this attempt is a retry of an earlier one.
    #[must_use]
    pub const fn is_retry(&self) -> bool {
        self.attempt > 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;
    use chrono::Duration;

    fn inv() -> ProviderInvocation {
        ProviderInvocation::start(
            SessionId::new(),
            ExecutionId::new(),
            ProviderId::new("anthropic").unwrap(),
            ModelId::new("claude-x").unwrap(),
            serde_json::json!({"temperature": 0.2}),
            test_epoch(),
        )
    }

    fn at(ms: i64) -> DateTime<Utc> {
        test_epoch() + Duration::milliseconds(ms)
    }

    #[test]
    fn full_lifecycle_records_timings() {
        let mut i = inv();
        i.mark_prepared(Some(ArtifactRef::new(crate::ids::ArtifactId::new())), at(5))
            .unwrap();
        i.mark_sent(at(10)).unwrap();
        i.mark_first_token(at(260)).unwrap();
        i.complete(
            FinishReason::Stop,
            ProviderUsage::reported(TokenUsage {
                input_tokens: 10,
                output_tokens: 20,
                ..Default::default()
            }),
            at(1000),
        )
        .unwrap();
        assert_eq!(i.time_to_first_token_ms, Some(250));
        assert_eq!(i.latency_ms, Some(1000));
        assert_eq!(i.finish_reason, Some(FinishReason::Stop));
        assert!(!i.usage.is_estimate());
        assert!(i.mark_sent(at(2000)).is_err());
    }

    #[test]
    fn retries_are_separate_records_and_never_overwrite_failures() {
        let mut first = inv();
        first.mark_prepared(None, at(1)).unwrap();
        first.mark_sent(at(2)).unwrap();
        first
            .fail(
                ErrorInfo::new("provider.rate_limited", "429").retryable(),
                Some(429),
                ProviderUsage::default(),
                at(50),
            )
            .unwrap();
        let second = first
            .retry_after_failure(RetryReason::RateLimited, "exponential", 500, at(550))
            .unwrap();
        assert_eq!(second.attempt, 2);
        assert!(second.is_retry());
        assert_eq!(second.original_invocation_id, Some(first.id));
        assert_eq!(
            second.retry.as_ref().unwrap().previous_invocation_id,
            first.id
        );
        assert_ne!(second.id, first.id);
        assert_eq!(second.status, ProviderInvocationStatus::Started);
        // The failed attempt keeps its failure.
        assert_eq!(first.status, ProviderInvocationStatus::Failed);
        assert_eq!(first.http_status, Some(429));
        // Third attempt still points at the *first* attempt.
        let mut second = second;
        second.mark_prepared(None, at(551)).unwrap();
        second
            .fail(
                ErrorInfo::new("provider.timeout", "t"),
                None,
                ProviderUsage::default(),
                at(900),
            )
            .unwrap();
        let third = second
            .retry_after_failure(RetryReason::Timeout, "exponential", 1000, at(1900))
            .unwrap();
        assert_eq!(third.attempt, 3);
        assert_eq!(third.original_invocation_id, Some(first.id));
        assert_eq!(third.retry.unwrap().previous_invocation_id, second.id);
    }

    #[test]
    fn only_failed_attempts_can_be_retried() {
        let i = inv();
        assert!(
            i.retry_after_failure(RetryReason::Other, "p", 0, at(1))
                .is_err()
        );
        let mut c = inv();
        c.cancel(at(1)).unwrap();
        assert!(
            c.retry_after_failure(RetryReason::Other, "p", 0, at(2))
                .is_err()
        );
    }

    #[test]
    fn usage_distinguishes_reported_from_estimated() {
        let est = TokenUsage {
            input_tokens: 5,
            ..Default::default()
        };
        let rep = TokenUsage {
            input_tokens: 7,
            ..Default::default()
        };
        assert!(ProviderUsage::default().effective().is_none());
        assert!(ProviderUsage::estimated(est).is_estimate());
        let both = ProviderUsage {
            reported: Some(rep),
            estimated: Some(est),
        };
        assert_eq!(both.effective(), Some(rep));
        assert!(!both.is_estimate());
    }

    #[test]
    fn raw_payloads_need_diagnostic_capture() {
        let mut i = inv();
        let r = Some(ArtifactRef::new(crate::ids::ArtifactId::new()));
        for p in [CapturePolicy::Minimal, CapturePolicy::Standard] {
            assert!(i.attach_raw_payloads(p, r.clone(), None).is_err());
        }
        assert!(i.raw_request.is_none());
        i.attach_raw_payloads(CapturePolicy::Diagnostic, r.clone(), r.clone())
            .unwrap();
        assert!(i.raw_request.is_some() && i.raw_response.is_some());
    }

    #[test]
    fn serde_roundtrip_with_old_minimal_json() {
        let i = inv();
        let j = serde_json::to_string(&i).unwrap();
        assert_eq!(serde_json::from_str::<ProviderInvocation>(&j).unwrap(), i);
        // Optional fields may be absent in older records.
        let mut v = serde_json::to_value(&i).unwrap();
        let o = v.as_object_mut().unwrap();
        for k in [
            "usage",
            "request_params",
            "trace_id",
            "retry",
            "raw_request",
            "time_to_first_token_ms",
        ] {
            o.remove(k);
        }
        assert!(serde_json::from_value::<ProviderInvocation>(v).is_ok());
    }
}
