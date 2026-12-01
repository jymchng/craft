//! `workspace.*` handlers (`update`, `snapshot` and `restore` are answered by
//! the dispatcher as not yet implemented, see `crate::status`).

use craft_domain::ids::{ProjectId, WorkspaceId};
use craft_protocol::methods::{
    DeleteResult, Request, Response, WorkspaceListResult, WorkspaceResult,
};

use super::Call;
use crate::error_map::{not_implemented, validation_error};
use crate::mapping::workspace as map;
use crate::mapping::{HandlerResult, dom, page_info, page_request};

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let workspaces = &call.svc.workspaces;
    let principal = &call.principal;
    Ok(match request {
        Request::WorkspaceCreate(p) => {
            let project: ProjectId = dom(p.project_id.as_str(), "project_id")?;
            let created = workspaces
                .create(principal, &project, map::create(&p)?)
                .await?;
            Response::WorkspaceCreate(WorkspaceResult {
                workspace: map::workspace(&created)?,
            })
        }
        Request::WorkspaceGet(p) => {
            let id: WorkspaceId = dom(p.workspace_id.as_str(), "workspace_id")?;
            Response::WorkspaceGet(WorkspaceResult {
                workspace: map::workspace(&workspaces.get(principal, &id).await?)?,
            })
        }
        Request::WorkspaceList(p) => {
            let Some(project) = &p.project_id else {
                return Err(
                    validation_error("project_id", "workspaces are listed per project").into(),
                );
            };
            let project: ProjectId = dom(project.as_str(), "project_id")?;
            let page = workspaces
                .list(principal, &project, &page_request(&p.page))
                .await?;
            Response::WorkspaceList(WorkspaceListResult {
                items: page
                    .items
                    .iter()
                    .map(map::workspace)
                    .collect::<HandlerResult<_>>()?,
                page: page_info(&page),
            })
        }
        Request::WorkspaceDelete(p) => {
            if !p.confirm {
                return Err(validation_error(
                    "confirm",
                    "deleting a workspace requires confirm: true",
                )
                .into());
            }
            let id: WorkspaceId = dom(p.workspace_id.as_str(), "workspace_id")?;
            let deleted = match workspaces.remove(principal, &id, p.remove_files).await {
                Ok(()) => true,
                Err(e) if e.kind() == craft_application::services::ErrorKind::NotFound => false,
                Err(e) => return Err(e.into()),
            };
            Response::WorkspaceDelete(DeleteResult { deleted })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not a workspace method").into());
        }
    })
}
