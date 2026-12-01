//! Domain to wire mapping for `runtime`.
//!
//! Status names that differ: `terminating` is `stopping` on the wire. Recovery
//! states: `not_required` is `none`, `recovered` is `succeeded`,
//! `unrecoverable` is `failed`. `Runtime.last_error` and `created_at` have no
//! wire field; `last_error` is surfaced in `metadata.last_error` (code and
//! sanitized message) so operators can see why a runtime failed.

use craft_domain::entities as d;
use craft_domain::state::{RecoveryState, RuntimeStatus};
use craft_protocol::dto as w;
use serde_json::json;

use super::common::{HandlerResult, wire};
use super::execution::{json_object, rewire};
use crate::error_map::sanitize_message;

/// Wire runtime status.
pub(crate) fn status(s: RuntimeStatus) -> w::RuntimeStatus {
    match s {
        RuntimeStatus::Created => w::RuntimeStatus::Created,
        RuntimeStatus::Starting => w::RuntimeStatus::Starting,
        RuntimeStatus::Running => w::RuntimeStatus::Running,
        RuntimeStatus::Stalled => w::RuntimeStatus::Stalled,
        RuntimeStatus::Recovering => w::RuntimeStatus::Recovering,
        RuntimeStatus::Terminating => w::RuntimeStatus::Stopping,
        RuntimeStatus::Terminated => w::RuntimeStatus::Terminated,
        RuntimeStatus::Failed => w::RuntimeStatus::Failed,
    }
}

/// Wire recovery state.
pub(crate) fn recovery(s: RecoveryState) -> w::RecoveryState {
    match s {
        RecoveryState::NotRequired => w::RecoveryState::None,
        RecoveryState::Pending => w::RecoveryState::Pending,
        RecoveryState::InProgress => w::RecoveryState::InProgress,
        RecoveryState::Recovered => w::RecoveryState::Succeeded,
        RecoveryState::Unrecoverable => w::RecoveryState::Failed,
    }
}

/// Whether the domain status is selected by a wire status filter.
pub(crate) fn status_selected(filter: &[w::RuntimeStatus], s: RuntimeStatus) -> bool {
    filter.is_empty() || filter.contains(&status(s))
}

/// Wire runtime.
pub(crate) fn runtime(r: &d::Runtime) -> HandlerResult<w::Runtime> {
    let mut metadata = json_object(&serde_json::to_value(&r.metadata).unwrap_or_default());
    if let Some(e) = &r.last_error {
        metadata.insert(
            "last_error".to_owned(),
            json!({ "code": e.code, "message": sanitize_message(&e.message), "retryable": e.retryable }),
        );
    }
    Ok(w::Runtime {
        schema_version: w::default_schema_version(),
        id: wire(&r.id)?,
        session_id: wire(&r.session_id)?,
        worker_id: r.worker_id.as_ref().map(wire).transpose()?,
        executor_id: r.executor_id.as_ref().map(wire).transpose()?,
        status: status(r.status),
        generation: r.generation.get(),
        heartbeat_at: r.heartbeat_at,
        started_at: r.started_at,
        terminated_at: r.terminated_at,
        recovery_state: recovery(r.recovery_state),
        checkpoint_id: r
            .checkpoint_id
            .as_ref()
            .map(|c| rewire(c, "chk"))
            .transpose()?,
        metadata,
    })
}
