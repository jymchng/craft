//! `diagnostics.*` methods.

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::is_false;
use crate::dto::{
    CaptureLevel, DiagnosticArea, DiagnosticBundleInfo, DiagnosticReport, ExportFormat,
    ExportSection,
};
use crate::error::ErrorKind;
use crate::ids::{ExecutionId, SessionId};
use crate::jsonrpc::RpcError;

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

/// Params of `diagnostics.export`: produce a diagnostic bundle (PRD 04 section
/// 17) as an artifact, read with bounded `artifact.read` calls.
///
/// Bundles are **sanitized by default**: secrets, authorization headers and
/// configured sensitive fields are redacted and raw provider payloads are
/// excluded. Anything above that is explicit and separately authorized:
///
/// * `capture_level: diagnostic` or `include_raw: true` need the
///   `raw_payload.read` grant in addition to `diagnostics.export`
///   ([`DiagnosticsExportParams::requires_raw_grant`]); without it the call
///   fails with `-32029 raw_payload_access_denied`.
/// * `include_raw` additionally requires `capture_level: diagnostic` and a
///   non-empty `reason` ([`DiagnosticsExportParams::validate`]), which is
///   recorded for audit.
///
/// Data that was never captured or has expired cannot be exported; the bundle's
/// `warnings` say which sections were skipped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticsExportParams {
    /// Session to export.
    pub session_id: SessionId,
    /// Restrict to one execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Sections to include; empty means every section the caller may see.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<ExportSection>,
    /// Serialization (default `json`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<ExportFormat>,
    /// First event sequence to include.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_sequence: Option<u64>,
    /// Last event sequence to include.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through_sequence: Option<u64>,
    /// Highest capture level of content to include; default `standard`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_level: Option<CaptureLevel>,
    /// Include raw provider request/response payloads. Off by default.
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_raw: bool,
    /// Why the export is needed; required with `include_raw`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl DiagnosticsExportParams {
    /// A sanitized, default-level export of a whole session.
    #[must_use]
    pub fn sanitized(session_id: SessionId) -> Self {
        Self {
            session_id,
            execution_id: None,
            sections: Vec::new(),
            format: None,
            from_sequence: None,
            through_sequence: None,
            capture_level: None,
            include_raw: false,
            reason: None,
        }
    }

    /// Whether the request needs the elevated `raw_payload.read` grant.
    #[must_use]
    pub fn requires_raw_grant(&self) -> bool {
        self.include_raw || self.capture_level.is_some_and(CaptureLevel::is_elevated)
    }

    /// Checks the explicit-authorization contract of raw exports.
    ///
    /// # Errors
    ///
    /// A `validation` [`RpcError`] when `include_raw` lacks a `diagnostic`
    /// capture level or a reason, or the sequence range is inverted.
    pub fn validate(&self) -> Result<(), RpcError> {
        let fail = |reason: &str| {
            Err(RpcError::from_kind(ErrorKind::Validation, reason)
                .with_details(json!({"field": "diagnostics.export", "reason": reason})))
        };
        if self.include_raw && self.capture_level != Some(CaptureLevel::Diagnostic) {
            return fail("include_raw requires capture_level `diagnostic`");
        }
        if self.include_raw && self.reason.as_deref().is_none_or(|r| r.trim().is_empty()) {
            return fail("include_raw requires a reason");
        }
        if let (Some(from), Some(through)) = (self.from_sequence, self.through_sequence)
            && from > through
        {
            return fail("from_sequence is greater than through_sequence");
        }
        Ok(())
    }
}

/// Result of `diagnostics.export`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticsExportResult {
    /// The produced bundle; read it with `artifact.read`.
    pub bundle: DiagnosticBundleInfo,
}
