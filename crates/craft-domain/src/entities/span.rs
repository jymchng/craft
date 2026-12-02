//! Locally recorded trace spans (PRD 04 §6.2, §12.5).
//!
//! A [`SpanRecord`] is one timed operation of a trace: an agent turn, a
//! provider invocation attempt, a tool invocation, an approval wait. Spans are
//! correlation and timing data only: attributes are small, sanitized values
//! (names, statuses, counts, ids) and never prompt, response or tool content.
//!
//! Span identity is `(trace_id, span_id)`. Spans of durable records use a
//! **deterministic** span id derived from the record id ([`span_id_for`]), so
//! a span recorded again after a restart updates the same row instead of
//! creating a duplicate.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::common::{ErrorInfo, Metadata};
use crate::ids::{ExecutionId, ProviderInvocationId, SessionId, ToolExecutionId, TurnId};
use crate::names::AgentId;
use crate::trace::{SpanId, TraceId};

/// Role of a span (OpenTelemetry span kinds).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpanKind {
    /// In-process operation.
    #[default]
    Internal,
    /// Outgoing call (provider request).
    Client,
    /// Incoming request.
    Server,
    /// Message production.
    Producer,
    /// Message consumption.
    Consumer,
}

/// Outcome of a span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpanStatus {
    /// Still running or no outcome recorded.
    #[default]
    Unset,
    /// Succeeded.
    Ok,
    /// Failed.
    Error,
}

/// One recorded span.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpanRecord {
    /// Trace.
    pub trace_id: TraceId,
    /// Span.
    pub span_id: SpanId,
    /// Parent span within the same trace.
    #[serde(default)]
    pub parent_span_id: Option<SpanId>,
    /// Operation name (`agent.turn`, `provider.invocation`, `tool.execution`, ...).
    pub name: String,
    /// Kind.
    #[serde(default)]
    pub kind: SpanKind,
    /// Outcome.
    #[serde(default)]
    pub status: SpanStatus,
    /// Structured, sanitized error of a failed span.
    #[serde(default)]
    pub error: Option<ErrorInfo>,
    /// Session.
    #[serde(default)]
    pub session_id: Option<SessionId>,
    /// Execution.
    #[serde(default)]
    pub execution_id: Option<ExecutionId>,
    /// Turn.
    #[serde(default)]
    pub turn_id: Option<TurnId>,
    /// Agent.
    #[serde(default)]
    pub agent_id: Option<AgentId>,
    /// Provider invocation this span measures.
    #[serde(default)]
    pub provider_invocation_id: Option<ProviderInvocationId>,
    /// Tool invocation this span measures.
    #[serde(default)]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Start.
    pub started_at: DateTime<Utc>,
    /// End; `None` while running.
    #[serde(default)]
    pub ended_at: Option<DateTime<Utc>>,
    /// Small sanitized attributes (never content).
    #[serde(default)]
    pub attributes: Metadata,
}

impl SpanRecord {
    /// A running span.
    #[must_use]
    pub fn start(
        trace_id: TraceId,
        span_id: SpanId,
        parent_span_id: Option<SpanId>,
        name: impl Into<String>,
        started_at: DateTime<Utc>,
    ) -> Self {
        Self {
            trace_id,
            span_id,
            parent_span_id,
            name: name.into(),
            kind: SpanKind::Internal,
            status: SpanStatus::Unset,
            error: None,
            session_id: None,
            execution_id: None,
            turn_id: None,
            agent_id: None,
            provider_invocation_id: None,
            tool_execution_id: None,
            started_at,
            ended_at: None,
            attributes: Metadata::new(),
        }
    }

    /// End the span (idempotent: the first end wins unless `status` reports
    /// an error that was not recorded yet).
    pub fn end(&mut self, status: SpanStatus, error: Option<ErrorInfo>, at: DateTime<Utc>) {
        if self.ended_at.is_none() {
            self.ended_at = Some(at.max(self.started_at));
        }
        if self.status != SpanStatus::Error {
            self.status = status;
        }
        if error.is_some() && self.error.is_none() {
            self.error = error;
        }
    }

    /// Merge a newer observation of the same span into this one: the earliest
    /// start wins, an end is never lost, an error status is sticky, optional
    /// references and attributes are filled from the newer record.
    #[must_use]
    pub fn merged_with(mut self, newer: SpanRecord) -> SpanRecord {
        self.started_at = self.started_at.min(newer.started_at);
        if newer.ended_at.is_some() {
            self.ended_at = match (self.ended_at, newer.ended_at) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
        }
        if self.status != SpanStatus::Error && newer.status != SpanStatus::Unset {
            self.status = newer.status;
        }
        if self.error.is_none() {
            self.error = newer.error;
        }
        if newer.parent_span_id.is_some() {
            self.parent_span_id = newer.parent_span_id;
        }
        if self.name.is_empty() {
            self.name = newer.name;
        }
        if newer.kind != SpanKind::Internal {
            self.kind = newer.kind;
        }
        self.session_id = newer.session_id.or(self.session_id);
        self.execution_id = newer.execution_id.or(self.execution_id);
        self.turn_id = newer.turn_id.or(self.turn_id);
        self.agent_id = newer.agent_id.or(self.agent_id.take());
        self.provider_invocation_id = newer.provider_invocation_id.or(self.provider_invocation_id);
        self.tool_execution_id = newer.tool_execution_id.or(self.tool_execution_id);
        self.attributes.extend(newer.attributes);
        self
    }

    /// Duration in milliseconds, once ended.
    #[must_use]
    pub fn duration_ms(&self) -> Option<u64> {
        self.ended_at.map(|end| {
            u64::try_from((end - self.started_at).num_milliseconds().max(0)).unwrap_or(0)
        })
    }

    /// Whether the span failed.
    #[must_use]
    pub fn is_failed(&self) -> bool {
        self.status == SpanStatus::Error
    }
}

/// The deterministic span id of a durable record: the random half of its
/// UUID. A record's span keeps its identity across restarts and re-records.
#[must_use]
pub fn span_id_for(uuid: Uuid) -> SpanId {
    let mut out = [0u8; 8];
    out.copy_from_slice(&uuid.as_bytes()[8..]);
    // The UUID variant bits make the second half non-zero; fall back to a
    // fresh id should a hand-made all-zero UUID ever appear.
    SpanId::from_bytes(out).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;

    #[test]
    fn end_is_idempotent_and_keeps_errors() {
        let t0 = test_epoch();
        let mut s = SpanRecord::start(TraceId::new(), SpanId::new(), None, "agent.turn", t0);
        assert_eq!(s.duration_ms(), None);
        s.end(
            SpanStatus::Error,
            Some(ErrorInfo::new("x", "y")),
            t0 + chrono::Duration::milliseconds(15),
        );
        s.end(
            SpanStatus::Ok,
            None,
            t0 + chrono::Duration::milliseconds(99),
        );
        assert_eq!(s.duration_ms(), Some(15));
        assert!(s.is_failed());
        assert_eq!(s.error.as_ref().map(|e| e.code.as_str()), Some("x"));
    }

    #[test]
    fn record_span_ids_are_deterministic() {
        let id = ToolExecutionId::new();
        assert_eq!(span_id_for(id.as_uuid()), span_id_for(id.as_uuid()));
        assert_ne!(
            span_id_for(id.as_uuid()),
            span_id_for(ToolExecutionId::new().as_uuid())
        );
    }

    #[test]
    fn serde_roundtrip() {
        let mut s = SpanRecord::start(
            TraceId::new(),
            SpanId::new(),
            Some(SpanId::new()),
            "tool.execution",
            test_epoch(),
        );
        s.attributes
            .insert("tool".into(), serde_json::json!("get_time"));
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<SpanRecord>(&j).unwrap(), s);
    }
}
