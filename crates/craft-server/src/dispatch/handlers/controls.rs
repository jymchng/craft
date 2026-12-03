//! Session controls, catalog and workspace-view handlers:
//! `session.set_model`, `session.compact`, `session.context`,
//! `session.usage`, `provider.list`, `model.list`, `workspace.list_files`,
//! `workspace.status`, `workspace.diff`.
//!
//! Thin translation only: authorization, validation of model selections,
//! compaction scheduling and workspace inspection live in
//! `craft_application::services::{SessionControlService, CatalogService,
//! WorkspaceViewService}`.

use craft_application::ports::Versioned;
use craft_application::services::FileQuery;
use craft_domain::entities::Session;
use craft_domain::ids::SessionId;
use craft_domain::names::ProviderId;
use craft_protocol::methods::{
    ModelListResult, ProviderListResult, Request, Response, SessionCompactResult,
    SessionSetModelResult,
};

use super::Call;
use crate::error_map::{not_implemented, validation_error};
use crate::mapping::controls as map;
use crate::mapping::{HandlerResult, dom};

/// Whether `request` is served by this module.
pub(crate) const fn handles(request: &Request) -> bool {
    matches!(
        request,
        Request::SessionSetModel(_)
            | Request::SessionCompact(_)
            | Request::SessionContext(_)
            | Request::SessionUsage(_)
            | Request::ProviderList(_)
            | Request::ModelList(_)
            | Request::WorkspaceListFiles(_)
            | Request::WorkspaceStatus(_)
            | Request::WorkspaceDiff(_)
    )
}

async fn session_dto(
    call: &Call<'_>,
    v: &Versioned<Session>,
) -> HandlerResult<craft_protocol::dto::Session> {
    let attached = call
        .svc
        .ctx
        .ports
        .attachments
        .list_by_session(&v.value.id, true)
        .await?;
    let mut dto =
        crate::mapping::session::session(v, u32::try_from(attached.len()).unwrap_or(u32::MAX))?;
    crate::mapping::session::apply_scratch(&mut dto, &v.value.id, call.svc.ctx.scratch.as_ref());
    Ok(dto)
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let principal = &call.principal;
    let controls = &call.svc.controls;
    Ok(match request {
        Request::SessionSetModel(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let change = controls
                .set_model(principal, &id, map::model_selection(&p)?)
                .await?;
            Response::SessionSetModel(SessionSetModelResult {
                session: session_dto(call, &change.session).await?,
                model: change.model.as_ref().map(map::model),
            })
        }
        Request::SessionCompact(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let started = controls.compact(principal, &id, p.instructions).await?;
            Response::SessionCompact(SessionCompactResult {
                session: session_dto(call, &started.session).await?,
                turn: crate::mapping::turn::turn(&started.turn.value)?,
            })
        }
        Request::SessionContext(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            Response::SessionContext(map::context(&controls.context(principal, &id).await?)?)
        }
        Request::SessionUsage(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let mut result = map::usage(&controls.usage(principal, &id).await?)?;
            if p.include_children {
                // `controls.usage` authorized the session above.
                let rollup = call.svc.orchestration.descendants_usage(&id).await?;
                result.children = Some(map::children_usage(&rollup));
            }
            Response::SessionUsage(result)
        }
        Request::ProviderList(_) => Response::ProviderList(ProviderListResult {
            items: call
                .svc
                .catalog
                .providers(principal)
                .await?
                .iter()
                .map(map::provider)
                .collect(),
        }),
        Request::ModelList(p) => {
            let provider = p
                .provider_id
                .as_deref()
                .map(|id| {
                    ProviderId::new(id).map_err(|e| validation_error("provider_id", &e.message))
                })
                .transpose()?;
            let models = call
                .svc
                .catalog
                .models(principal, provider.as_ref())
                .await?;
            let (items, page) = map::model_page(&models, &p.page)?;
            Response::ModelList(ModelListResult { items, page })
        }
        Request::WorkspaceListFiles(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let page = call
                .svc
                .workspace_view
                .list_files(
                    principal,
                    &id,
                    FileQuery {
                        prefix: p.prefix,
                        glob: p.glob,
                        case_insensitive: p.case_insensitive,
                        include_directories: p.include_directories,
                        cursor: p.page.cursor,
                        limit: p
                            .page
                            .limit
                            .map(|l| usize::try_from(l).unwrap_or(usize::MAX)),
                    },
                )
                .await?;
            Response::WorkspaceListFiles(map::file_page(page))
        }
        Request::WorkspaceStatus(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            Response::WorkspaceStatus(map::status(
                call.svc.workspace_view.status(principal, &id).await?,
            ))
        }
        Request::WorkspaceDiff(p) => {
            let id: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let max = p
                .max_bytes_per_file
                .map(|b| usize::try_from(b).unwrap_or(usize::MAX));
            Response::WorkspaceDiff(map::diff(
                call.svc
                    .workspace_view
                    .diff(principal, &id, &p.paths, p.include_untracked, max)
                    .await?,
            ))
        }
        other => {
            return Err(
                not_implemented(other.method().as_str(), "not a session-control method").into(),
            );
        }
    })
}
