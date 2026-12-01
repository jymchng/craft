//! `craft project ...` and `craft workspace ...`.

use serde::Serialize;
use serde_json::json;

use super::{next_page_hint, params, with_page};
use crate::cli::{ProjectCommand, WorkspaceCommand};
use crate::connect;
use crate::context::Ctx;
use crate::error::CliError;
use crate::output::table::{Col, col, details, short_col, table_or, time_col};

const PROJECT_COLS: [Col; 4] = [
    col("ID", "id"),
    col("NAME", "name"),
    short_col("REPOSITORY", "repository_url", 50),
    time_col("UPDATED", "updated_at"),
];

const PROJECT_DETAILS: [Col; 8] = [
    col("id", "id"),
    col("name", "name"),
    col("description", "description"),
    col("repository", "repository_url"),
    col("default branch", "default_branch"),
    col("owner", "owner_id"),
    time_col("created", "created_at"),
    time_col("updated", "updated_at"),
];

const WORKSPACE_COLS: [Col; 6] = [
    col("ID", "id"),
    col("NAME", "name"),
    col("KIND", "kind"),
    col("PROJECT", "project_id"),
    short_col("DIRECTORY", "working_directory", 50),
    time_col("UPDATED", "updated_at"),
];

const WORKSPACE_DETAILS: [Col; 10] = [
    col("id", "id"),
    col("name", "name"),
    col("kind", "kind"),
    col("project", "project_id"),
    col("directory", "working_directory"),
    col("repository root", "repository_root"),
    col("branch", "git_branch"),
    col("executor", "executor_id"),
    time_col("created", "created_at"),
    time_col("updated", "updated_at"),
];

fn emit_one<T: Serialize>(
    ctx: &mut Ctx,
    command: &str,
    result: &T,
    member: &'static str,
    cols: &'static [Col],
) -> Result<(), CliError> {
    ctx.out.emit(command, result, |value, out| {
        details(&value[member], cols, out.now(), out.color())
    })
}

/// Runs a `craft project` command.
pub async fn run_project(ctx: &mut Ctx, command: ProjectCommand) -> Result<(), CliError> {
    let client = connect::connect(ctx).await?;
    let result = async {
        match command {
            ProjectCommand::Create {
                name,
                description,
                repository_url,
                default_branch,
            } => {
                let request = params(json!({
                    "name": name,
                    "description": description,
                    "repository_url": repository_url,
                    "default_branch": default_branch,
                }))?;
                let result = client.projects().create(request).await?;
                emit_one(ctx, "project.create", &result, "project", &PROJECT_DETAILS)
            }
            ProjectCommand::List { page } => {
                let result = client
                    .projects()
                    .list(params(with_page(json!({}), &page))?)
                    .await?;
                ctx.out.emit("project.list", &result, |value, out| {
                    let mut text = table_or(
                        &value["items"],
                        &PROJECT_COLS,
                        out.now(),
                        out.color(),
                        "no projects",
                    );
                    text.push_str(&next_page_hint(value));
                    text
                })
            }
            ProjectCommand::Inspect { project_id } => {
                let request = params(json!({"project_id": project_id}))?;
                let result = client.projects().get(request).await?;
                emit_one(ctx, "project.inspect", &result, "project", &PROJECT_DETAILS)
            }
        }
    }
    .await;
    client.close().await;
    result
}

/// Runs a `craft workspace` command.
pub async fn run_workspace(ctx: &mut Ctx, command: WorkspaceCommand) -> Result<(), CliError> {
    let client = connect::connect(ctx).await?;
    let result = async {
        match command {
            WorkspaceCommand::Create {
                project,
                name,
                dir,
                kind,
                branch,
            } => {
                let request = params(json!({
                    "project_id": project,
                    "name": name,
                    "working_directory": dir,
                    "kind": kind.map(|k| k.wire()),
                    "git_branch": branch,
                }))?;
                let result = client.workspaces().create(request).await?;
                emit_one(
                    ctx,
                    "workspace.create",
                    &result,
                    "workspace",
                    &WORKSPACE_DETAILS,
                )
            }
            WorkspaceCommand::List { project, page } => {
                let request = params(with_page(json!({"project_id": project}), &page))?;
                let result = client.workspaces().list(request).await?;
                ctx.out.emit("workspace.list", &result, |value, out| {
                    let mut text = table_or(
                        &value["items"],
                        &WORKSPACE_COLS,
                        out.now(),
                        out.color(),
                        "no workspaces",
                    );
                    text.push_str(&next_page_hint(value));
                    text
                })
            }
            WorkspaceCommand::Inspect { workspace_id } => {
                let request = params(json!({"workspace_id": workspace_id}))?;
                let result = client.workspaces().get(request).await?;
                emit_one(
                    ctx,
                    "workspace.inspect",
                    &result,
                    "workspace",
                    &WORKSPACE_DETAILS,
                )
            }
        }
    }
    .await;
    client.close().await;
    result
}
