//! Domain to wire mapping for `diagnostics`.
//!
//! `DiagnosticsService::check` findings become wire findings one to one
//! (`suggested_action` is the `remediation`, the subject is `resource_id`,
//! the area is derived from the subject kind). `diagnostics.session` has no
//! service-level finding list, so findings are derived here from the session
//! inspection (see [`session_findings`]): they only restate facts the
//! inspection already established (expired lease, stalled or failed runtime,
//! pending approvals, failed children). The health is `failing` when any
//! finding is an error, `degraded` for warnings, else `ok`.

use chrono::{DateTime, Utc};
use craft_application::services::{Finding, SessionInspection, Severity, Subject};
use craft_domain::state::{DelegationStatus, RuntimeStatus};
use craft_protocol::dto as w;
use serde_json::json;

use super::common::HandlerResult;
use crate::error_map::sanitize_message;

fn severity(s: Severity) -> w::Severity {
    match s {
        Severity::Info => w::Severity::Info,
        Severity::Warning => w::Severity::Warning,
        Severity::Error => w::Severity::Error,
    }
}

fn subject(s: &Subject) -> (w::DiagnosticArea, Option<String>) {
    match s {
        Subject::Session(id) => (w::DiagnosticArea::Sessions, Some(id.to_string())),
        Subject::Turn(id) => (w::DiagnosticArea::Sessions, Some(id.to_string())),
        Subject::Delegation(id) => (w::DiagnosticArea::Sessions, Some(id.to_string())),
        Subject::Runtime(id) => (w::DiagnosticArea::Workers, Some(id.to_string())),
        Subject::Worker(id) => (w::DiagnosticArea::Workers, Some(id.to_string())),
        Subject::Process(id) => (w::DiagnosticArea::Processes, Some(id.to_string())),
        Subject::Outbox => (w::DiagnosticArea::Events, None),
    }
}

/// One wire finding.
pub(crate) fn finding(f: &Finding) -> w::DiagnosticFinding {
    let (area, resource_id) = subject(&f.subject);
    w::DiagnosticFinding {
        code: f.code.to_owned(),
        area,
        severity: severity(f.severity),
        summary: sanitize_message(&f.message),
        detail: None,
        remediation: Some(sanitize_message(&f.suggested_action)),
        resource_id,
        data: None,
    }
}

/// Health from findings.
pub(crate) fn health(findings: &[w::DiagnosticFinding]) -> w::Health {
    if findings.iter().any(|f| f.severity == w::Severity::Error) {
        w::Health::Failing
    } else if findings.iter().any(|f| f.severity == w::Severity::Warning) {
        w::Health::Degraded
    } else {
        w::Health::Ok
    }
}

/// All areas, in documentation order.
pub(crate) fn all_areas() -> Vec<w::DiagnosticArea> {
    w::DiagnosticArea::KNOWN.to_vec()
}

/// The report of `diagnostics.run`: findings of the requested areas
/// (all when `areas` is empty), most severe first.
pub(crate) fn run_report(
    findings: &[Finding],
    areas: &[w::DiagnosticArea],
    now: DateTime<Utc>,
) -> w::DiagnosticReport {
    let wanted = if areas.is_empty() {
        all_areas()
    } else {
        areas.to_vec()
    };
    let items: Vec<w::DiagnosticFinding> = findings
        .iter()
        .map(finding)
        .filter(|f| wanted.contains(&f.area))
        .collect();
    w::DiagnosticReport {
        schema_version: w::default_schema_version(),
        areas: wanted,
        health: health(&items),
        findings: items,
        generated_at: now,
    }
}

fn mk(
    code: &str,
    area: w::DiagnosticArea,
    sev: w::Severity,
    summary: String,
    remediation: &str,
    resource: Option<String>,
) -> w::DiagnosticFinding {
    w::DiagnosticFinding {
        code: code.to_owned(),
        area,
        severity: sev,
        summary,
        detail: None,
        remediation: Some(remediation.to_owned()),
        resource_id: resource,
        data: None,
    }
}

/// Findings derived from one session inspection.
pub(crate) fn session_findings(i: &SessionInspection) -> Vec<w::DiagnosticFinding> {
    let sid = i.session.value.id.to_string();
    let mut out = Vec::new();
    if i.lease_expired {
        out.push(mk(
            "lease_expired",
            w::DiagnosticArea::Workers,
            w::Severity::Warning,
            "the execution lease of this session has expired".to_owned(),
            "recovery reassigns the session; if it persists check the worker process",
            Some(sid.clone()),
        ));
    }
    if let Some(rt) = &i.runtime {
        let (code, sev, text) = match rt.status {
            RuntimeStatus::Stalled => (
                "runtime_stalled",
                w::Severity::Warning,
                "the runtime missed its heartbeats",
            ),
            RuntimeStatus::Failed => ("runtime_failed", w::Severity::Error, "the runtime failed"),
            _ => ("", w::Severity::Info, ""),
        };
        if !code.is_empty() {
            out.push(mk(
                code,
                w::DiagnosticArea::Workers,
                sev,
                text.to_owned(),
                "inspect the runtime (runtime.inspect) and restart it if recovery does not start",
                Some(rt.id.to_string()),
            ));
        }
    }
    if !i.pending_approvals.is_empty() {
        let mut f = mk(
            "pending_approvals",
            w::DiagnosticArea::Sessions,
            w::Severity::Info,
            format!(
                "{} approval(s) are waiting for a decision",
                i.pending_approvals.len()
            ),
            "approve or reject them with permission.approve / permission.reject",
            Some(sid.clone()),
        );
        f.data = Some(json!({ "count": i.pending_approvals.len() }));
        out.push(f);
    }
    for c in &i.children {
        if c.delegation.status == DelegationStatus::Failed {
            out.push(mk(
                "child_failed",
                w::DiagnosticArea::Sessions,
                w::Severity::Warning,
                "a child agent failed".to_owned(),
                "inspect the child session or retry the delegation",
                Some(c.delegation.id.to_string()),
            ));
        }
    }
    out
}

/// The report of `diagnostics.session`.
pub(crate) fn session_report(
    i: &SessionInspection,
    now: DateTime<Utc>,
) -> HandlerResult<w::DiagnosticReport> {
    let findings = session_findings(i);
    Ok(w::DiagnosticReport {
        schema_version: w::default_schema_version(),
        areas: vec![w::DiagnosticArea::Sessions, w::DiagnosticArea::Workers],
        health: health(&findings),
        findings,
        generated_at: now,
    })
}
