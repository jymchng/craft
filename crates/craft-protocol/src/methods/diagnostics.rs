//! `diagnostics.*` methods.

use serde::{Deserialize, Serialize};

use crate::dto::{DiagnosticArea, DiagnosticReport};
use crate::ids::SessionId;

/// Params of `diagnostics.run`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticsRunParams {
    /// Areas to check; empty means all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub areas: Vec<DiagnosticArea>,
}

/// Params of `diagnostics.session`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticsSessionParams {
    /// Session to diagnose (state consistency, runtime, worker, processes,
    /// unacknowledged backlog).
    pub session_id: SessionId,
}

/// Result of both diagnostics methods.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticsResult {
    /// The report.
    pub report: DiagnosticReport,
}
