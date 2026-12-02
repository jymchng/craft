//! `process.*` handlers.
//!
//! `process.list` / `process.get` read the process repository. The repository
//! can list a session's *active* processes and all processes of one runtime, so
//! `process.list` covers the session's current runtime (earlier runtimes'
//! finished processes are not reachable). Mutations go through the
//! [`ProcessControl`](crate::ports::ProcessControl) port; without an execution
//! backend they fail with `unsupported_capability`. `process.logs` has no log
//! store and is answered by the dispatcher as not implemented.

use craft_domain::authz::Operation;
use craft_domain::entities::ProcessRecord;
use craft_domain::ids::{ProcessId, SessionId};
use craft_protocol::methods::{ProcessListResult, ProcessResult, Request, Response};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::execution::offset_page;
use crate::mapping::process as map;
use crate::mapping::{HandlerResult, dom};

/// Loads a process and checks the caller's access to its session.
async fn load(
    call: &Call<'_>,
    id: &str,
    op: Operation,
) -> HandlerResult<(ProcessId, ProcessRecord)> {
    let pid: ProcessId = dom(id, "process_id")?;
    let record = call.svc.ctx.ports.processes.get(&pid).await?;
    call.svc
        .ctx
        .authorize_session(&call.principal, &record.session_id, op)
        .await?;
    Ok((pid, record))
}

fn result(r: &ProcessRecord) -> HandlerResult<ProcessResult> {
    Ok(ProcessResult {
        process: map::process(r)?,
    })
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let control = &call.shared.process;
    let principal = &call.principal;
    Ok(match request {
        Request::ProcessList(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            call.svc
                .ctx
                .authorize_session(principal, &sid, Operation::Get)
                .await?;
            let mut records = match call
                .svc
                .ctx
                .ports
                .runtimes
                .current_for_session(&sid)
                .await?
            {
                Some(rt) => {
                    call.svc
                        .ctx
                        .ports
                        .processes
                        .list_by_runtime(&rt.id, false)
                        .await?
                }
                None => Vec::new(),
            };
            records.retain(|r| map::selected(&p.status, r.status));
            records.sort_by_key(|r| (r.created_at, r.id.to_string()));
            let (page, next) =
                offset_page(records, p.page.cursor.as_deref(), p.page.effective_limit())?;
            Response::ProcessList(ProcessListResult {
                items: page
                    .iter()
                    .map(map::process)
                    .collect::<HandlerResult<Vec<_>>>()?,
                page: craft_protocol::pagination::PageInfo { next_cursor: next },
            })
        }
        Request::ProcessGet(p) => {
            let (_, record) = load(call, p.process_id.as_str(), Operation::Get).await?;
            Response::ProcessGet(result(&record)?)
        }
        Request::ProcessStart(p) => {
            let req = map::start_request(&p)?;
            call.svc
                .ctx
                .authorize_session(principal, &req.session_id, Operation::SubmitInput)
                .await?;
            Response::ProcessStart(result(&control.start(principal, req).await?)?)
        }
        Request::ProcessStop(p) => {
            let (id, _) = load(call, p.process_id.as_str(), Operation::SubmitInput).await?;
            Response::ProcessStop(result(
                &control.stop(principal, &id, p.timeout_ms, p.force).await?,
            )?)
        }
        Request::ProcessRestart(p) => {
            let (id, _) = load(call, p.process_id.as_str(), Operation::SubmitInput).await?;
            Response::ProcessRestart(result(&control.restart(principal, &id).await?)?)
        }
        Request::ProcessSignal(p) => {
            let signal = map::validate_signal(&p.signal)?;
            let (id, _) = load(call, p.process_id.as_str(), Operation::SubmitInput).await?;
            Response::ProcessSignal(result(&control.signal(principal, &id, signal).await?)?)
        }
        other => {
            return Err(
                not_implemented(other.method().as_str(), "no process log store yet").into(),
            );
        }
    })
}
