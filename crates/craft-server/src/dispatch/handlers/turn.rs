//! `turn.*` handlers.

use craft_application::ports::PageRequest as RepoPage;
use craft_application::services::{FileReferenceRequest, ServiceError, StartTurn};
use craft_domain::entities::{LineRange, SkillActivation, Turn};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{SessionId, TurnId};
use craft_protocol::methods::{
    InputReference, Request, Response, TurnListResult, TurnResult, TurnStartResult, TurnSteerResult,
};
use craft_protocol::pagination::SortDirection;

use super::Call;
use crate::error_map::{not_implemented, validation_error};
use crate::mapping::item::{item, offset_page};
use crate::mapping::turn as map;
use crate::mapping::{HandlerResult, dom, enum_to_domain, page_info, page_request};

async fn load_item(
    call: &Call<'_>,
    id: &craft_domain::ids::ItemId,
) -> HandlerResult<craft_protocol::dto::Item> {
    let stored = call.svc.ctx.ports.items.get(id).await?;
    item(&stored.value)
}

async fn turn_result(call: &Call<'_>, id: &TurnId) -> HandlerResult<TurnResult> {
    let t = call.svc.turns.get(&call.principal, id).await?;
    Ok(TurnResult {
        turn: map::turn(&t.value)?,
    })
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let turns = &call.svc.turns;
    let principal = &call.principal;
    Ok(match request {
        Request::TurnStart(p) => {
            if !p.input.artifact_ids.is_empty() {
                return Err(
                    ServiceError::unsupported("artifact inputs are not supported yet").into(),
                );
            }
            if p.configuration.is_some() {
                return Err(ServiceError::unsupported(
                    "per-turn configuration is not supported yet; use session.update",
                )
                .into());
            }
            let session_id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let skills = p
                .skills
                .iter()
                .map(|s| {
                    Ok(SkillActivation {
                        name: craft_domain::names::SkillId::new(s.name.clone())?,
                        arguments: s.arguments.clone(),
                    })
                })
                .collect::<HandlerResult<Vec<_>>>()?;
            let file_references = p
                .input
                .references
                .iter()
                .map(|r| match r {
                    InputReference::FileReference { path, range } => FileReferenceRequest {
                        path: path.clone(),
                        range: range.map(|r| LineRange {
                            start_line: r.start_line,
                            end_line: r.end_line,
                        }),
                    },
                })
                .collect();
            let idempotency_key = call
                .meta
                .idempotency_key
                .as_ref()
                .map(|k| IdempotencyKey::new(k.as_str()))
                .transpose()?;
            let started = turns
                .start(
                    principal,
                    StartTurn {
                        session_id,
                        text: p.input.text,
                        idempotency_key,
                        queue_if_busy: p.queue_if_busy,
                        skills,
                        file_references,
                    },
                )
                .await?;
            let turn: &Turn = &started.turn.value;
            let input = turn
                .input_item_id
                .ok_or_else(|| ServiceError::internal("started turn has no input item"))?;
            Response::TurnStart(TurnStartResult {
                turn: map::turn(turn)?,
                input_item: load_item(call, &input).await?,
            })
        }
        Request::TurnGet(p) => {
            let id: TurnId = dom(p.turn_id.as_str(), "turn_id")?;
            Response::TurnGet(turn_result(call, &id).await?)
        }
        Request::TurnList(p) => {
            if p.order == Some(SortDirection::Desc) {
                return Err(ServiceError::unsupported(
                    "turn.list returns oldest first; order=desc is not supported yet",
                )
                .into());
            }
            let session_id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            if p.status.is_empty() {
                let page = turns
                    .list(principal, &session_id, &page_request(&p.page))
                    .await?;
                Response::TurnList(TurnListResult {
                    items: page
                        .items
                        .iter()
                        .map(|t| map::turn(&t.value))
                        .collect::<HandlerResult<_>>()?,
                    page: page_info(&page),
                })
            } else {
                let wanted = p
                    .status
                    .iter()
                    .map(|s| enum_to_domain(s, "status"))
                    .collect::<HandlerResult<Vec<craft_domain::state::TurnStatus>>>()?;
                let mut all = Vec::new();
                let mut page = RepoPage::first(500);
                loop {
                    let chunk = turns.list(principal, &session_id, &page).await?;
                    all.extend(
                        chunk
                            .items
                            .into_iter()
                            .filter(|t| wanted.contains(&t.value.status)),
                    );
                    match chunk.next_cursor {
                        Some(c) => page = RepoPage::after(c, 500),
                        None => break,
                    }
                }
                let (items, info) = offset_page(all, &p.page)?;
                Response::TurnList(TurnListResult {
                    items: items
                        .iter()
                        .map(|t| map::turn(&t.value))
                        .collect::<HandlerResult<_>>()?,
                    page: info,
                })
            }
        }
        Request::TurnInterrupt(p) => {
            let id: TurnId = dom(p.turn_id.as_str(), "turn_id")?;
            turns.interrupt(principal, &id, p.reason.as_deref()).await?;
            Response::TurnInterrupt(turn_result(call, &id).await?)
        }
        Request::TurnCancel(p) => {
            let id: TurnId = dom(p.turn_id.as_str(), "turn_id")?;
            turns.cancel(principal, &id, p.reason.as_deref()).await?;
            Response::TurnCancel(turn_result(call, &id).await?)
        }
        Request::TurnSteer(p) => {
            let id: TurnId = dom(p.turn_id.as_str(), "turn_id")?;
            let turn = turns.get(principal, &id).await?;
            let session = call
                .svc
                .sessions
                .get(principal, &turn.value.session_id)
                .await?;
            if session.value.current_turn_id != Some(id) {
                return Err(ServiceError::conflict(
                    "the turn is not the active turn of its session",
                )
                .with_detail(
                    "active_turn_id",
                    session.value.current_turn_id.map(|t| t.to_string()),
                )
                .into());
            }
            if p.text.trim().is_empty() {
                return Err(validation_error("text", "must not be empty").into());
            }
            let outcome = turns
                .steer(principal, &turn.value.session_id, p.text)
                .await?;
            Response::TurnSteer(TurnSteerResult {
                turn: map::turn(&turns.get(principal, &id).await?.value)?,
                item: load_item(call, &outcome.item_id).await?,
            })
        }
        other => return Err(not_implemented(other.method().as_str(), "not a turn method").into()),
    })
}
