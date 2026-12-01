//! Git tools: `git_status`, `git_diff`, `git_log`, `git_commit`.
//!
//! Built on `craft-git`'s hardened [`GitClient`] (hooks off, executable
//! repository config neutralised, argv-only, validated revisions) over an
//! [`ExecutorGitRunner`], so git runs through the workspace's executor.
//!
//! `git_commit` is the only mutation and it is deliberately small: it stages
//! the named paths (or everything with `all`) and commits. There is no
//! reset, checkout, clean, force-push or branch deletion tool: destructive
//! operations need `craft-git`'s `DestructiveOk` token and are not exposed to
//! the model.
//!
//! **Limitation.** `GitRepo::discover` resolves the repository root on the
//! daemon host, so these tools need a workspace path that exists on the host
//! (the local executor, or a container with a bind-mounted workspace).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use craft_domain::entities::{PermissionCategory, ReplayPolicy, SideEffectClass, ToolCategory};
use craft_domain::errors::ValidationError;
use craft_execution::policy::Actor;
use craft_git::{
    ChangeKind, CommitRequest, CommitScope, DiffRequest, DiffTarget, GitClient, GitIdentity,
    GitOptions, GitRepo, LogRequest, StatusOptions,
};
use craft_permissions::Target;
use serde::Deserialize;
use serde_json::{Value, json};

use super::git_runner::ExecutorGitRunner;
use super::support::{object_schema, path_permission};
use crate::error::ToolError;
use crate::tool::{
    PermissionEnv, Tool, ToolExecContext, ToolMeta, ToolOutput, ToolPermission, parse_args,
};

/// Deployment configuration of the git tools.
#[derive(Debug, Clone)]
pub struct GitToolConfig {
    /// Identity used for commits.
    pub identity: GitIdentity,
    /// Timeout of one git invocation.
    pub timeout: Duration,
}

impl Default for GitToolConfig {
    fn default() -> Self {
        Self {
            identity: GitIdentity::craft(),
            timeout: Duration::from_secs(60),
        }
    }
}

async fn open_repo(ctx: &ToolExecContext, cfg: &GitToolConfig) -> Result<GitRepo, ToolError> {
    let runner = ExecutorGitRunner::new(Arc::clone(&ctx.executor))
        .with_actor(Actor::labelled("git").in_session(ctx.session_id, ctx.runtime_id));
    let options = GitOptions {
        identity: Some(cfg.identity.clone()),
        timeout: cfg.timeout,
        max_output: 4 * 1024 * 1024,
        ..GitOptions::default()
    };
    let client = GitClient::new(Arc::new(runner), options).with_cancel(ctx.cancel.clone());
    Ok(GitRepo::discover(&client, Path::new(&ctx.workspace_root)).await?)
}

fn code(k: ChangeKind) -> char {
    match k {
        ChangeKind::Unmodified => '.',
        ChangeKind::Modified => 'M',
        ChangeKind::Added => 'A',
        ChangeKind::Deleted => 'D',
        ChangeKind::Renamed => 'R',
        ChangeKind::Copied => 'C',
        ChangeKind::TypeChanged => 'T',
        ChangeKind::Unmerged => 'U',
    }
}

fn root_permission(
    env: &PermissionEnv<'_>,
    category: PermissionCategory,
) -> Result<ToolPermission, ToolError> {
    path_permission(env, category, ".")
}

// ---- git_status --------------------------------------------------------

/// Working-tree status.
#[derive(Debug)]
pub struct GitStatus {
    meta: ToolMeta,
    cfg: GitToolConfig,
}

impl GitStatus {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new(cfg: GitToolConfig) -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "git_status",
            ToolCategory::Git,
            "Show the git status of the workspace: current branch, upstream tracking and \
             changed files (columns: index, work tree).",
            object_schema(json!({}), &[]),
        )?
        .permissions([PermissionCategory::FilesystemRead])
        .side_effect(SideEffectClass::PureReadOnly)
        .replay(ReplayPolicy::ReplayRecordedResult);
        Ok(Self { meta, cfg })
    }
}

#[async_trait]
impl Tool for GitStatus {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        _args: &Value,
        env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        root_permission(env, PermissionCategory::FilesystemRead)
    }

    async fn execute(&self, _args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let repo = open_repo(ctx, &self.cfg).await?;
        let status = repo.status(StatusOptions::default()).await?;
        let b = &status.branch;
        let mut out = format!(
            "## {}{}{}\n",
            if b.detached {
                "HEAD (detached)".to_owned()
            } else {
                b.head.clone().unwrap_or_else(|| "(unborn)".to_owned())
            },
            b.upstream
                .as_ref()
                .map_or_else(String::new, |u| format!("...{u}")),
            match (b.ahead, b.behind) {
                (Some(a), Some(bh)) if a > 0 || bh > 0 => format!(" [ahead {a}, behind {bh}]"),
                _ => String::new(),
            }
        );
        for e in &status.entries {
            out.push_str(&format!(
                "{}{} {}\n",
                code(e.index),
                code(e.worktree),
                e.path.display()
            ));
        }
        if status.is_clean() {
            out.push_str("(working tree clean)\n");
        }
        Ok(ToolOutput::text(out).with_data(json!({
            "clean": status.is_clean(),
            "entries": status.entries.len(),
            "conflicts": status.has_conflicts(),
        })))
    }
}

// ---- git_diff ----------------------------------------------------------

/// Diff of the working tree, the index or against a revision.
#[derive(Debug)]
pub struct GitDiff {
    meta: ToolMeta,
    cfg: GitToolConfig,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiffArgs {
    staged: Option<bool>,
    rev: Option<String>,
    path: Option<String>,
    max_bytes: Option<usize>,
}

impl GitDiff {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new(cfg: GitToolConfig) -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "git_diff",
            ToolCategory::Git,
            "Show a unified diff: unstaged changes by default, staged changes with \
             `staged`, or the working tree against a revision with `rev`. Optionally \
             restrict to one `path`.",
            object_schema(
                json!({
                    "staged": {"type": "boolean"},
                    "rev": {"type": "string", "maxLength": 256},
                    "path": {"type": "string", "maxLength": 4096},
                    "max_bytes": {"type": "integer", "minimum": 1024, "maximum": 524_288}
                }),
                &[],
            ),
        )?
        .permissions([PermissionCategory::FilesystemRead])
        .side_effect(SideEffectClass::PureReadOnly)
        .replay(ReplayPolicy::ReplayRecordedResult);
        Ok(Self { meta, cfg })
    }
}

#[async_trait]
impl Tool for GitDiff {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: DiffArgs = parse_args(args)?;
        path_permission(
            env,
            PermissionCategory::FilesystemRead,
            a.path.as_deref().unwrap_or("."),
        )
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: DiffArgs = parse_args(&args)?;
        if a.staged == Some(true) && a.rev.is_some() {
            return Err(ToolError::invalid(
                "`staged` and `rev` are mutually exclusive",
            ));
        }
        let repo = open_repo(ctx, &self.cfg).await?;
        let target = match (a.staged.unwrap_or(false), a.rev) {
            (true, _) => DiffTarget::Staged,
            (false, Some(rev)) => DiffTarget::AgainstRev(rev),
            (false, None) => DiffTarget::Unstaged,
        };
        let mut req = DiffRequest::new(target);
        req.max_bytes = a.max_bytes.unwrap_or(64 * 1024).min(512 * 1024);
        if let Some(p) = a.path {
            req.paths.push(ctx.resolve_path(&p)?);
        }
        let diff = repo.diff(&req).await?;
        let mut out = String::new();
        for s in &diff.stats {
            match (s.additions, s.deletions) {
                (Some(add), Some(del)) => {
                    out.push_str(&format!("{} | +{add} -{del}\n", s.path.display()));
                }
                _ => out.push_str(&format!("{} | binary\n", s.path.display())),
            }
        }
        if diff.text.is_empty() {
            out.push_str("(no changes)\n");
        } else {
            out.push('\n');
            out.push_str(&diff.text);
        }
        if diff.truncated {
            out.push_str("\n[diff truncated]\n");
        }
        Ok(ToolOutput::text(out)
            .with_data(json!({
                "files": diff.stats.len(),
                "additions": diff.total_additions(),
                "deletions": diff.total_deletions(),
            }))
            .truncated(diff.truncated))
    }
}

// ---- git_log -----------------------------------------------------------

/// Commit history.
#[derive(Debug)]
pub struct GitLog {
    meta: ToolMeta,
    cfg: GitToolConfig,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogArgs {
    rev: Option<String>,
    path: Option<String>,
    max_count: Option<usize>,
}

impl GitLog {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new(cfg: GitToolConfig) -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "git_log",
            ToolCategory::Git,
            "Show recent commits (newest first): id, subject, author and date. \
             Optionally from a revision or limited to a path.",
            object_schema(
                json!({
                    "rev": {"type": "string", "maxLength": 256},
                    "path": {"type": "string", "maxLength": 4096},
                    "max_count": {"type": "integer", "minimum": 1, "maximum": 100}
                }),
                &[],
            ),
        )?
        .permissions([PermissionCategory::FilesystemRead])
        .side_effect(SideEffectClass::PureReadOnly)
        .replay(ReplayPolicy::ReplayRecordedResult);
        Ok(Self { meta, cfg })
    }
}

#[async_trait]
impl Tool for GitLog {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: LogArgs = parse_args(args)?;
        path_permission(
            env,
            PermissionCategory::FilesystemRead,
            a.path.as_deref().unwrap_or("."),
        )
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: LogArgs = parse_args(&args)?;
        let repo = open_repo(ctx, &self.cfg).await?;
        let mut req = LogRequest {
            max_count: a.max_count.unwrap_or(20).min(100),
            ..LogRequest::default()
        };
        if let Some(rev) = a.rev {
            req.rev = rev;
        }
        if let Some(p) = a.path {
            req.paths.push(ctx.resolve_path(&p)?);
        }
        let commits = repo.log(&req).await?;
        let mut out = String::new();
        for c in &commits {
            let when = chrono::DateTime::from_timestamp(c.author.time, 0)
                .map_or_else(String::new, |t| t.format("%Y-%m-%d").to_string());
            out.push_str(&format!(
                "{} {} ({}, {when})\n",
                c.id.chars().take(10).collect::<String>(),
                c.subject,
                c.author.name
            ));
        }
        if commits.is_empty() {
            out.push_str("(no commits)\n");
        }
        Ok(ToolOutput::text(out).with_data(json!({"commits": commits.len()})))
    }
}

// ---- git_commit --------------------------------------------------------

/// Create a commit.
#[derive(Debug)]
pub struct GitCommit {
    meta: ToolMeta,
    cfg: GitToolConfig,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CommitArgs {
    message: String,
    paths: Option<Vec<String>>,
    all: Option<bool>,
}

impl GitCommit {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new(cfg: GitToolConfig) -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "git_commit",
            ToolCategory::Git,
            "Create a git commit. Commits the already staged changes by default; pass \
             `paths` to stage and commit only those files, or `all` to stage everything. \
             Repository hooks do not run. This tool cannot rewrite history or discard changes.",
            object_schema(
                json!({
                    "message": {"type": "string", "minLength": 1, "maxLength": 65536},
                    "paths": {"type": "array", "items": {"type": "string", "maxLength": 4096}, "minItems": 1, "maxItems": 1000},
                    "all": {"type": "boolean"}
                }),
                &["message"],
            ),
        )?
        .permissions([PermissionCategory::GitMutation])
        .side_effect(SideEffectClass::SideEffecting)
        .replay(ReplayPolicy::NeverReexecute);
        Ok(Self { meta, cfg })
    }
}

#[async_trait]
impl Tool for GitCommit {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: CommitArgs = parse_args(args)?;
        let first_line = a
            .message
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(120)
            .collect::<String>();
        let root = env.resolve_path(".")?;
        Ok(ToolPermission::new(
            PermissionCategory::GitMutation,
            Target::Path(root.to_string_lossy().into_owned()),
        )
        .describe(format!("git commit: {first_line}")))
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: CommitArgs = parse_args(&args)?;
        if a.paths.is_some() && a.all == Some(true) {
            return Err(ToolError::invalid(
                "`paths` and `all` are mutually exclusive",
            ));
        }
        let scope = match (a.paths, a.all.unwrap_or(false)) {
            (Some(paths), _) => CommitScope::Paths(
                paths
                    .iter()
                    .map(|p| ctx.resolve_path(p))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            (None, true) => CommitScope::All,
            (None, false) => CommitScope::Staged,
        };
        let repo = open_repo(ctx, &self.cfg).await?;
        let info = repo
            .commit(&CommitRequest {
                message: a.message,
                scope,
                author: None,
                no_verify: false,
            })
            .await?;
        Ok(ToolOutput::text(format!(
            "committed {} {}",
            info.id.chars().take(10).collect::<String>(),
            info.subject
        ))
        .with_data(json!({"commit": info.id})))
    }
}
