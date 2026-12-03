//! `agent.*` handlers over `OrchestrationService`.
//!
//! Agents are addressed by delegation id; the parent session is read from the
//! delegation record and every operation is authorized by the service against
//! that session. `agent.delegate` assigns a task to an existing child
//! (`child_session_id`) or creates a new child; `agent.inspect` returns the
//! child's recent items, recent events and pending approvals (all read with
//! the parent's authorization: the child is part of the parent's tree).

use craft_application::ports::{EventFilter, TranscriptAnchor, TranscriptFilter};
use craft_application::services::AgentCatalogService;
use craft_domain::ids::{DelegationId, SessionId};
use craft_domain::sequence::Sequence;
use craft_protocol::methods::{
    AgentInspectResult, AgentListResult, AgentResult, Request, Response,
};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::agent as map;
use crate::mapping::execution::offset_page;
use crate::mapping::{HandlerResult, dom, event_payload};

const RECENT_EVENTS: u64 = 20;
/// Items of the child returned by `agent.inspect`.
const RECENT_ITEMS: u32 = 20;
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
            let mut items = Vec::with_capacity(page.len());
            for v in &page {
                items.push(map::node_with_activity(&call.svc.orchestration, v).await?);
            }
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
                agent: map::node_with_activity(&call.svc.orchestration, &view).await?,
            })
        }
        Request::AgentSpawn(p) => {
            let parent: SessionId = dom(p.parent_session_id.as_str(), "parent_session_id")?;
            let view = orch
                .spawn_child(principal, &parent, map::spawn_request(&p)?)
                .await?;
            Response::AgentSpawn(AgentResult {
                agent: map::node_with_activity(&call.svc.orchestration, &view).await?,
            })
        }
        Request::AgentCancel(p) => {
            let id: DelegationId = dom(p.delegation_id.as_str(), "delegation_id")?;
            let parent = parent_of(call, &id).await?;
            let view = orch
                .cancel_child(principal, &parent, &id, Some("agent.cancel"))
                .await?;
            Response::AgentCancel(AgentResult {
                agent: map::node_with_activity(&call.svc.orchestration, &view).await?,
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
            let ports = &call.svc.ctx.ports;
            let items = ports
                .transcript
                .page(
                    &child,
                    TranscriptAnchor::Latest,
                    RECENT_ITEMS,
                    &TranscriptFilter::default(),
                )
                .await?;
            let approvals = ports.approvals.list_pending(&child).await?;
            Response::AgentInspect(AgentInspectResult {
                agent: map::node_with_activity(&call.svc.orchestration, &inspection.view).await?,
                recent_items: items
                    .items
                    .iter()
                    .map(crate::mapping::item::item)
                    .collect::<HandlerResult<Vec<_>>>()?,
                recent_events: event_payload::envelopes_strict(
                    &call.svc.ctx.ports,
                    page.events.iter(),
                )
                .await?,
                pending_approvals: approvals
                    .iter()
                    .map(crate::mapping::permission::approval_request)
                    .collect::<HandlerResult<Vec<_>>>()?,
            })
        }
        Request::AgentDelegate(p) => {
            let parent: SessionId = dom(p.parent_session_id.as_str(), "parent_session_id")?;
            let view = match &p.child_session_id {
                Some(child) => {
                    let child: SessionId = dom(child.as_str(), "child_session_id")?;
                    orch.delegate_existing(
                        principal,
                        &parent,
                        &child,
                        map::delegate_existing_request(&p)?,
                    )
                    .await?
                }
                None => {
                    orch.spawn_child(principal, &parent, map::delegate_new_request(&p)?)
                        .await?
                }
            };
            Response::AgentDelegate(AgentResult {
                agent: map::node_with_activity(&call.svc.orchestration, &view).await?,
            })
        }
        Request::AgentDefinitionsList(p) => {
            let session: Option<SessionId> = p
                .session_id
                .as_ref()
                .map(|s| dom(s.as_str(), "session_id"))
                .transpose()?;
            let listing = AgentCatalogService::new(std::sync::Arc::clone(&call.svc.ctx))
                .list(principal, session.as_ref())
                .await?;
            Response::AgentDefinitionsList(map::definitions(&listing))
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not an agent method").into());
        }
    })
}
