use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{
    ArtifactRef, CaptureLevel, CostUsage, ErrorSummary, JsonObject, TokenUsage,
    default_schema_version, is_empty_object,
};
use crate::ids::{
    AgentId, ExecutionId, MessageId, ProviderInvocationId, SessionId, SpanId, TraceId, TurnId,
};

wire_enum!(
    /// State of one provider invocation (attempt).
    ProviderInvocationStatus {
        /// Request prepared or sent; no terminal outcome yet.
        InProgress => "in_progress",
        /// Finished with a response.
        Completed => "completed",
        /// Finished with an error. A retry is a *new* invocation.
        Failed => "failed",
        /// Cancelled by an interrupt or shutdown.
        Cancelled => "cancelled",
    }
);

impl ProviderInvocationStatus {
    /// Whether the status is terminal.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        !matches!(self, Self::InProgress)
    }
}

/// Token usage of one invocation, keeping what the provider **reported**
/// distinct from what craft **estimated**. Providers do not always report
/// usage, and an estimate must never be presented as a reported figure.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InvocationUsage {
    /// Usage as reported by the provider; absent when it reported none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported: Option<TokenUsage>,
    /// Usage estimated locally (tokenizer approximation); absent when not
    /// computed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated: Option<TokenUsage>,
    /// Cost derived from the reported usage (or the estimate when nothing was
    /// reported).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<CostUsage>,
}

impl InvocationUsage {
    /// The best available figure: reported when present, otherwise estimated.
    #[must_use]
    pub fn effective(&self) -> Option<&TokenUsage> {
        self.reported.as_ref().or(self.estimated.as_ref())
    }

    /// True when the only figure available is an estimate.
    #[must_use]
    pub fn is_estimate_only(&self) -> bool {
        self.reported.is_none() && self.estimated.is_some()
    }
}

/// One element of a retry chain: the outcome of one attempt. Every attempt is
/// preserved; a failed attempt is never overwritten by its successful retry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderAttempt {
    /// The invocation record of the attempt.
    pub invocation_id: ProviderInvocationId,
    /// 1-based attempt number.
    pub attempt: u32,
    /// Outcome.
    pub status: ProviderInvocationStatus,
    /// Start time.
    pub started_at: DateTime<Utc>,
    /// End time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    /// Why the previous attempt was retried (on attempts after the first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_reason: Option<String>,
    /// Backoff waited before this attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backoff_ms: Option<u64>,
    /// HTTP status of the attempt, when it reached the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    /// Provider response or transport error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorSummary>,
}

/// One request to a model provider (PRD 04 sections 3.7 and 7). Records are
/// sanitized: credentials never appear. Raw payloads are never inlined; they
/// are artifacts, listed only to callers holding `raw_payload.read`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderInvocation {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Invocation id (`pvi_...`); one per attempt.
    pub id: ProviderInvocationId,
    /// Owning session.
    pub session_id: SessionId,
    /// Execution.
    pub execution_id: ExecutionId,
    /// Turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Provider identifier, for example `anthropic`.
    pub provider: String,
    /// Model identifier.
    pub model: String,
    /// API endpoint identifier (not a URL with credentials).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// State.
    pub status: ProviderInvocationStatus,
    /// Whether the response was streamed.
    #[serde(default)]
    pub streaming: bool,
    /// 1-based attempt number within the retry chain.
    #[serde(default = "default_attempt")]
    pub attempt: u32,
    /// First invocation of the retry chain (absent on the first attempt).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_invocation_id: Option<ProviderInvocationId>,
    /// The attempt this one retried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_invocation_id: Option<ProviderInvocationId>,
    /// Why the previous attempt was retried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_reason: Option<String>,
    /// Retry policy that applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_policy: Option<String>,
    /// Backoff waited before this attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backoff_ms: Option<u64>,
    /// Sanitized generation parameters (temperature, max tokens, ...).
    #[serde(default, skip_serializing_if = "is_empty_object")]
    pub parameters: JsonObject,
    /// Transcript entries sent as input.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_message_ids: Vec<MessageId>,
    /// Names of the tool definitions offered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_definitions: Vec<String>,
    /// Start time.
    pub started_at: DateTime<Utc>,
    /// End time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    /// Time to first token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_to_first_token_ms: Option<u64>,
    /// Total latency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    /// HTTP status of the response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    /// Request id assigned by the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_request_id: Option<String>,
    /// Finish reason, normalized where possible (`stop`, `tool_use`, `length`...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    /// Reported versus estimated usage.
    #[serde(default)]
    pub usage: InvocationUsage,
    /// Sanitized response metadata (headers after redaction).
    #[serde(default, skip_serializing_if = "is_empty_object")]
    pub response_metadata: JsonObject,
    /// Error details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorSummary>,
    /// Normalized request (craft's provider-independent representation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalized_request: Option<ArtifactRef>,
    /// Normalized, reconstructed response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalized_response: Option<ArtifactRef>,
    /// True when raw payloads were retained, whether or not the caller may see
    /// the references below.
    #[serde(default)]
    pub raw_captured: bool,
    /// Raw request body; only present for callers holding `raw_payload.read`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_request: Option<ArtifactRef>,
    /// Raw response body; only present for callers holding `raw_payload.read`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_response: Option<ArtifactRef>,
    /// Raw stream representation; only present for callers holding
    /// `raw_payload.read`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_stream: Option<ArtifactRef>,
    /// Capture level under which the record was written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_level: Option<CaptureLevel>,
    /// Trace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<TraceId>,
    /// Span of the invocation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_id: Option<SpanId>,
}

fn default_attempt() -> u32 {
    1
}
