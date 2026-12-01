//! `runtime.*` methods.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::dto::{DiagnosticFinding, Process, Runtime, RuntimeStatus};
use crate::events::EventEnvelope;
use crate::ids::{RuntimeId, SessionId, TurnId};
use crate::pagination::{PageInfo, PageRequest};

/// Params of `runtime.get` and `runtime.inspect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeGetParams {
    /// Runtime.
    pub runtime_id: RuntimeId,
}

/// Result of runtime methods returning one runtime.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuntimeResult {
    /// The runtime.
    pub runtime: Runtime,
}

/// Params of `runtime.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeListParams {
    /// Restrict to a session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Any of these statuses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status: Vec<RuntimeStatus>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `runtime.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuntimeListResult {
    /// Runtimes.
    pub items: Vec<Runtime>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `runtime.restart`: replace the runtime with a new generation. The
/// previous generation is fenced and can no longer publish events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeRestartParams {
    /// Runtime to replace.
    pub runtime_id: RuntimeId,
    /// Reason, for the audit trail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Params of `runtime.stop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeStopParams {
    /// Runtime.
    pub runtime_id: RuntimeId,
    /// Do not wait for a graceful stop.
    #[serde(default)]
    pub force: bool,
}

/// Result of `runtime.inspect`: everything an operator needs to judge runtime health.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuntimeInspectResult {
    /// The runtime.
    pub runtime: Runtime,
    /// Turn being executed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_turn_id: Option<TurnId>,
    /// Execution lease expiry held by the worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<DateTime<Utc>>,
    /// Managed processes owned by the runtime.
    #[serde(default)]
    pub processes: Vec<Process>,
    /// Most recent runtime-related events.
    #[serde(default)]
    pub recent_events: Vec<EventEnvelope>,
    /// Problems found.
    #[serde(default)]
    pub findings: Vec<DiagnosticFinding>,
}
