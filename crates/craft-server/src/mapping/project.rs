//! Domain to wire mapping for `project.*`.
//!
//! The domain `Project` has no revision counter: the wire `revision` is
//! derived from `updated_at` (microseconds since the epoch), which is
//! monotonic per update, so `expected_revision` keeps its optimistic-concurrency
//! meaning for projects.

use chrono::{DateTime, Utc};
use craft_application::services::{CreateProject, ProjectPatch, ServiceError};
use craft_domain::entities::Project;
use craft_protocol::dto::{JsonObject, Project as WireProject};
use craft_protocol::ids::{ProjectId, UserId};
use craft_protocol::methods::{ProjectCreateParams, ProjectUpdateParams};

use super::common::{HandlerResult, wire};

/// The pseudo revision of a project (see the module documentation).
#[must_use]
pub fn revision_of(updated_at: DateTime<Utc>) -> u64 {
    u64::try_from(updated_at.timestamp_micros())
        .unwrap_or(0)
        .saturating_add(1)
}

fn empty_to_none(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_owned())
}

/// Maps a project to its DTO.
///
/// # Errors
///
/// An internal error when an identifier is not representable on the wire.
pub fn project(p: &Project) -> HandlerResult<WireProject> {
    let configuration: JsonObject = p
        .configuration
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Ok(WireProject {
        schema_version: craft_protocol::dto::default_schema_version(),
        id: wire::<ProjectId>(&p.id)?,
        name: p.name.clone(),
        description: empty_to_none(&p.description),
        repository_url: p.repository_url.clone(),
        default_branch: p.default_branch.clone(),
        configuration,
        owner_id: wire::<UserId>(&p.owner_id)?,
        revision: revision_of(p.updated_at),
        created_at: p.created_at,
        updated_at: p.updated_at,
    })
}

/// `project.create` parameters to the service request.
///
/// # Errors
///
/// `unsupported` when `configuration` is supplied (the service has no place
/// to store it yet).
pub fn create(p: ProjectCreateParams) -> HandlerResult<CreateProject> {
    if !p.configuration.is_empty() {
        return Err(ServiceError::unsupported(
            "project configuration cannot be set at creation yet",
        )
        .into());
    }
    Ok(CreateProject {
        name: p.name,
        description: p.description.unwrap_or_default(),
        repository_url: p.repository_url,
        default_branch: p.default_branch,
    })
}

/// `project.update` patch semantics to the service patch: absent is
/// unchanged; `null` clears `description` (stored as empty).
///
/// # Errors
///
/// `unsupported` for clearing `repository_url` / `default_branch` and for a
/// `configuration` patch: `ProjectService::update` can only set them.
pub fn patch(p: &ProjectUpdateParams) -> HandlerResult<ProjectPatch> {
    if !p.configuration.is_empty() {
        return Err(
            ServiceError::unsupported("project configuration cannot be updated yet").into(),
        );
    }
    if matches!(p.repository_url, Some(None)) || matches!(p.default_branch, Some(None)) {
        return Err(ServiceError::unsupported(
            "clearing repository_url or default_branch is not supported yet",
        )
        .into());
    }
    Ok(ProjectPatch {
        name: p.name.clone(),
        description: p.description.clone().map(Option::unwrap_or_default),
        repository_url: p.repository_url.clone().flatten(),
        default_branch: p.default_branch.clone().flatten(),
    })
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    #[test]
    fn revision_changes_with_updated_at() {
        let a = Utc.timestamp_opt(10, 0).single().unwrap();
        let b = Utc.timestamp_opt(11, 0).single().unwrap();
        assert!(revision_of(b) > revision_of(a));
        assert!(revision_of(a) > 0);
    }

    #[test]
    fn patch_semantics() {
        let mut p = ProjectUpdateParams {
            project_id: ProjectId::new("prj_x").unwrap(),
            expected_revision: None,
            name: None,
            description: Some(None),
            repository_url: None,
            default_branch: None,
            configuration: JsonObject::new(),
        };
        let patch = patch(&p).unwrap();
        assert_eq!(patch.description.as_deref(), Some(""));
        assert!(patch.name.is_none());
        p.repository_url = Some(None);
        assert!(super::patch(&p).is_err());
    }
}
