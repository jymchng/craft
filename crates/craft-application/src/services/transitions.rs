//! Small helpers shared by services that change session status.
//!
//! Status only ever changes through the domain state machine
//! ([`Session::transition`]); an invalid edge is a `session_conflict`, never a
//! silent overwrite. Every change yields exactly one
//! `session.status.changed` event, to be committed in the **same batch** as the
//! new session record.

use craft_domain::entities::Session;
use craft_domain::events::payloads::SessionStatusChangedPayload;
use craft_domain::events::{EventPayload, NewEvent};
use craft_domain::state::SessionStatus;

use super::context::{CommandCtx, ServiceContext};
use super::error::ServiceResult;

/// Move `session` to `to` through the state machine.
///
/// Returns the `session.status.changed` event, or `None` when the session is
/// already in `to` (idempotent no-op).
pub fn move_session(
    ctx: &ServiceContext,
    cmd: &CommandCtx,
    session: &mut Session,
    to: SessionStatus,
    reason: Option<&str>,
) -> ServiceResult<Option<NewEvent>> {
    let from = session.status;
    if from == to {
        return Ok(None);
    }
    session.transition(to, ctx.now())?;
    let ev = ctx.event(
        cmd,
        session.id,
        EventPayload::SessionStatusChanged(SessionStatusChangedPayload {
            from,
            to,
            reason: reason.map(str::to_owned),
        }),
    )?;
    Ok(Some(ev))
}
