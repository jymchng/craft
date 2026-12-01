//! Domain to wire mapping for `process`.
//!
//! Status: the domain's `stopping` is reported as `running` (it still runs),
//! `lost` as `failed`. `ProcessRecord.created_at`, `signal` and `error` have no
//! wire field. Environment *values* are never stored on the record; only the
//! `environment_reference` is exposed.

use craft_domain::entities::ProcessRecord;
use craft_domain::state::ProcessStatus;
use craft_protocol::dto as w;

use super::common::{HandlerError, HandlerResult, dom, wire};
use crate::error_map::validation_error;

/// Wire process status.
pub(crate) fn status(s: ProcessStatus) -> w::ProcessStatus {
    match s {
        ProcessStatus::Starting => w::ProcessStatus::Starting,
        ProcessStatus::Running | ProcessStatus::Stopping => w::ProcessStatus::Running,
        ProcessStatus::Exited => w::ProcessStatus::Exited,
        ProcessStatus::Terminated => w::ProcessStatus::Terminated,
        ProcessStatus::Failed | ProcessStatus::Lost => w::ProcessStatus::Failed,
    }
}

/// Whether the record is selected by a wire status filter.
pub(crate) fn selected(filter: &[w::ProcessStatus], s: ProcessStatus) -> bool {
    filter.is_empty() || filter.contains(&status(s))
}

/// Wire process.
pub(crate) fn process(p: &ProcessRecord) -> HandlerResult<w::Process> {
    Ok(w::Process {
        schema_version: w::default_schema_version(),
        id: wire(&p.id)?,
        session_id: wire(&p.session_id)?,
        runtime_id: Some(wire(&p.runtime_id)?),
        command: p.command.clone(),
        arguments: p.arguments.clone(),
        working_directory: Some(p.working_directory.clone()),
        environment_reference: p.environment_reference.clone(),
        pid: p.pid,
        executor_id: p.executor_id.as_ref().map(wire).transpose()?,
        status: status(p.status),
        exit_code: p.exit_code,
        started_at: p.started_at,
        ended_at: p.ended_at,
    })
}

/// Signals that may be sent through `process.signal`.
pub(crate) const ALLOWED_SIGNALS: &[&str] = &[
    "SIGINT", "SIGTERM", "SIGHUP", "SIGKILL", "SIGUSR1", "SIGUSR2",
];

/// Maximum command length in bytes.
pub(crate) const MAX_COMMAND_BYTES: usize = 4096;

/// Validates a symbolic signal name.
pub(crate) fn validate_signal(signal: &str) -> HandlerResult<&'static str> {
    ALLOWED_SIGNALS
        .iter()
        .find(|s| s.eq_ignore_ascii_case(signal))
        .copied()
        .ok_or_else(|| {
            HandlerError::Rpc(validation_error(
                "signal",
                "must be one of SIGINT, SIGTERM, SIGHUP, SIGKILL, SIGUSR1, SIGUSR2",
            ))
        })
}

/// Validates `process.start` parameters and converts them to the port request.
pub(crate) fn start_request(
    p: &craft_protocol::methods::ProcessStartParams,
) -> HandlerResult<crate::ports::StartProcess> {
    let bad = |field: &str, reason: &str| HandlerError::Rpc(validation_error(field, reason));
    if p.command.trim().is_empty() {
        return Err(bad("command", "must not be empty"));
    }
    if p.command.len() > MAX_COMMAND_BYTES {
        return Err(bad("command", "must be at most 4096 bytes"));
    }
    if p.command.contains('\0') || p.arguments.iter().any(|a| a.contains('\0')) {
        return Err(bad("command", "must not contain NUL bytes"));
    }
    if p.arguments.iter().map(String::len).sum::<usize>() > 16 * MAX_COMMAND_BYTES {
        return Err(bad("arguments", "too large"));
    }
    if p.working_directory
        .as_deref()
        .is_some_and(|d| d.contains('\0') || d.len() > MAX_COMMAND_BYTES)
    {
        return Err(bad("working_directory", "invalid"));
    }
    Ok(crate::ports::StartProcess {
        session_id: dom(p.session_id.as_str(), "session_id")?,
        command: p.command.clone(),
        arguments: p.arguments.clone(),
        working_directory: p.working_directory.clone(),
        environment_reference: p.environment_reference.clone(),
        executor_id: p
            .executor_id
            .as_ref()
            .map(|e| dom(e.as_str(), "executor_id"))
            .transpose()?,
    })
}
