//! The local trace store (PRD 04 §6.2, §12.5): spans recorded by the runtime,
//! provider and tool paths, read back by `trace.get` / `span.get`.
//!
//! Spans are correlation and timing data, never content. Recording is
//! best-effort for the writer (a failed span write never fails a turn), but a
//! recorded span is durable and survives restarts. Identity is
//! `(trace_id, span_id)`; [`SpanStore::record`] is an **upsert that merges**
//! with the stored span by [`SpanRecord::merged_with`], so the start and the
//! end of an operation can be recorded independently and in any order.

use async_trait::async_trait;
use craft_domain::entities::SpanRecord;
use craft_domain::ids::SessionId;
use craft_domain::trace::{SpanId, TraceId};

use super::error::PortResult;
use super::page::{Page, PageRequest};

/// Durable span storage.
#[async_trait]
pub trait SpanStore: Send + Sync {
    /// Insert the span, or merge it into the stored one with the same
    /// `(trace_id, span_id)` ([`SpanRecord::merged_with`]).
    async fn record(&self, span: SpanRecord) -> PortResult<()>;

    /// Spans of a trace ordered by `(started_at, span_id)`, paged.
    async fn list_trace(&self, trace: &TraceId, page: &PageRequest)
    -> PortResult<Page<SpanRecord>>;

    /// One span. Span ids are random 64-bit values, unique in practice; a
    /// `trace` narrows the lookup and makes it exact.
    /// [`PortError::NotFound`](super::PortError::NotFound) when absent.
    async fn get(&self, span: &SpanId, trace: Option<&TraceId>) -> PortResult<SpanRecord>;

    /// Direct children of `parent` within `trace`, ordered by
    /// `(started_at, span_id)`, at most `limit` (clamped to the page maximum).
    async fn children(
        &self,
        trace: &TraceId,
        parent: &SpanId,
        limit: u32,
    ) -> PortResult<Vec<SpanRecord>>;

    /// Spans recorded for a session ordered by `(started_at, span_id)`, paged
    /// (diagnostic export, per-session trace listing).
    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<SpanRecord>>;
}
