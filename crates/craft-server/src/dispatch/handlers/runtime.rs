//! `runtime.*` handlers.
//!
//! Reads come straight from the repositories; every method is addressed by a
//! bare runtime id, so the owning session is loaded first and the caller must
//! hold access to it (`not_found` otherwise: no existence leak). `runtime.stop`
//! and `runtime.restart` go through `SessionService::terminate` (which drives
//! `RuntimeControl`); `restart` is *terminate then resume* and does not fence
//! generations (that is the runtime wave's job).

use craft_application::ports::SessionQuery;
use craft_application::services::{InspectOptions, ServiceError};
use craft_domain::authz::Operation;
use craft_domain::entities::Runtime;
use craft_domain::ids::{RuntimeId, SessionId};
use craft_protocol::dto as w;
use craft_protocol::methods::{
    Request, Response, RuntimeInspectResult, RuntimeListResult, RuntimeResult,
};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::runtime as map;
use crate::mapping::{HandlerResult, dom, event as event_map, page_info, page_request, wire};

/// Loads a runtime and checks that the caller may act on its session.
async fn load(call: &Call<'_>, runtime_id: &str, op: Operation) -> HandlerResult<Runtime> {
    let id: RuntimeId = dom(runtime_id, "runtime_id")?;
    let rt = call.svc.ctx.ports.runtimes.get(&id).await?;
    call.svc
        .ctx
        .authorize_session(&call.principal, &rt.session_id, op)
        .await?;
    Ok(rt)
}

fn not_current(rt: &Runtime) -> ServiceError {
    ServiceError::conflict("the runtime is not the current runtime of its session")
        .with_detail("runtime_id", rt.id.to_string())
}

/// Terminates the session's current runtime, which must be `rt`.
async fn terminate(call: &Call<'_>, rt: &Runtime, reason: Option<&str>) -> HandlerResult<()> {
    let session = call.svc.ctx.ports.sessions.get(&rt.session_id).await?;
    let current = match session.value.current_runtime_id {
        Some(id) => Some(id),
        None => call
            .svc
            .ctx
            .ports
            .runtimes
            .current_for_session(&rt.session_id)
            .await?
            .map(|r| r.id),
    };
    if current != Some(rt.id) {
        return Err(not_current(rt).into());
    }
    call.svc
        .sessions
        .terminate(&call.principal, &rt.session_id, reason)
        .await?;
    Ok(())
}

async fn reload(call: &Call<'_>, rt: &Runtime) -> HandlerResult<Runtime> {
    Ok(call.svc.ctx.ports.runtimes.get(&rt.id).await?)
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    Ok(match request {
        Request::RuntimeGet(p) => {
            let rt = load(call, p.runtime_id.as_str(), Operation::Get).await?;
            Response::RuntimeGet(RuntimeResult {
                runtime: map::runtime(&rt)?,
            })
        }
        Request::RuntimeList(p) => {
            let mut items = Vec::new();
            let mut page = craft_protocol::pagination::PageInfo::default();
            match &p.session_id {
                Some(sid) => {
                    let sid: SessionId = dom(sid.as_str(), "session_id")?;
                    call.svc
                        .ctx
                        .authorize_session(&call.principal, &sid, Operation::Get)
                        .await?;
                    if let Some(rt) = call
                        .svc
                        .ctx
                        .ports
                        .runtimes
                        .current_for_session(&sid)
                        .await?
                    {
                        items.push(rt);
                    }
                }
                None => {
                    // The current runtimes of the caller's sessions, one page of
                    // sessions at a time (the repository has no global listing).
                    let sessions = call
                        .svc
                        .sessions
                        .list(
                            &call.principal,
                            SessionQuery {
                                page: page_request(&p.page),
                                ..SessionQuery::default()
                            },
                        )
                        .await?;
                    for s in &sessions.items {
                        if let Some(rt) = call
                            .svc
                            .ctx
                            .ports
                            .runtimes
                            .current_for_session(&s.value.id)
                            .await?
                        {
                            items.push(rt);
                        }
                    }
                    page = page_info(&sessions);
                }
            }
            let items = items
                .iter()
                .filter(|r| map::status_selected(&p.status, r.status))
                .map(map::runtime)
                .collect::<HandlerResult<Vec<_>>>()?;
            Response::RuntimeList(RuntimeListResult { items, page })
        }
        Request::RuntimeInspect(p) => {
            let rt = load(call, p.runtime_id.as_str(), Operation::Get).await?;
            let inspection = call
                .svc
                .diagnostics
                .inspect_session(&call.principal, &rt.session_id, InspectOptions::default())
                .await?;
            let current = inspection.runtime.as_ref().is_some_and(|r| r.id == rt.id);
            let processes = call
                .svc
                .ctx
                .ports
                .processes
                .list_by_runtime(&rt.id, true)
                .await?
                .iter()
                .map(crate::mapping::process::process)
                .collect::<HandlerResult<Vec<_>>>()?;
            let recent_events = inspection
                .recent_events
                .iter()
                .map(event_map::envelope)
                .collect::<HandlerResult<Vec<_>>>()?;
            Response::RuntimeInspect(RuntimeInspectResult {
                runtime: map::runtime(&rt)?,
                active_turn_id: if current {
                    inspection
                        .active_turn
                        .as_ref()
                        .map(|t| wire(&t.id))
                        .transpose()?
                } else {
                    None
                },
                lease_expires_at: inspection
                    .lease
                    .as_ref()
                    .filter(|l| current && l.token.runtime_id == rt.id)
                    .map(|l| l.expires_at),
                processes,
                recent_events,
                findings: if current {
                    crate::mapping::diagnostics::session_findings(&inspection)
                } else {
                    Vec::<w::DiagnosticFinding>::new()
                },
            })
        }
        Request::RuntimeStop(p) => {
            let rt = load(call, p.runtime_id.as_str(), Operation::Terminate).await?;
            let reason = if p.force {
                "runtime.stop (force)"
            } else {
                "runtime.stop"
            };
            terminate(call, &rt, Some(reason)).await?;
            Response::RuntimeStop(RuntimeResult {
                runtime: map::runtime(&reload(call, &rt).await?)?,
            })
        }
        Request::RuntimeRestart(p) => {
            let rt = load(call, p.runtime_id.as_str(), Operation::Terminate).await?;
            let reason = p.reason.as_deref().unwrap_or("runtime.restart");
            terminate(call, &rt, Some(reason)).await?;
            // `validation` from resume means there is no work to continue: the
            // old generation is stopped and the next turn starts a new one.
            match call
                .svc
                .sessions
                .resume(&call.principal, &rt.session_id)
                .await
            {
                Ok(_) => {}
                Err(e) if e.kind() == craft_application::services::ErrorKind::Validation => {}
                Err(e) => return Err(e.into()),
            }
            let current = match call
                .svc
                .ctx
                .ports
                .runtimes
                .current_for_session(&rt.session_id)
                .await?
            {
                Some(r) => r,
                None => reload(call, &rt).await?,
            };
            Response::RuntimeRestart(RuntimeResult {
                runtime: map::runtime(&current)?,
            })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not a runtime method").into());
        }
    })
}
