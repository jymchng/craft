//! `agent.*` handlers over `OrchestrationService`.
//!
//! Agents are addressed by delegation id; the parent session is read from the
//! delegation record and every operation is authorized by the service against
//! that session. Limitations: `agent.delegate` has no service operation
//! (delegating to an *existing* child session) and answers the structured
//! not-implemented error; `agent.inspect` does not fill `recent_items` or
//! `pending_approvals` (their DTO mappings belong to the session/permission
//! handlers) and returns only `recent_events`.

use craft_application::ports::EventFilter;
use craft_domain::ids::{DelegationId, SessionId};
use craft_domain::sequence::Sequence;
use craft_protocol::methods::{
    AgentInspectResult, AgentListResult, AgentResult, Request, Response,
};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::agent as map;
use crate::mapping::execution::offset_page;
use crate::mapping::{HandlerResult, dom, event as event_map};

const RECENT_EVENTS: u64 = 20;
/// Upper bound on delegations visited by a recursive listing.
const MAX_RECURSIVE: usize = 500;

async fn parent_of(call: &Call<'_>, id: &DelegationId) -> HandlerResult<SessionId> {
    Ok(call
        .svc
        .ctx
        .ports
        .delegations
        .get(id)
        .await?
        .parent_session_id)
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let orch = &call.svc.orchestration;
    let principal = &call.principal;
    Ok(match request {
        Request::AgentList(p) => {
            let root: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let mut views = orch.list_children(principal, &root).await?;
            if p.recursive {
                let mut frontier = views.iter().map(|v| v.child.value.id).collect::<Vec<_>>();
                while let Some(parent) = frontier.pop() {
                    if views.len() >= MAX_RECURSIVE {
                        break;
                    }
                    for v in orch.list_children(principal, &parent).await? {
                        frontier.push(v.child.value.id);
                        views.push(v);
                    }
                }
            }
            views.retain(|v| map::status_selected(&p.status, &v.delegation.status));
            views.sort_by_key(|v| (v.delegation.created_at, v.delegation.id.to_string()));
            let (page, next) =
                offset_page(views, p.page.cursor.as_deref(), p.page.effective_limit())?;
            let items = page
                .iter()
                .map(map::node)
                .collect::<HandlerResult<Vec<_>>>()?;
            Response::AgentList(AgentListResult {
                items,
                page: craft_protocol::pagination::PageInfo { next_cursor: next },
            })
        }
        Request::AgentGet(p) => {
            let id: DelegationId = dom(p.delegation_id.as_str(), "delegation_id")?;
            let parent = parent_of(call, &id).await?;
            let view = orch.status(principal, &parent, &id).await?;
            Response::AgentGet(AgentResult {
                agent: map::node(&view)?,
            })
        }
        Request::AgentSpawn(p) => {
            let parent: SessionId = dom(p.parent_session_id.as_str(), "parent_session_id")?;
            let view = orch
                .spawn_child(principal, &parent, map::spawn_request(&p)?)
                .await?;
            Response::AgentSpawn(AgentResult {
                agent: map::node(&view)?,
            })
        }
        Request::AgentCancel(p) => {
            let id: DelegationId = dom(p.delegation_id.as_str(), "delegation_id")?;
            let parent = parent_of(call, &id).await?;
            let view = orch
                .cancel_child(principal, &parent, &id, Some("agent.cancel"))
                .await?;
            Response::AgentCancel(AgentResult {
                agent: map::node(&view)?,
            })
        }
        Request::AgentInspect(p) => {
            let id: DelegationId = dom(p.delegation_id.as_str(), "delegation_id")?;
            let parent = parent_of(call, &id).await?;
            let inspection = orch.inspect_child(principal, &parent, &id).await?;
            let child = inspection.view.child.value.id;
            let head = call
                .svc
                .events
                .head(principal, &child)
                .await?
                .map_or(0, Sequence::get);
            let after = Sequence::new(head.saturating_sub(RECENT_EVENTS)).ok();
            let page = call
                .svc
                .events
                .read_range(principal, &child, after, 100, &EventFilter::default())
                .await?;
            Response::AgentInspect(AgentInspectResult {
                agent: map::node(&inspection.view)?,
                recent_items: Vec::new(),
                recent_events: page
                    .events
                    .iter()
                    .map(event_map::envelope)
                    .collect::<HandlerResult<Vec<_>>>()?,
                pending_approvals: Vec::new(),
            })
        }
        Request::AgentDelegate(_) => {
            return Err(not_implemented(
                "agent.delegate",
                "OrchestrationService cannot delegate to an existing child session yet",
            )
            .into());
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not an agent method").into());
        }
    })
}
