use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::default_schema_version;

wire_enum!(
    /// Diagnostic area (PRD §22.4).
    DiagnosticArea {
        /// Session state consistency.
        Sessions => "sessions",
        /// Workers and runtimes.
        Workers => "workers",
        /// Database and migrations.
        Database => "database",
        /// Event backlog and delivery.
        Events => "events",
        /// Managed processes.
        Processes => "processes",
        /// Provider configuration and reachability.
        Providers => "providers",
        /// MCP server reachability.
        Mcp => "mcp",
    }
);

wire_enum!(
    /// Severity of a finding.
    Severity {
        /// Informational.
        Info => "info",
        /// Degraded behaviour; attention advised.
        Warning => "warning",
        /// Failure; action needed.
        Error => "error",
    }
);

wire_enum!(
    /// Overall health.
    Health {
        /// Everything checked is healthy.
        Ok => "ok",
        /// Some checks found warnings.
        Degraded => "degraded",
        /// Some checks found errors.
        Failing => "failing",
    }
);

/// One diagnostic finding with an actionable remediation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticFinding {
    /// Stable finding code, for example `worker.stale`.
    pub code: String,
    /// Area.
    pub area: DiagnosticArea,
    /// Severity.
    pub severity: Severity,
    /// One-line summary.
    pub summary: String,
    /// Detailed explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// What the operator should do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
    /// Affected resource id (any prefixed id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    /// Extra structured data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Result of a diagnostics run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticReport {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Areas that were checked.
    pub areas: Vec<DiagnosticArea>,
    /// Overall health.
    pub health: Health,
    /// Findings, most severe first.
    #[serde(default)]
    pub findings: Vec<DiagnosticFinding>,
    /// Generation time.
    pub generated_at: DateTime<Utc>,
}
