//! Checkpoints and rewind (ADR 0018): `session.rewind`,
//! `session.checkpoints.list` and `files.changed`, over the
//! [`RewindService`](craft_application::services::RewindService) attached
//! with [`ServerBuilder::rewind_service`](crate::ServerBuilder::rewind_service).
//! Without one, the methods answer `unsupported_capability`.

use craft_application::services::{RewindRequest, RewindService};
use craft_domain::ids::{SessionId, TurnId};
use craft_protocol::methods::{
    ChangedFile, FilesChangedResult, Request, Response, SessionCheckpointsListResult,
    SessionRewindResult, TurnCheckpoint,
};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::{HandlerResult, dom, enum_to_domain, enum_to_wire, wire};

fn service<'a>(call: &'a Call<'_>, method: &str) -> HandlerResult<&'a RewindService> {
    call.shared
        .rewind
        .as_deref()
        .ok_or_else(|| not_implemented(method, "no file snapshot store is attached").into())
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let method = request.method().as_str();
    let svc = service(call, method)?;
    Ok(match request {
        Request::SessionRewind(p) => {
            let req = RewindRequest {
                session_id: dom(p.session_id.as_str(), "session_id")?,
                to_turn_id: dom(p.to_turn_id.as_str(), "to_turn_id")?,
                boundary: enum_to_domain(&p.boundary, "boundary")?,
                mode: enum_to_domain(&p.mode, "mode")?,
                force: p.force,
                interrupt: p.interrupt,
                dry_run: p.dry_run,
            };
            let out = svc.rewind(&call.principal, req).await?;
            Response::SessionRewind(SessionRewindResult {
                rewind_id: out.rewind_id,
                applied: out.applied,
                forked_session_id: out
                    .forked_session_id
                    .as_ref()
                    .map(wire)
                    .transpose()?,
                files: out
                    .files
                    .iter()
                    .map(enum_to_wire)
                    .collect::<HandlerResult<_>>()?,
                conflicts: out.conflicts,
                shell_caveat: out.shell_caveat,
                prompt: out.prompt,
            })
        }
        Request::SessionCheckpointsList(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let list = svc.checkpoints(&call.principal, &sid).await?;
            let mut items = Vec::with_capacity(list.len());
            for c in list {
                items.push(TurnCheckpoint {
                    turn_id: wire(&c.turn_id)?,
                    ordinal: c.ordinal,
                    status: enum_to_wire(&c.status)?,
                    prompt: c.prompt,
                    created_at: c.created_at,
                    files_changed: c.files_changed,
                    files_created: c.files_created,
                    files_deleted: c.files_deleted,
                    not_restorable: c.not_restorable,
                    shell_caveat: c.shell_caveat,
                });
            }
            Response::SessionCheckpointsList(SessionCheckpointsListResult { items })
        }
        Request::FilesChanged(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let turn: Option<TurnId> = p
                .turn_id
                .as_ref()
                .map(|t| dom(t.as_str(), "turn_id"))
                .transpose()?;
            let (files, shell_caveat) = svc
                .files_changed(&call.principal, &sid, turn.as_ref())
                .await?;
            let mut out = Vec::with_capacity(files.len());
            for f in files {
                out.push(ChangedFile {
                    path: f.path,
                    change: enum_to_wire(&f.change)?,
                    turn_ids: f.turn_ids.iter().map(wire).collect::<HandlerResult<_>>()?,
                    not_restorable: f.not_restorable,
                });
            }
            Response::FilesChanged(FilesChangedResult {
                files: out,
                shell_caveat,
            })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not a rewind method").into());
        }
    })
}
