//! Trace views over the local span store (PRD 04 §12.5): summaries with the
//! critical path, slowest and failed spans, and parent/child navigation.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use craft_domain::entities::SpanRecord;
use craft_domain::ids::{ExecutionId, SessionId};
use craft_domain::trace::{SpanId, TraceId};

use crate::ports::{MAX_PAGE_LIMIT, PageRequest};
use crate::services::context::ServiceContext;
use crate::services::error::{ServiceError, ServiceResult};

/// Spans considered when summarising one trace.
pub(crate) const MAX_TRACE_SPANS: usize = 5_000;
/// Slowest spans reported.
const SLOWEST: usize = 5;

/// Summary of one trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceOverview {
    /// Trace.
    pub trace_id: TraceId,
    /// Session of the root span.
    pub session_id: Option<SessionId>,
    /// Execution of the root span.
    pub execution_id: Option<ExecutionId>,
    /// Root span (the earliest span without a parent in the trace).
    pub root_span_id: Option<SpanId>,
    /// Earliest start.
    pub started_at: DateTime<Utc>,
    /// Latest end, when every span ended.
    pub ended_at: Option<DateTime<Utc>>,
    /// `ended_at - started_at`.
    pub duration_ms: Option<u64>,
    /// Spans in the trace.
    pub span_count: u32,
    /// Failed spans.
    pub error_count: u32,
    /// Root-to-leaf chain following, at each level, the child that ends last.
    pub critical_path: Vec<SpanId>,
    /// Longest spans, longest first.
    pub slowest_spans: Vec<SpanId>,
    /// Failed spans in start order.
    pub failed_spans: Vec<SpanId>,
}

/// Summarise `spans` (all spans of one trace, any order).
#[must_use]
pub fn overview(trace_id: TraceId, spans: &[SpanRecord]) -> Option<TraceOverview> {
    let started_at = spans.iter().map(|s| s.started_at).min()?;
    let all_ended = spans.iter().all(|s| s.ended_at.is_some());
    let ended_at = if all_ended {
        spans.iter().filter_map(|s| s.ended_at).max()
    } else {
        None
    };
    let ids: std::collections::HashSet<SpanId> = spans.iter().map(|s| s.span_id).collect();
    let mut roots: Vec<&SpanRecord> = spans
        .iter()
        .filter(|s| s.parent_span_id.is_none_or(|p| !ids.contains(&p)))
        .collect();
    roots.sort_by_key(|s| (s.started_at, s.span_id));
    let root = roots.first().copied();
    let mut children: HashMap<SpanId, Vec<&SpanRecord>> = HashMap::new();
    for s in spans {
        if let Some(p) = s.parent_span_id {
            children.entry(p).or_default().push(s);
        }
    }
    let mut critical_path = Vec::new();
    let mut cursor = root;
    let mut guard = 0;
    while let Some(s) = cursor {
        critical_path.push(s.span_id);
        guard += 1;
        if guard > spans.len() {
            break;
        }
        cursor = children.get(&s.span_id).and_then(|c| {
            c.iter()
                .copied()
                .max_by_key(|c| (c.ended_at.unwrap_or(DateTime::<Utc>::MAX_UTC), c.span_id))
        });
    }
    let mut by_duration: Vec<&SpanRecord> = spans.iter().filter(|s| s.ended_at.is_some()).collect();
    by_duration.sort_by_key(|s| (std::cmp::Reverse(s.duration_ms().unwrap_or(0)), s.span_id));
    let mut failed: Vec<&SpanRecord> = spans.iter().filter(|s| s.is_failed()).collect();
    failed.sort_by_key(|s| (s.started_at, s.span_id));
    Some(TraceOverview {
        trace_id,
        session_id: root.and_then(|r| r.session_id),
        execution_id: root.and_then(|r| r.execution_id),
        root_span_id: root.map(|r| r.span_id),
        started_at,
        ended_at,
        duration_ms: ended_at
            .map(|e| u64::try_from((e - started_at).num_milliseconds().max(0)).unwrap_or(0)),
        span_count: u32::try_from(spans.len()).unwrap_or(u32::MAX),
        error_count: u32::try_from(failed.len()).unwrap_or(u32::MAX),
        critical_path,
        slowest_spans: by_duration
            .iter()
            .take(SLOWEST)
            .map(|s| s.span_id)
            .collect(),
        failed_spans: failed.iter().map(|s| s.span_id).collect(),
    })
}

/// Order spans parents before children (depth-first by start time), keeping
/// orphans (parents outside the page) at the top level.
#[must_use]
pub fn tree_order(spans: Vec<SpanRecord>) -> Vec<SpanRecord> {
    let ids: std::collections::HashSet<SpanId> = spans.iter().map(|s| s.span_id).collect();
    let mut children: BTreeMap<SpanId, Vec<SpanRecord>> = BTreeMap::new();
    let mut roots = Vec::new();
    for s in spans {
        match s.parent_span_id {
            Some(p) if ids.contains(&p) && p != s.span_id => children.entry(p).or_default().push(s),
            _ => roots.push(s),
        }
    }
    let key = |s: &SpanRecord| (s.started_at, s.span_id);
    roots.sort_by_key(key);
    for c in children.values_mut() {
        c.sort_by_key(key);
    }
    let mut out = Vec::new();
    let mut stack: Vec<SpanRecord> = roots.into_iter().rev().collect();
    while let Some(s) = stack.pop() {
        if let Some(mut kids) = children.remove(&s.span_id) {
            kids.reverse();
            stack.extend(kids);
        }
        out.push(s);
    }
    // Cycles (corrupt data) leave entries in `children`; append them flat.
    out.extend(children.into_values().flatten());
    out
}

/// Every span of a trace (bounded).
pub(crate) async fn load_trace(
    ctx: &ServiceContext,
    trace: &TraceId,
) -> ServiceResult<(Vec<SpanRecord>, bool)> {
    let mut out = Vec::new();
    let mut page = PageRequest::first(MAX_PAGE_LIMIT);
    loop {
        let p = ctx.ports.spans.list_trace(trace, &page).await?;
        out.extend(p.items);
        match p.next_cursor {
            Some(c) if out.len() < MAX_TRACE_SPANS => page = PageRequest::after(c, MAX_PAGE_LIMIT),
            Some(_) => return Ok((out, true)),
            None => return Ok((out, false)),
        }
    }
}

/// The session a trace belongs to (for authorization): the first span that
/// names one.
pub(crate) fn trace_session(spans: &[SpanRecord]) -> ServiceResult<SessionId> {
    spans
        .iter()
        .find_map(|s| s.session_id)
        .ok_or_else(|| ServiceError::not_found("trace", "session"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_domain::clock::test_epoch;
    use craft_domain::entities::SpanStatus;

    fn span(parent: Option<SpanId>, start: i64, end: i64, failed: bool) -> SpanRecord {
        let t0 = test_epoch();
        let mut s = SpanRecord::start(
            TraceId::from_bytes([1; 16]).unwrap(),
            SpanId::new(),
            parent,
            "op",
            t0 + chrono::Duration::milliseconds(start),
        );
        s.end(
            if failed {
                SpanStatus::Error
            } else {
                SpanStatus::Ok
            },
            None,
            t0 + chrono::Duration::milliseconds(end),
        );
        s
    }

    #[test]
    fn critical_path_slowest_and_failed() {
        let root = span(None, 0, 100, false);
        let a = span(Some(root.span_id), 1, 30, false);
        let b = span(Some(root.span_id), 31, 95, true);
        let b1 = span(Some(b.span_id), 40, 90, false);
        let spans = vec![b1.clone(), a.clone(), root.clone(), b.clone()];
        let o = overview(TraceId::from_bytes([1; 16]).unwrap(), &spans).unwrap();
        assert_eq!(o.root_span_id, Some(root.span_id));
        assert_eq!(o.critical_path, vec![root.span_id, b.span_id, b1.span_id]);
        assert_eq!(o.slowest_spans[0], root.span_id);
        assert_eq!(o.failed_spans, vec![b.span_id]);
        assert_eq!(o.duration_ms, Some(100));
        let ordered: Vec<SpanId> = tree_order(spans).iter().map(|s| s.span_id).collect();
        assert_eq!(
            ordered,
            vec![root.span_id, a.span_id, b.span_id, b1.span_id]
        );
    }
}
