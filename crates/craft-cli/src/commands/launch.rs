//! Which session a bare `craft` invocation works on: the launch flags
//! (`--continue`, `--resume`, `--workspace`, `--model`, tool lists) resolved
//! through the public protocol. Shared by the TUI launch path and `craft -p`.
//!
//! A *workspace of the current directory* is the workspace whose recorded
//! working directory equals the current directory, or else the deepest one
//! that contains it. Only `craft -p` creates one when none exists (a project
//! and a `local_directory` workspace named after the directory, announced on
//! stderr); `--continue` never creates anything.

use std::path::{Path, PathBuf};

use craft_client::Client;
use craft_protocol::dto::{Session, Workspace};
use serde_json::{Value, json};

use super::params;
use crate::cli::LaunchArgs;
use crate::context::Ctx;
use crate::error::{CliError, ExitCode};

/// Upper bound of `workspace.list` pages read while looking for the current
/// directory (200 rows each).
const MAX_WORKSPACE_PAGES: usize = 50;

/// The current directory, canonicalized when possible.
///
/// # Errors
/// The current directory cannot be determined.
pub(crate) fn current_dir(ctx: &Ctx) -> Result<PathBuf, CliError> {
    let dir = match &ctx.project_dir {
        Some(dir) => dir.clone(),
        None => std::env::current_dir()
            .map_err(|e| CliError::generic(format!("cannot read the current directory: {e}")))?,
    };
    Ok(std::fs::canonicalize(&dir).unwrap_or(dir))
}

fn same_or_canonical(recorded: &str) -> PathBuf {
    let path = PathBuf::from(recorded);
    std::fs::canonicalize(&path).unwrap_or(path)
}

/// Chooses the workspace of `dir` among `workspaces`: an exact match, else
/// the deepest workspace directory containing `dir`.
#[must_use]
pub(crate) fn pick_workspace<'a>(workspaces: &'a [Workspace], dir: &Path) -> Option<&'a Workspace> {
    let mut best: Option<(&Workspace, usize)> = None;
    for workspace in workspaces {
        let root = same_or_canonical(&workspace.working_directory);
        if root == dir {
            return Some(workspace);
        }
        if dir.starts_with(&root) {
            let depth = root.components().count();
            if best.is_none_or(|(_, d)| depth > d) {
                best = Some((workspace, depth));
            }
        }
    }
    best.map(|(workspace, _)| workspace)
}

async fn all_workspaces(client: &Client) -> Result<Vec<Workspace>, CliError> {
    let mut items = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_WORKSPACE_PAGES {
        let result = client
            .workspaces()
            .list(params(json!({"limit": 200, "cursor": cursor}))?)
            .await?;
        items.extend(result.items);
        match result.page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    Ok(items)
}

/// The workspace named by `--workspace`, or the one of the current directory.
/// With `create`, a missing workspace is created (with its own project).
///
/// # Errors
/// Protocol failures; an unknown `--workspace` id (exit 5).
pub(crate) async fn workspace(
    ctx: &mut Ctx,
    client: &Client,
    launch: &LaunchArgs,
    create: bool,
) -> Result<Option<Workspace>, CliError> {
    if let Some(id) = &launch.workspace {
        let result = client
            .workspaces()
            .get(params(json!({"workspace_id": id}))?)
            .await?;
        return Ok(Some(result.workspace));
    }
    let dir = current_dir(ctx)?;
    let workspaces = all_workspaces(client).await?;
    if let Some(found) = pick_workspace(&workspaces, &dir) {
        return Ok(Some(found.clone()));
    }
    if !create {
        return Ok(None);
    }
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("workspace")
        .to_owned();
    let directory = dir.to_str().ok_or_else(|| {
        CliError::usage(format!(
            "the current directory is not valid UTF-8: {}",
            dir.display()
        ))
    })?;
    let project = client
        .projects()
        .create(params(json!({
            "name": name,
            "description": format!("created by `craft -p` for {directory}"),
        }))?)
        .await?
        .project;
    let workspace = client
        .workspaces()
        .create(params(json!({
            "project_id": project.id,
            "name": name,
            "kind": "local_directory",
            "working_directory": directory,
        }))?)
        .await?
        .workspace;
    ctx.out.note(&format!(
        "registered {directory} as workspace {} (project {})",
        workspace.id, project.id
    ));
    Ok(Some(workspace))
}

/// The most recently active top-level, unarchived session of `workspace`.
///
/// # Errors
/// Protocol failures.
pub(crate) async fn latest_session(
    client: &Client,
    workspace: &Workspace,
) -> Result<Option<Session>, CliError> {
    let result = client
        .sessions()
        .list(params(json!({
            "filter": {"workspace_id": workspace.id, "roots_only": true},
            "sort": {"field": "last_activity", "direction": "desc"},
            "limit": 1,
        }))?)
        .await?;
    Ok(result.items.into_iter().next())
}

/// `--continue`: the latest session of the current directory's workspace.
///
/// # Errors
/// `not_found` (exit 5) when the directory has no workspace or no session.
pub(crate) async fn continue_target(
    ctx: &mut Ctx,
    client: &Client,
    launch: &LaunchArgs,
) -> Result<Session, CliError> {
    let dir = current_dir(ctx)?;
    let Some(workspace) = workspace(ctx, client, launch, false).await? else {
        return Err(CliError::new(
            ExitCode::NotFound,
            format!(
                "no session to continue: {} is not a craft workspace",
                dir.display()
            ),
        )
        .with_hint("start one with: craft -p \"<prompt>\" (or open craft and create a session)"));
    };
    latest_session(client, &workspace).await?.ok_or_else(|| {
        CliError::new(
            ExitCode::NotFound,
            format!("no session to continue in workspace {}", workspace.id),
        )
        .with_hint("start one with: craft -p \"<prompt>\"")
    })
}

/// `--resume <id>`: the session, with a clear error when it does not exist.
///
/// # Errors
/// Usage error for a malformed id; `not_found` (exit 5) for an unknown one.
pub(crate) async fn resume_target(client: &Client, id: &str) -> Result<Session, CliError> {
    let request = params(json!({"session_id": id})).map_err(|mut error| {
        error.message = format!("`{id}` is not a session id (ses_...)");
        error
    })?;
    match client.sessions().get(request).await {
        Ok(result) => Ok(result.session),
        Err(error) => {
            let mut error = CliError::from(error);
            if error.code == ExitCode::NotFound {
                error.message = format!("no session {id}");
                error.hint = Some("list sessions with: craft session list".to_owned());
            }
            Err(error)
        }
    }
}

/// Splits tool lists given as repeated flags and/or comma or space separated
/// values, and maps Claude Code tool names to craft tool ids.
///
/// # Errors
/// Usage error for a permission pattern (`Bash(git:*)`) or a malformed name.
pub(crate) fn tool_names(values: &[String]) -> Result<Vec<String>, CliError> {
    let mut names: Vec<String> = Vec::new();
    for value in values {
        for word in value
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|w| !w.is_empty())
        {
            if word.contains('(') || word.contains('*') {
                return Err(CliError::usage(format!(
                    "tool pattern `{word}` is not supported; name whole tools (for example Bash, \
                     Read, fs_read)"
                )));
            }
            let valid = word
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
                && word.len() <= 128
                && word.chars().all(|c| {
                    c.is_ascii_alphanumeric()
                        || matches!(c, '.' | '_' | '-' | ':' | '/' | '@' | '+')
                });
            if !valid {
                return Err(CliError::usage(format!("`{word}` is not a tool name")));
            }
            let aliases = tool_alias(word);
            let expanded: Vec<&str> = if aliases.is_empty() {
                vec![word]
            } else {
                aliases.to_vec()
            };
            for name in expanded {
                if !names.iter().any(|n| n == name) {
                    names.push(name.to_owned());
                }
            }
        }
    }
    Ok(names)
}

/// Claude Code tool names and the craft tools they stand for. Any other name
/// is used as given (craft tool ids such as `fs_read`, MCP tool ids).
#[must_use]
pub(crate) fn tool_alias(name: &str) -> &'static [&'static str] {
    match name {
        "Bash" => &[
            "shell_run",
            "shell_bg_start",
            "shell_bg_logs",
            "shell_bg_stop",
        ],
        "Read" => &["fs_read"],
        "Write" => &["fs_write"],
        "Edit" | "MultiEdit" => &["fs_edit"],
        "Glob" => &["fs_glob"],
        "Grep" => &["fs_grep"],
        "LS" => &["fs_list"],
        "WebFetch" => &["http_fetch"],
        _ => &[],
    }
}

/// The `configuration` overrides of the launch flags (`model`,
/// `tool_permissions`), merged over `base`. `None` when no flag asks for a
/// change.
///
/// # Errors
/// Usage errors from [`tool_names`].
pub(crate) fn configuration_overrides(
    launch: &LaunchArgs,
    base: &Value,
) -> Result<Option<Value>, CliError> {
    let allow = tool_names(&launch.tools)?;
    let deny = tool_names(&launch.disallowed_tools)?;
    if launch.model.is_none() && allow.is_empty() && deny.is_empty() {
        return Ok(None);
    }
    let mut config = match base {
        Value::Object(map) => map.clone(),
        _ => serde_json::Map::new(),
    };
    if let Some(model) = &launch.model {
        config.insert("model".to_owned(), json!(model));
    }
    if !allow.is_empty() || !deny.is_empty() {
        let mut permissions = match config.get("tool_permissions") {
            Some(Value::Object(map)) => map.clone(),
            _ => serde_json::Map::new(),
        };
        if !allow.is_empty() {
            permissions.insert("allow".to_owned(), json!(allow));
        }
        if !deny.is_empty() {
            permissions.insert("deny".to_owned(), json!(deny));
        }
        config.insert("tool_permissions".to_owned(), Value::Object(permissions));
    }
    Ok(Some(Value::Object(config)))
}

/// Applies the launch flags' configuration overrides to an existing session
/// (`session.update` with an optimistic revision guard). Returns the session
/// as it is afterwards.
///
/// # Errors
/// Protocol failures; a concurrent change is a conflict (exit 6).
pub(crate) async fn apply_overrides(
    client: &Client,
    launch: &LaunchArgs,
    session: Session,
) -> Result<Session, CliError> {
    let base = serde_json::to_value(&session.configuration).unwrap_or(Value::Null);
    let Some(configuration) = configuration_overrides(launch, &base)? else {
        return Ok(session);
    };
    let result = client
        .sessions()
        .update(params(json!({
            "session_id": session.id,
            "expected_revision": session.revision,
            "configuration": configuration,
        }))?)
        .await?;
    Ok(result.session)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(id: &str, dir: &str) -> Workspace {
        serde_json::from_value(json!({
            "id": id, "project_id": "prj_1", "name": "w", "kind": "local_directory",
            "working_directory": dir, "created_at": "2026-12-01T10:00:00Z",
            "updated_at": "2026-12-01T10:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn the_exact_directory_wins_then_the_deepest_parent() {
        let all = vec![
            workspace("wks_root", "/nonexistent-craft/a"),
            workspace("wks_deep", "/nonexistent-craft/a/b"),
            workspace("wks_other", "/nonexistent-craft/z"),
        ];
        let pick = |dir: &str| pick_workspace(&all, Path::new(dir)).map(|w| w.id.to_string());
        assert_eq!(pick("/nonexistent-craft/a").as_deref(), Some("wks_root"));
        assert_eq!(
            pick("/nonexistent-craft/a/b/c").as_deref(),
            Some("wks_deep")
        );
        assert_eq!(pick("/nonexistent-craft/a/x").as_deref(), Some("wks_root"));
        assert_eq!(pick("/nonexistent-craft/ab"), None);
        assert_eq!(pick("/elsewhere"), None);
    }

    #[test]
    fn tool_lists_split_and_map_claude_names() {
        let names = tool_names(&["Read,Edit".into(), "fs_read  mcp:git/log".into()]).unwrap();
        assert_eq!(names, vec!["fs_read", "fs_edit", "mcp:git/log"]);
        let bash = tool_names(&["Bash".into()]).unwrap();
        assert_eq!(bash[0], "shell_run");
        let err = tool_names(&["Bash(git log:*)".into()]).unwrap_err();
        assert_eq!(err.code, ExitCode::Usage);
        assert!(err.message.contains("pattern"), "{}", err.message);
        assert_eq!(
            tool_names(&["-x".into()]).unwrap_err().code,
            ExitCode::Usage
        );
    }

    #[test]
    fn overrides_merge_over_the_existing_configuration() {
        let launch = LaunchArgs {
            model: Some("m2".into()),
            disallowed_tools: vec!["Bash".into()],
            ..LaunchArgs::default()
        };
        let base =
            json!({"provider": "p", "model": "m1", "tool_permissions": {"allow": ["fs_read"]}});
        let merged = configuration_overrides(&launch, &base).unwrap().unwrap();
        assert_eq!(merged["provider"], "p");
        assert_eq!(merged["model"], "m2");
        assert_eq!(merged["tool_permissions"]["allow"], json!(["fs_read"]));
        assert_eq!(merged["tool_permissions"]["deny"][0], "shell_run");
        assert!(
            configuration_overrides(&LaunchArgs::default(), &base)
                .unwrap()
                .is_none()
        );
    }
}
