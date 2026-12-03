//! `project.*` handlers.

use craft_application::services::ServiceError;
use craft_domain::ids::ProjectId;
use craft_protocol::methods::{DeleteResult, ProjectListResult, ProjectResult, Request, Response};

use super::Call;
use crate::error_map::{not_implemented, validation_error};
use crate::mapping::project as map;
use crate::mapping::{HandlerResult, dom, page_info, page_request};

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let projects = &call.svc.projects;
    let principal = &call.principal;
    Ok(match request {
        Request::ProjectCreate(p) => {
            let created = projects.create(principal, map::create(p)?).await?;
            Response::ProjectCreate(ProjectResult {
                project: map::project(&created)?,
            })
        }
        Request::ProjectGet(p) => {
            let id: ProjectId = dom(p.project_id.as_str(), "project_id")?;
            Response::ProjectGet(ProjectResult {
                project: map::project(&projects.get(principal, &id).await?)?,
            })
        }
        Request::ProjectList(p) => {
            let page = projects.list(principal, &page_request(&p.page)).await?;
            Response::ProjectList(ProjectListResult {
                items: page
                    .items
                    .iter()
                    .map(map::project)
                    .collect::<HandlerResult<_>>()?,
                page: page_info(&page),
            })
        }
        Request::ProjectUpdate(p) => {
            let id: ProjectId = dom(p.project_id.as_str(), "project_id")?;
            let patch = map::patch(&p)?;
            if let Some(expected) = p.expected_revision {
                let current = map::revision_of(projects.get(principal, &id).await?.updated_at);
                if current != expected {
                    return Err(ServiceError::conflict(format!(
                        "project changed: expected revision {expected}, found {current}"
                    ))
                    .with_detail("current_revision", current)
                    .into());
                }
            }
            Response::ProjectUpdate(ProjectResult {
                project: map::project(&projects.update(principal, &id, patch).await?)?,
            })
        }
        Request::ProjectDelete(p) => {
            if !p.confirm {
                return Err(validation_error(
                    "confirm",
                    "deleting a project requires confirm: true",
                )
                .into());
            }
            let id: ProjectId = dom(p.project_id.as_str(), "project_id")?;
            let deleted = match projects.delete(principal, &id).await {
                Ok(()) => true,
                // Deletes are idempotent: an already-gone project is `deleted: false`.
                Err(e) if e.kind() == craft_application::services::ErrorKind::NotFound => false,
                Err(e) => return Err(e.into()),
            };
            Response::ProjectDelete(DeleteResult { deleted })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not a project method").into());
        }
    })
}
