//! `execution.*` handlers. `execution.timeline` is the unified timeline of a
//! session (`DebugService::execution_timeline`), ordered by event sequence and
//! paged by an opaque cursor (the last scanned sequence).
//!
//! The execution repository pages by session; the status/kind/agent filters are
//! applied to each repository page, so a filtered page can be shorter than
//! `limit` (follow `next_cursor` until it is absent). Executions carry no agent
//! attribution, so an `agent_id` filter selects nothing. `order = desc` reverses
//! the order *within* a page.

use craft_domain::authz::Operation;
use craft_domain::ids::{ExecutionId, SessionId};
use craft_protocol::methods::{
    ExecutionGetResult, ExecutionListResult, ExecutionTimelineResult, Request, Response,
};
use craft_protocol::pagination::SortDirection;

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::execution as map;
use crate::mapping::{HandlerResult, dom, enum_to_domain, page_info, page_request};

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    Ok(match request {
        Request::ExecutionList(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            call.svc
                .ctx
                .authorize_session(&call.principal, &sid, Operation::Get)
                .await?;
            let kind: Option<craft_domain::entities::ExecutionKind> =
                p.kind.map(|k| enum_to_domain(&k, "kind")).transpose()?;
            let page = call
                .svc
                .ctx
                .ports
                .executions
                .list_by_session(&sid, &page_request(&p.page))
                .await?;
            let mut items = Vec::new();
            if p.agent_id.is_none() {
                for v in &page.items {
                    let e = &v.value;
                    if map::status_selected(&p.statuses, &e.status)
                        && kind.is_none_or(|k| k == e.kind)
                    {
                        items.push(map::execution(e)?);
                    }
                }
            }
            if matches!(p.order, Some(SortDirection::Desc)) {
                items.reverse();
            }
            Response::ExecutionList(ExecutionListResult {
                items,
                page: page_info(&page),
            })
        }
        Request::ExecutionGet(p) => {
            let id: ExecutionId = dom(p.execution_id.as_str(), "execution_id")?;
            let e = call.svc.ctx.ports.executions.get(&id).await?;
            call.svc
                .ctx
                .authorize_session(&call.principal, &e.value.session_id, Operation::Get)
                .await?;
            Response::ExecutionGet(ExecutionGetResult {
                execution: map::execution(&e.value)?,
            })
        }
        Request::ExecutionTimeline(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let query = crate::mapping::debug::timeline_query(
                &p.filter,
                p.after_sequence,
                matches!(p.order, Some(SortDirection::Desc)),
                &p.page,
            )?;
            let page = call
                .svc
                .debug
                .execution_timeline(&call.principal, &sid, &query)
                .await?;
            Response::ExecutionTimeline(ExecutionTimelineResult {
                entries: page
                    .entries
                    .iter()
                    .map(crate::mapping::debug::timeline_entry)
                    .collect::<HandlerResult<_>>()?,
                head_event_sequence: page.head_sequence.map_or(0, |s| s.get()),
                page: craft_protocol::pagination::PageInfo {
                    next_cursor: page.next_cursor,
                },
            })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not an execution method").into());
        }
    })
}
