//! `checkpoint.list` / `checkpoint.get` over the checkpoint store and
//! `checkpoint.create` over `DebugService::create_checkpoint` (an explicit,
//! sealed control-plane checkpoint of the durable state at the session's
//! event head; see `docs/api/debugging-and-replay.md`).
//! The `execution_id` filter matches checkpoints whose opaque `state` records
//! that execution (`state.execution_id`); it is applied to each repository page.

use craft_domain::authz::Operation;
use craft_domain::ids::{CheckpointId, SessionId};
use craft_protocol::methods::{CheckpointListResult, CheckpointResult, Request, Response};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::checkpoint::checkpoint;
use crate::mapping::execution::unwire;
use crate::mapping::{HandlerResult, dom, page_info, page_request};

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let store = &call.svc.ctx.ports.checkpoints;
    Ok(match request {
        Request::CheckpointList(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            call.svc
                .ctx
                .authorize_session(&call.principal, &sid, Operation::Get)
                .await?;
            let page = store.list(&sid, &page_request(&p.page)).await?;
            let mut items = Vec::new();
            for c in &page.items {
                let wire = checkpoint(c)?;
                if p.execution_id.is_none() || wire.execution_id == p.execution_id {
                    items.push(wire);
                }
            }
            Response::CheckpointList(CheckpointListResult {
                items,
                page: page_info(&page),
            })
        }
        Request::CheckpointGet(p) => {
            let id: CheckpointId = unwire(p.checkpoint_id.as_str(), "ckp", "checkpoint_id")?;
            let c = store.get(&id).await?;
            call.svc
                .ctx
                .authorize_session(&call.principal, &c.session_id, Operation::Get)
                .await?;
            Response::CheckpointGet(CheckpointResult {
                checkpoint: checkpoint(&c)?,
            })
        }
        Request::CheckpointCreate(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let execution = p
                .execution_id
                .as_ref()
                .map(|e| dom(e.as_str(), "execution_id"))
                .transpose()?;
            let c = call
                .svc
                .debug
                .create_checkpoint(&call.principal, &sid, execution)
                .await?;
            let mut wire = checkpoint(&c)?;
            wire.label.clone_from(&p.label);
            Response::CheckpointCreate(CheckpointResult { checkpoint: wire })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not a checkpoint method").into());
        }
    })
}
