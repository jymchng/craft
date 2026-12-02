//! The unified execution timeline (PRD 04 §12.2): one chronological list of
//! everything that happened in a session, built from the durable event log
//! and the records events refer to. Ordered by event sequence, never by
//! timestamps. Entries carry typed links to the transcript item, event, span,
//! provider/tool invocation, execution, checkpoint, replay or approval they
//! concern, so an error is one hop from its context.
//!
//! Summaries are built from identifiers and small classification values only
//! (event type, tool and provider names, statuses, error codes); item content
//! never appears in a timeline entry.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use craft_domain::entities::{ProviderInvocation, ToolExecution};
use craft_domain::events::Event;
use craft_domain::ids::{
    ApprovalId, CheckpointId, EventId, ExecutionId, ItemId, ProviderInvocationId, ReplayId,
    SessionId, ToolExecutionId, TurnId, WorkerId,
};
use craft_domain::sequence::Sequence;
use craft_domain::trace::{SpanId, TraceId};
use serde_json::Value;

use crate::ports::EventFilter;
use crate::services::context::ServiceContext;
use crate::services::error::{ServiceError, ServiceResult};

/// Importance of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TimelineSeverity {
    /// Normal progress.
    Info,
    /// Something unusual but not a failure (denied, cancelled, retried,
    /// interrupted, diverged).
    Warning,
    /// A failure.
    Error,
}

/// A typed reference to a record.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EntityLink {
    /// A session.
    Session(SessionId),
    /// An execution.
    Execution(ExecutionId),
    /// A turn.
    Turn(TurnId),
    /// A transcript item.
    Item(ItemId),
    /// An event.
    Event(EventId),
    /// A provider invocation attempt.
    ProviderInvocation(ProviderInvocationId),
    /// A tool invocation.
    ToolExecution(ToolExecutionId),
    /// A trace.
    Trace(TraceId),
    /// A span.
    Span(SpanId),
    /// A checkpoint.
    Checkpoint(CheckpointId),
    /// A replay.
    Replay(ReplayId),
    /// An approval.
    Approval(ApprovalId),
    /// A worker.
    Worker(WorkerId),
}

/// One timeline entry.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineEntry {
    /// Event sequence (the ordering key).
    pub sequence: Sequence,
    /// Event id.
    pub event_id: EventId,
    /// Dotted event type.
    pub event_type: String,
    /// Importance.
    pub severity: TimelineSeverity,
    /// Short sanitized summary.
    pub summary: String,
    /// When it happened (diagnostic).
    pub occurred_at: DateTime<Utc>,
    /// When it was recorded (diagnostic).
    pub recorded_at: DateTime<Utc>,
    /// Execution.
    pub execution_id: Option<ExecutionId>,
    /// Agent.
    pub agent_id: Option<String>,
    /// Worker.
    pub worker_id: Option<WorkerId>,
    /// Turn.
    pub turn_id: Option<TurnId>,
    /// Provider.
    pub provider: Option<String>,
    /// Model.
    pub model: Option<String>,
    /// Tool.
    pub tool: Option<String>,
    /// Trace.
    pub trace_id: Option<TraceId>,
    /// Span.
    pub span_id: Option<SpanId>,
    /// Duration of the operation this entry completes.
    pub duration_ms: Option<u64>,
    /// The record the entry is about.
    pub subject: Option<EntityLink>,
    /// Further navigation targets.
    pub links: Vec<EntityLink>,
}

/// Filters (AND across fields, OR within a field) and paging.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimelineQuery {
    /// Executions.
    pub execution_ids: Vec<ExecutionId>,
    /// Agents.
    pub agent_ids: Vec<String>,
    /// Workers.
    pub worker_ids: Vec<WorkerId>,
    /// Event type patterns (`provider.*`, `tool.execution.completed`, `*`).
    pub types: Vec<String>,
    /// Excluded type patterns.
    pub exclude_types: Vec<String>,
    /// Providers.
    pub providers: Vec<String>,
    /// Tools.
    pub tools: Vec<String>,
    /// Minimum severity.
    pub min_severity: Option<TimelineSeverity>,
    /// Occurred at or after.
    pub since: Option<DateTime<Utc>>,
    /// Occurred before.
    pub until: Option<DateTime<Utc>>,
    /// Only entries after this sequence.
    pub after_sequence: Option<u64>,
    /// Newest first.
    pub descending: bool,
    /// Page size.
    pub limit: u32,
    /// Continuation cursor from a previous page.
    pub cursor: Option<String>,
}

/// A page of the timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelinePage {
    /// Entries in the requested order.
    pub entries: Vec<TimelineEntry>,
    /// The session's event head when read.
    pub head_sequence: Option<Sequence>,
    /// Cursor for the next page, if more events remain to be scanned.
    pub next_cursor: Option<String>,
}

/// Whether `event_type` matches a type pattern (`*`, `prefix.*`, exact).
#[must_use]
pub fn type_matches(pattern: &str, event_type: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    match pattern.strip_suffix(".*") {
        Some(prefix) => {
            event_type == prefix
                || event_type
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('.'))
        }
        None => pattern == event_type,
    }
}

/// The severity implied by an event type (and its payload's error).
#[must_use]
pub fn severity_of(event_type: &str, payload: &Value) -> TimelineSeverity {
    let last = event_type.rsplit('.').next().unwrap_or(event_type);
    if matches!(last, "failed" | "error" | "corrupt" | "crashed" | "lost")
        || event_type.contains("failed")
    {
        return TimelineSeverity::Error;
    }
    if matches!(
        last,
        "denied"
            | "rejected"
            | "cancelled"
            | "interrupted"
            | "expired"
            | "diverged"
            | "retrying"
            | "retried"
            | "timed_out"
            | "needs_intervention"
            | "recovered"
    ) {
        return TimelineSeverity::Warning;
    }
    if payload.get("error").is_some_and(|e| !e.is_null()) {
        return TimelineSeverity::Warning;
    }
    TimelineSeverity::Info
}

fn parse<T: std::str::FromStr>(v: &Value, key: &str) -> Option<T> {
    v.get(key)
        .and_then(Value::as_str)
        .and_then(|s| s.parse().ok())
}

fn short(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(|s| s.chars().take(64).collect())
}

/// Records referenced by a batch of events, loaded once.
#[derive(Default)]
struct Loaded {
    invocations: BTreeMap<ProviderInvocationId, ProviderInvocation>,
    tools: BTreeMap<ToolExecutionId, ToolExecution>,
}

async fn load(ctx: &ServiceContext, events: &[(Event, Value)]) -> Loaded {
    let mut want_inv = BTreeSet::new();
    let mut want_tool = BTreeSet::new();
    for (_, p) in events {
        if let Some(i) = parse::<ProviderInvocationId>(p, "invocation_id") {
            want_inv.insert(i);
        }
        if let Some(t) = parse::<ToolExecutionId>(p, "tool_execution_id") {
            want_tool.insert(t);
        }
    }
    let mut out = Loaded::default();
    for i in want_inv {
        if let Ok(r) = ctx.ports.provider_invocations.get(&i).await {
            out.invocations.insert(i, r);
        }
    }
    for t in want_tool {
        if let Ok(r) = ctx.ports.tool_executions.get(&t).await {
            out.tools.insert(t, r);
        }
    }
    out
}

fn entry(event: &Event, payload: &Value, loaded: &Loaded) -> TimelineEntry {
    let env = &event.envelope;
    let event_type = env.event_type.as_str().to_owned();
    let mut links = vec![EntityLink::Event(env.event_id)];
    let mut subject = None;
    let mut provider = short(payload, "provider_id");
    let mut model = short(payload, "model_id");
    let mut tool = short(payload, "tool_id");
    let mut agent_id = short(payload, "agent_id");
    let worker_id = parse::<WorkerId>(payload, "worker_id");
    let mut duration_ms = None;
    let mut details: Vec<String> = Vec::new();

    if let Some(i) = parse::<ProviderInvocationId>(payload, "invocation_id") {
        subject = Some(EntityLink::ProviderInvocation(i));
        if let Some(r) = loaded.invocations.get(&i) {
            provider.get_or_insert_with(|| r.provider_id.to_string());
            model.get_or_insert_with(|| r.model_id.to_string());
            if event_type.ends_with("completed") || event_type.ends_with("failed") {
                duration_ms = r.latency_ms;
            }
        }
    }
    if let Some(t) = parse::<ToolExecutionId>(payload, "tool_execution_id") {
        let link = EntityLink::ToolExecution(t);
        if subject.is_none() {
            subject = Some(link);
        } else {
            links.push(link);
        }
        if let Some(r) = loaded.tools.get(&t) {
            tool.get_or_insert_with(|| r.tool_id.to_string());
            if let Some(a) = &r.agent_id {
                agent_id.get_or_insert_with(|| a.to_string());
            }
            if let (Some(s), Some(c)) = (r.started_at, r.completed_at)
                && (event_type.ends_with("completed") || event_type.ends_with("failed"))
            {
                duration_ms = u64::try_from((c - s).num_milliseconds().max(0)).ok();
            }
        }
    }
    for (key, mk) in [
        ("item_id", 0u8),
        ("checkpoint_id", 1),
        ("replay_id", 2),
        ("approval_id", 3),
    ] {
        let link = match mk {
            0 => parse::<ItemId>(payload, key).map(EntityLink::Item),
            1 => parse::<CheckpointId>(payload, key).map(EntityLink::Checkpoint),
            2 => parse::<ReplayId>(payload, key).map(EntityLink::Replay),
            _ => parse::<ApprovalId>(payload, key).map(EntityLink::Approval),
        };
        if let Some(l) = link {
            if subject.is_none() {
                subject = Some(l);
            } else {
                links.push(l);
            }
        }
    }
    if let Some(e) = env.execution_id {
        links.push(EntityLink::Execution(e));
    }
    if let Some(t) = env.turn_id {
        links.push(EntityLink::Turn(t));
    }
    if let Some(t) = env.trace_id {
        links.push(EntityLink::Trace(t));
    }
    if let Some(s) = env.span_id {
        links.push(EntityLink::Span(s));
    }
    if let Some(w) = worker_id {
        links.push(EntityLink::Worker(w));
    }
    if let Some(t) = &tool {
        details.push(t.clone());
    }
    if let (Some(p), Some(m)) = (&provider, &model) {
        details.push(format!("{p}/{m}"));
    }
    for key in ["status", "to", "kind", "decision", "finish_reason"] {
        if let Some(v) = payload.get(key).and_then(Value::as_str) {
            details.push(format!("{key}={}", v.chars().take(40).collect::<String>()));
        }
    }
    if let Some(code) = payload
        .get("error")
        .and_then(|e| e.get("code"))
        .and_then(Value::as_str)
    {
        details.push(format!(
            "error={}",
            code.chars().take(64).collect::<String>()
        ));
    }
    let summary = if details.is_empty() {
        event_type.clone()
    } else {
        format!("{event_type} {}", details.join(" "))
    };
    TimelineEntry {
        sequence: event.sequence,
        event_id: env.event_id,
        severity: severity_of(&event_type, payload),
        event_type,
        summary,
        occurred_at: event.occurred_at(),
        recorded_at: event.recorded_at(),
        execution_id: env.execution_id,
        agent_id,
        worker_id,
        turn_id: env.turn_id,
        provider,
        model,
        tool,
        trace_id: env.trace_id,
        span_id: env.span_id,
        duration_ms,
        subject,
        links,
    }
}

impl TimelineQuery {
    /// Whether an entry passes every filter.
    #[must_use]
    pub fn matches(&self, e: &TimelineEntry) -> bool {
        let any = |wanted: &[String], v: &Option<String>| {
            wanted.is_empty() || v.as_ref().is_some_and(|v| wanted.contains(v))
        };
        (self.execution_ids.is_empty()
            || e.execution_id
                .is_some_and(|x| self.execution_ids.contains(&x)))
            && any(&self.agent_ids, &e.agent_id)
            && (self.worker_ids.is_empty()
                || e.worker_id.is_some_and(|w| self.worker_ids.contains(&w)))
            && any(&self.providers, &e.provider)
            && any(&self.tools, &e.tool)
            && (self.types.is_empty() || self.types.iter().any(|p| type_matches(p, &e.event_type)))
            && !self
                .exclude_types
                .iter()
                .any(|p| type_matches(p, &e.event_type))
            && self.min_severity.is_none_or(|m| e.severity >= m)
            && self.since.is_none_or(|s| e.occurred_at >= s)
            && self.until.is_none_or(|u| e.occurred_at < u)
    }
}

/// Events scanned per read.
const CHUNK: u32 = 200;
/// Reads per page before returning a (possibly short) page with a cursor.
const MAX_CHUNKS: usize = 25;

fn cursor_seq(cursor: Option<&str>) -> ServiceResult<Option<u64>> {
    cursor
        .map(|c| {
            c.parse::<u64>()
                .map_err(|_| ServiceError::cursor_invalid("malformed timeline cursor", None))
        })
        .transpose()
}

/// Build a page of the timeline of `session`.
pub(crate) async fn timeline(
    ctx: &ServiceContext,
    session: &SessionId,
    q: &TimelineQuery,
) -> ServiceResult<TimelinePage> {
    let head = ctx.ports.events.last_sequence(session).await?;
    let limit = q.limit.clamp(1, crate::ports::MAX_PAGE_LIMIT) as usize;
    let floor = q.after_sequence.unwrap_or(0);
    let filter = EventFilter {
        exclude_ephemeral: true,
        execution_id: (q.execution_ids.len() == 1).then(|| q.execution_ids[0]),
        ..EventFilter::default()
    };
    let mut entries = Vec::new();
    let mut next_cursor = None;
    let Some(head_seq) = head else {
        return Ok(TimelinePage {
            entries,
            head_sequence: None,
            next_cursor,
        });
    };
    let head_n = head_seq.get();
    if !q.descending {
        let mut after = cursor_seq(q.cursor.as_deref())?.unwrap_or(0).max(floor);
        for _ in 0..MAX_CHUNKS {
            if after >= head_n {
                break;
            }
            let events = ctx
                .ports
                .events
                .read_range(
                    session,
                    (after > 0)
                        .then(|| Sequence::new(after))
                        .transpose()
                        .map_err(ServiceError::internal)?,
                    Some(head_seq),
                    CHUNK,
                    &filter,
                )
                .await?;
            if events.is_empty() {
                after = head_n;
                break;
            }
            let decoded: Vec<(Event, Value)> = events
                .into_iter()
                .map(|e| {
                    let p = e.envelope.payload.to_value().unwrap_or(Value::Null);
                    (e, p)
                })
                .collect();
            let loaded = load(ctx, &decoded).await;
            for (ev, p) in &decoded {
                after = ev.sequence.get();
                let e = entry(ev, p, &loaded);
                if q.matches(&e) {
                    entries.push(e);
                    if entries.len() == limit {
                        break;
                    }
                }
            }
            if entries.len() == limit {
                break;
            }
        }
        if after < head_n {
            next_cursor = Some(after.to_string());
        }
    } else {
        // Newest first: walk backwards in windows of CHUNK sequences.
        let mut before = cursor_seq(q.cursor.as_deref())?.unwrap_or(head_n + 1);
        for _ in 0..MAX_CHUNKS {
            if before <= floor + 1 {
                break;
            }
            let lo = before.saturating_sub(u64::from(CHUNK)).max(floor);
            let through = Sequence::new(before - 1).map_err(ServiceError::internal)?;
            let events = ctx
                .ports
                .events
                .read_range(
                    session,
                    (lo > 0)
                        .then(|| Sequence::new(lo))
                        .transpose()
                        .map_err(ServiceError::internal)?,
                    Some(through),
                    CHUNK,
                    &filter,
                )
                .await?;
            let decoded: Vec<(Event, Value)> = events
                .into_iter()
                .rev()
                .map(|e| {
                    let p = e.envelope.payload.to_value().unwrap_or(Value::Null);
                    (e, p)
                })
                .collect();
            let loaded = load(ctx, &decoded).await;
            let mut stopped = false;
            for (ev, p) in &decoded {
                before = ev.sequence.get();
                let e = entry(ev, p, &loaded);
                if q.matches(&e) {
                    entries.push(e);
                    if entries.len() == limit {
                        stopped = true;
                        break;
                    }
                }
            }
            if !stopped {
                before = lo + 1;
            }
            if entries.len() == limit {
                break;
            }
        }
        if before > floor + 1 {
            next_cursor = Some(before.to_string());
        }
    }
    Ok(TimelinePage {
        entries,
        head_sequence: head,
        next_cursor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn patterns() {
        assert!(type_matches("*", "turn.started"));
        assert!(type_matches("provider.*", "provider.request.sent"));
        assert!(!type_matches("provider.*", "providerx.y"));
        assert!(type_matches("turn.started", "turn.started"));
        assert!(!type_matches("turn.started", "turn.completed"));
    }

    #[test]
    fn severities() {
        assert_eq!(
            severity_of("tool.execution.failed", &json!({})),
            TimelineSeverity::Error
        );
        assert_eq!(
            severity_of("replay.diverged", &json!({})),
            TimelineSeverity::Warning
        );
        assert_eq!(
            severity_of("turn.completed", &json!({})),
            TimelineSeverity::Info
        );
        assert_eq!(
            severity_of("x.y", &json!({"error": {"code": "c"}})),
            TimelineSeverity::Warning
        );
    }
}
