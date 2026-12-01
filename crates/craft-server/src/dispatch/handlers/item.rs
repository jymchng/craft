//! `item.*` handlers.

use craft_application::ports::PageRequest as RepoPage;
use craft_application::services::ServiceError;
use craft_domain::authz::Operation;
use craft_domain::entities::Item;
use craft_domain::ids::{ItemId, SessionId, TurnId};
use craft_protocol::methods::{ItemListResult, ItemResult, Request, Response};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::item::{item, offset_page};
use crate::mapping::{HandlerResult, dom, enum_to_wire};

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let ctx = &call.svc.ctx;
    let principal = &call.principal;
    Ok(match request {
        Request::ItemGet(p) => {
            let id: ItemId = dom(p.item_id.as_str(), "item_id")?;
            let stored = ctx.ports.items.get(&id).await?;
            ctx.authorize_session(principal, &stored.value.session_id, Operation::Get)
                .await
                .map_err(|e| {
                    if e.kind() == craft_application::services::ErrorKind::NotFound {
                        ServiceError::not_found("item", id)
                    } else {
                        e
                    }
                })?;
            Response::ItemGet(ItemResult {
                item: item(&stored.value)?,
            })
        }
        Request::ItemList(p) => {
            let session: SessionId = dom(p.session_id.as_str(), "session_id")?;
            ctx.authorize_session(principal, &session, Operation::Get)
                .await?;
            let turn_ids: Vec<TurnId> = match &p.turn_id {
                Some(t) => {
                    let tid: TurnId = dom(t.as_str(), "turn_id")?;
                    let turn = call.svc.turns.get(principal, &tid).await?;
                    if turn.value.session_id != session {
                        return Err(ServiceError::not_found("turn", tid).into());
                    }
                    vec![tid]
                }
                None => {
                    let mut ids = Vec::new();
                    let mut page = RepoPage::first(500);
                    loop {
                        let chunk = call.svc.turns.list(principal, &session, &page).await?;
                        ids.extend(chunk.items.iter().map(|t| t.value.id));
                        match chunk.next_cursor {
                            Some(c) => page = RepoPage::after(c, 500),
                            None => break,
                        }
                    }
                    ids
                }
            };
            let wanted: Vec<&str> = p.kinds.iter().map(|k| k.as_str()).collect();
            let mut all: Vec<Item> = Vec::new();
            for tid in &turn_ids {
                for it in ctx.ports.items.list_by_turn(tid).await? {
                    let kind: String = enum_to_wire(&it.payload.kind())?;
                    if wanted.is_empty() || wanted.contains(&kind.as_str()) {
                        all.push(it);
                    }
                }
            }
            all.sort_by_key(|i| i.ordinal);
            let (page_items, info) = offset_page(all, &p.page)?;
            Response::ItemList(ItemListResult {
                items: page_items.iter().map(item).collect::<HandlerResult<_>>()?,
                page: info,
            })
        }
        other => return Err(not_implemented(other.method().as_str(), "not an item method").into()),
    })
}
