use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{EntityRef, JsonObject, default_schema_version, is_empty_object};
use crate::ids::{AgentId, ExecutionId, SessionId, SpanId, TraceId};

wire_enum!(
    /// Span kind (OpenTelemetry-compatible).
    SpanKind {
        /// Internal operation.
        Internal => "internal",
        /// Outgoing request (for example a provider call).
        Client => "client",
        /// Incoming request handling.
        Server => "server",
        /// Message producer.
        Producer => "producer",
        /// Message consumer.
        Consumer => "consumer",
    }
);

wire_enum!(
    /// Span outcome.
    SpanStatus {
        /// Not set.
        Unset => "unset",
        /// Succeeded.
        Ok => "ok",
        /// Failed.
        Error => "error",
    }
);

/// A timed operation within a trace (PRD 04 section 12.5). Attributes are
/// allow-listed and sanitized: never prompts, tool outputs or credentials.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Span {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Span id.
    pub span_id: SpanId,
    /// Trace.
    pub trace_id: TraceId,
    /// Parent span; absent for the root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_span_id: Option<SpanId>,
    /// Operation name, for example `provider.invocation` or `tool.execution`.
    pub name: String,
    /// Kind.
    pub kind: SpanKind,
    /// Outcome.
    pub status: SpanStatus,
    /// Error description, for `error` spans.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_message: Option<String>,
    /// Session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Start time.
    pub started_at: DateTime<Utc>,
    /// End time; absent while running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    /// Duration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Sanitized attributes. Metric-style high-cardinality identifiers live
    /// here, never in metric labels.
    #[serde(default, skip_serializing_if = "is_empty_object")]
    pub attributes: JsonObject,
    /// Correlation with transcript entries, events and invocations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<EntityRef>,
}

/// Summary of a trace (`trace.get`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceSummary {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Trace.
    pub trace_id: TraceId,
    /// Session the trace belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Execution the trace belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Root span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_span_id: Option<SpanId>,
    /// Start time.
    pub started_at: DateTime<Utc>,
    /// End time; absent while the trace is running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    /// Duration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Number of spans in the trace.
    #[serde(default)]
    pub span_count: u32,
    /// Number of spans with `error` status.
    #[serde(default)]
    pub error_count: u32,
    /// The longest chain of dependent spans from the root (critical path), in
    /// order. Absent when not computed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub critical_path: Vec<SpanId>,
    /// Spans that dominate the duration, slowest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slowest_spans: Vec<SpanId>,
    /// Spans that failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_spans: Vec<SpanId>,
}
