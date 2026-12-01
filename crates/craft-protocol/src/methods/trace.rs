//! `trace.get` and `span.get` (PRD 04 section 12.5).

use serde::{Deserialize, Serialize};

use super::is_false;
use crate::dto::{Span, TraceSummary};
use crate::ids::{SpanId, TraceId};
use crate::pagination::{PageInfo, PageRequest};

/// Params of `trace.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceGetParams {
    /// Trace.
    pub trace_id: TraceId,
    /// Return the spans (paged, parents before children) as well as the summary.
    /// Default true.
    #[serde(default = "default_true")]
    pub include_spans: bool,
    /// Pagination of spans.
    #[serde(flatten)]
    pub page: PageRequest,
}

fn default_true() -> bool {
    true
}

/// Result of `trace.get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceGetResult {
    /// Summary with critical path and slow/failed span ids.
    pub trace: TraceSummary,
    /// A page of spans; empty when `include_spans` was false.
    #[serde(default)]
    pub spans: Vec<Span>,
    /// Pagination of spans.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `span.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpanGetParams {
    /// Span.
    pub span_id: SpanId,
    /// Trace, to disambiguate when span ids are only unique within a trace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<TraceId>,
    /// Also return the direct children (bounded by the page limit).
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_children: bool,
}

/// Result of `span.get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpanGetResult {
    /// The span.
    pub span: Span,
    /// Direct children, when requested.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Span>,
    /// True when more children exist than were returned.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_more_children: bool,
}
