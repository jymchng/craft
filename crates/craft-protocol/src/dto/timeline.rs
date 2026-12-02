use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Severity, default_schema_version};
use crate::events::EventFilter;
use crate::ids::{AgentId, EventId, ExecutionId, SpanId, TraceId, TurnId, WorkerId};

wire_enum!(
    /// Kind of resource an [`EntityRef`] points to.
    EntityKind {
        /// A session (`ses_...`).
        Session => "session",
        /// An execution (`exn_...`).
        Execution => "execution",
        /// A turn (`trn_...`).
        Turn => "turn",
        /// A transcript entry (`msg_...`).
        Message => "message",
        /// A durable event (`evt_...`).
        Event => "event",
        /// A provider invocation (`pvi_...`).
        ProviderInvocation => "provider_invocation",
        /// A tool invocation (`tli_...`).
        ToolInvocation => "tool_invocation",
        /// A trace.
        Trace => "trace",
        /// A span.
        Span => "span",
        /// A checkpoint (`chk_...`).
        Checkpoint => "checkpoint",
        /// A replay (`rpl_...`).
        Replay => "replay",
        /// An artifact (`art_...`).
        Artifact => "artifact",
        /// An approval request (`apr_...`).
        Approval => "approval",
        /// An agent (`agt_...`).
        Agent => "agent",
        /// A worker (`wrk_...`).
        Worker => "worker",
    }
);

/// A typed link to another record. Debugging views follow these links so a user
/// never correlates unrelated logs by hand (PRD 04 section 12.6): every error
/// links to its transcript entry, event, span, invocation, execution and
/// checkpoint where applicable.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EntityRef {
    /// What kind of record.
    pub kind: EntityKind,
    /// Its identifier (a prefixed id, or a trace/span token).
    pub id: String,
}

impl EntityRef {
    /// Builds a reference.
    #[must_use]
    pub fn new(kind: EntityKind, id: impl Into<String>) -> Self {
        Self {
            kind,
            id: id.into(),
        }
    }
}

/// One row of the unified chronological timeline (`execution.timeline`,
/// `replay.timeline`).
///
/// Entries are ordered by `sequence` (the authoritative per-session event
/// sequence), never by timestamps: clocks of distributed workers are not
/// synchronized. `occurred_at` is shown for diagnosis only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineEntry {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Event sequence of the entry within its session.
    pub sequence: u64,
    /// The durable event the entry was derived from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<EventId>,
    /// Dotted event type, for example `provider.invocation.failed`.
    pub event_type: String,
    /// Severity, for filtering and highlighting.
    pub severity: Severity,
    /// One-line, already sanitized description.
    pub summary: String,
    /// When the action occurred at its source.
    pub occurred_at: DateTime<Utc>,
    /// When the event store recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_at: Option<DateTime<Utc>>,
    /// Execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Worker, for execution-plane activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<WorkerId>,
    /// Turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Provider identifier, for provider activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Model identifier, for provider activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Tool name, for tool activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Trace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<TraceId>,
    /// Span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_id: Option<SpanId>,
    /// Duration of the operation, for entries that end an operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// The record the entry is about; fetch it to expand the operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<EntityRef>,
    /// Related records (transcript entry, span, invocation, checkpoint...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<EntityRef>,
    /// Small, sanitized structured detail; never raw payloads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

const fn severity_rank(severity: Severity) -> u8 {
    match severity {
        Severity::Info => 0,
        Severity::Warning => 1,
        // Unknown severities are shown rather than hidden.
        Severity::Error | Severity::Unknown => 2,
    }
}

/// Filters of the unified timeline (PRD 04 section 12.2). Every non-empty list
/// is an OR within the field; fields combine with AND.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineFilter {
    /// Executions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub execution_ids: Vec<ExecutionId>,
    /// Agents.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_ids: Vec<AgentId>,
    /// Workers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub worker_ids: Vec<WorkerId>,
    /// Event type include patterns (exact, or a `prefix.*` wildcard).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<String>,
    /// Event type exclude patterns; take precedence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_types: Vec<String>,
    /// Provider identifiers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<String>,
    /// Tool names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// Minimum severity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_severity: Option<Severity>,
    /// Only entries that occurred at or after this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<DateTime<Utc>>,
    /// Only entries that occurred before this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<DateTime<Utc>>,
}

impl TimelineFilter {
    /// Whether the filter selects everything.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// The event type patterns as an [`EventFilter`].
    #[must_use]
    pub fn event_filter(&self) -> EventFilter {
        EventFilter {
            types: self.types.clone(),
            exclude_types: self.exclude_types.clone(),
            turn_id: None,
        }
    }

    /// Reference implementation of the filter semantics; servers filter in the
    /// store and clients may re-apply it to cached entries.
    #[must_use]
    pub fn matches(&self, entry: &TimelineEntry) -> bool {
        fn any_of<T: PartialEq>(wanted: &[T], value: Option<&T>) -> bool {
            wanted.is_empty() || value.is_some_and(|v| wanted.contains(v))
        }
        let strs = |wanted: &[String], value: &Option<String>| {
            wanted.is_empty() || value.as_ref().is_some_and(|v| wanted.contains(v))
        };
        if !any_of(&self.execution_ids, entry.execution_id.as_ref())
            || !any_of(&self.agent_ids, entry.agent_id.as_ref())
            || !any_of(&self.worker_ids, entry.worker_id.as_ref())
            || !strs(&self.providers, &entry.provider)
            || !strs(&self.tools, &entry.tool)
        {
            return false;
        }
        if (!self.types.is_empty() || !self.exclude_types.is_empty())
            && !self.event_filter().matches_type(&entry.event_type)
        {
            return false;
        }
        if let Some(min) = self.min_severity
            && severity_rank(entry.severity) < severity_rank(min)
        {
            return false;
        }
        if self.since.is_some_and(|since| entry.occurred_at < since) {
            return false;
        }
        if self.until.is_some_and(|until| entry.occurred_at >= until) {
            return false;
        }
        true
    }
}
