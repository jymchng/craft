//! Domain to wire mapping for `workspace.*`.
//!
//! The wire `environment` object has the shape
//! `{"variables": {NAME: value}, "passthrough": [NAME, ...]}`. Values of
//! variables whose names look sensitive (`token`, `secret`, `password`, ...)
//! are redacted on output.

use craft_application::services::{CreateWorkspace, ServiceError, WorkspaceSource};
use craft_domain::entities::{EnvironmentConfiguration, Workspace, WorkspaceKind};
use craft_observability::{REDACTED, is_sensitive_key};
use craft_protocol::dto::{JsonObject, Workspace as WireWorkspace, WorkspaceKind as WireKind};
use craft_protocol::ids::{ProjectId, WorkspaceId};
use craft_protocol::methods::WorkspaceCreateParams;
use serde_json::{Value, json};

use super::common::{HandlerResult, dom, wire};
use super::project::revision_of;
use crate::error_map::validation_error;

fn kind_to_wire(k: WorkspaceKind) -> WireKind {
    match k {
        WorkspaceKind::LocalDirectory => WireKind::LocalDirectory,
        WorkspaceKind::GitWorktree => WireKind::GitWorktree,
        WorkspaceKind::ContainerMount => WireKind::Container,
        WorkspaceKind::RemoteFs => WireKind::Remote,
        WorkspaceKind::Cloud => WireKind::Cloud,
    }
}

fn environment_to_wire(env: &EnvironmentConfiguration) -> JsonObject {
    let variables: JsonObject = env
        .variables
        .iter()
        .map(|(k, v)| {
            let shown = if is_sensitive_key(k) {
                REDACTED.to_owned()
            } else {
                v.clone()
            };
            (k.clone(), Value::String(shown))
        })
        .collect();
    let mut out = JsonObject::new();
    out.insert("variables".to_owned(), Value::Object(variables));
    out.insert("passthrough".to_owned(), json!(env.passthrough));
    out
}

/// Parses the wire environment object.
///
/// # Errors
///
/// A validation error when the object has keys other than `variables` /
/// `passthrough` or values of the wrong type.
pub fn environment_from_wire(env: &JsonObject) -> HandlerResult<EnvironmentConfiguration> {
    let mut out = EnvironmentConfiguration::default();
    for (key, value) in env {
        match key.as_str() {
            "variables" => {
                let map = value.as_object().ok_or_else(|| {
                    validation_error("environment.variables", "must be an object")
                })?;
                for (name, v) in map {
                    let text = v.as_str().ok_or_else(|| {
                        validation_error("environment.variables", "values must be strings")
                    })?;
                    out.variables.insert(name.clone(), text.to_owned());
                }
            }
            "passthrough" => {
                let list = value.as_array().ok_or_else(|| {
                    validation_error("environment.passthrough", "must be an array")
                })?;
                for v in list {
                    let name = v.as_str().ok_or_else(|| {
                        validation_error("environment.passthrough", "entries must be strings")
                    })?;
                    out.passthrough.push(name.to_owned());
                }
            }
            other => {
                return Err(validation_error(
                    "environment",
                    &format!("unknown member `{other}`; expected `variables` and `passthrough`"),
                )
                .into());
            }
        }
    }
    Ok(out)
}

/// Maps a workspace to its DTO.
///
/// # Errors
///
/// An internal error when an identifier is not representable on the wire.
pub fn workspace(w: &Workspace) -> HandlerResult<WireWorkspace> {
    Ok(WireWorkspace {
        schema_version: craft_protocol::dto::default_schema_version(),
        id: wire::<WorkspaceId>(&w.id)?,
        project_id: wire::<ProjectId>(&w.project_id)?,
        name: w.name.clone(),
        kind: kind_to_wire(w.kind),
        working_directory: w.working_directory.clone(),
        repository_root: w.repository_root.clone(),
        git_branch: w.git_branch.clone(),
        git_worktree_id: w.git_worktree_id.clone(),
        executor_id: w.executor_id.as_ref().map(wire).transpose()?,
        environment: environment_to_wire(&w.environment),
        revision: revision_of(w.updated_at),
        created_at: w.created_at,
        updated_at: w.updated_at,
    })
}

/// `workspace.create` parameters to the service request.
///
/// # Errors
///
/// `unsupported` for container, remote and cloud workspaces; a validation
/// error when a git worktree lacks `repository_root` or `git_branch`.
pub fn create(p: &WorkspaceCreateParams) -> HandlerResult<CreateWorkspace> {
    let source = match p.kind.unwrap_or(WireKind::LocalDirectory) {
        WireKind::LocalDirectory => WorkspaceSource::LocalDirectory {
            path: p.working_directory.clone(),
        },
        WireKind::GitWorktree => WorkspaceSource::GitWorktree {
            repository_root: p
                .repository_root
                .clone()
                .ok_or_else(|| validation_error("repository_root", "required for git worktrees"))?,
            branch: p
                .git_branch
                .clone()
                .ok_or_else(|| validation_error("git_branch", "required for git worktrees"))?,
            base_ref: None,
        },
        other => {
            return Err(ServiceError::unsupported(format!(
                "workspace kind `{other}` is not supported yet"
            ))
            .into());
        }
    };
    Ok(CreateWorkspace {
        name: p.name.clone(),
        source,
        executor_id: p
            .executor_id
            .as_ref()
            .map(|e| dom(e.as_str(), "executor_id"))
            .transpose()?,
        environment: environment_from_wire(&p.environment)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_roundtrip_and_redaction() {
        let mut env = JsonObject::new();
        env.insert(
            "variables".into(),
            json!({"PATH": "/bin", "API_TOKEN": "hunter2"}),
        );
        env.insert("passthrough".into(), json!(["HOME"]));
        let parsed = environment_from_wire(&env).unwrap();
        assert_eq!(parsed.variables["PATH"], "/bin");
        let shown = environment_to_wire(&parsed);
        assert_eq!(shown["variables"]["PATH"], "/bin");
        assert_eq!(shown["variables"]["API_TOKEN"], REDACTED);
        assert_eq!(shown["passthrough"], json!(["HOME"]));
    }

    #[test]
    fn rejects_unknown_environment_members() {
        let mut env = JsonObject::new();
        env.insert("PATH".into(), json!("/bin"));
        assert!(environment_from_wire(&env).is_err());
    }
}
