//! `execution.*` methods (PRD 04 sections 3.3 and 12.2).

use serde::{Deserialize, Serialize};

use crate::dto::{Execution, ExecutionKind, ExecutionStatus, TimelineEntry, TimelineFilter};
use crate::ids::{AgentId, ExecutionId, SessionId};
use crate::pagination::{PageInfo, PageRequest, SortDirection};

/// Params of `execution.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionListParams {
    /// Session.
    pub session_id: SessionId,
    /// Only these statuses; empty means all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub statuses: Vec<ExecutionStatus>,
    /// Only this kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ExecutionKind>,
    /// Only executions rooted at this agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Order by creation (default newest first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<SortDirection>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `execution.list`. Failed executions stay listed even when a later
/// execution succeeded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutionListResult {
    /// Executions.
    pub items: Vec<Execution>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `execution.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionGetParams {
    /// Execution.
    pub execution_id: ExecutionId,
}

/// Result of `execution.get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutionGetResult {
    /// The execution, including counters.
    pub execution: Execution,
}

/// Params of `execution.timeline`: the unified chronological view of a session
/// (PRD 04 section 12.2). Select one execution with `filter.execution_ids`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionTimelineParams {
    /// Session.
    pub session_id: SessionId,
    /// Filters (agent, worker, event type, provider, tool, execution, severity,
    /// time range).
    #[serde(default, skip_serializing_if = "TimelineFilter::is_empty")]
    pub filter: TimelineFilter,
    /// Only entries with `sequence > after_sequence` (incremental refresh).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_sequence: Option<u64>,
    /// Order by sequence (default ascending).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<SortDirection>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

impl ExecutionTimelineParams {
    /// An unfiltered timeline of `session_id` with default paging.
    #[must_use]
    pub fn new(session_id: SessionId) -> Self {
        Self {
            session_id,
            filter: TimelineFilter::default(),
            after_sequence: None,
            order: None,
            page: PageRequest::default(),
        }
    }
}

/// Result of `execution.timeline`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutionTimelineResult {
    /// Entries ordered by event sequence, never by timestamp.
    pub entries: Vec<TimelineEntry>,
    /// The session's event head when read.
    pub head_event_sequence: u64,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}
