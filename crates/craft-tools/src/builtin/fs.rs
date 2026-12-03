//! File tools: `fs_read`, `fs_write`, `fs_edit`, `fs_list`.
//!
//! All file access goes through the workspace's [`FileSystem`](craft_execution::FileSystem):
//! the executor's path policy (workspace roots, symlink resolution, sensitive
//! paths) is the boundary, not these tools. They only normalise paths
//! lexically and bound sizes.

use std::path::Path;

use async_trait::async_trait;
use craft_application::ports::FileEffect;
use craft_domain::entities::{PermissionCategory, ReplayPolicy, SideEffectClass, ToolCategory};
use craft_domain::errors::ValidationError;
use craft_execution::{FileKind, ListOptions, WriteOptions};
use serde::Deserialize;
use serde_json::{Value, json};

use super::support::{display_rel, looks_binary, object_schema, path_permission};
use crate::error::ToolError;
use crate::tool::{
    PermissionEnv, Tool, ToolExecContext, ToolMeta, ToolOutput, ToolPermission, parse_args,
    single_path_effect,
};

/// Default number of lines `fs_read` returns.
const DEFAULT_READ_LINES: u64 = 2000;
/// Largest number of lines `fs_read` returns per call.
const MAX_READ_LINES: u64 = 10_000;
/// Longest unified diff preview `fs_edit` returns.
const MAX_DIFF_PREVIEW: usize = 16 * 1024;

// ---- fs_read -----------------------------------------------------------

/// Read a text file, optionally a line range.
#[derive(Debug)]
pub struct FsRead {
    meta: ToolMeta,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    path: String,
    offset: Option<u64>,
    limit: Option<u64>,
}

impl FsRead {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id; the signature reflects id validation.
    pub fn new() -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "fs_read",
            ToolCategory::Filesystem,
            "Read a text file from the workspace. Returns the content; use `offset` \
             (1-based line) and `limit` (lines) to read part of a large file. Binary \
             files are reported, not returned.",
            object_schema(
                json!({
                    "path": {"type": "string", "minLength": 1, "maxLength": 4096,
                             "description": "Path relative to the workspace root, or absolute inside it."},
                    "offset": {"type": "integer", "minimum": 1, "description": "First line to return (1-based)."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": MAX_READ_LINES,
                              "description": "Maximum number of lines to return."}
                }),
                &["path"],
            ),
        )?
        .permissions([PermissionCategory::FilesystemRead])
        .side_effect(SideEffectClass::PureReadOnly)
        .replay(ReplayPolicy::ReplayRecordedResult);
        Ok(Self { meta })
    }
}

#[async_trait]
impl Tool for FsRead {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: ReadArgs = parse_args(args)?;
        path_permission(env, PermissionCategory::FilesystemRead, &a.path)
    }

    fn touched_paths(&self, args: &Value, workspace_root: &Path) -> Vec<std::path::PathBuf> {
        parse_args::<ReadArgs>(args)
            .ok()
            .and_then(|a| crate::tool::resolve_in_workspace(workspace_root, &a.path).ok())
            .into_iter()
            .collect()
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: ReadArgs = parse_args(&args)?;
        let path = ctx.resolve_path(&a.path)?;
        let bytes = ctx
            .files()?
            .read_file(
                &path,
                Some(ctx.limits.max_read_bytes),
                &ctx.exec_ctx("fs_read"),
            )
            .await?;
        if looks_binary(&bytes) {
            return Ok(ToolOutput::text(format!(
                "binary file ({} bytes); content not shown",
                bytes.len()
            ))
            .with_data(json!({"binary": true, "size_bytes": bytes.len()})));
        }
        let text = String::from_utf8_lossy(&bytes);
        let offset = a.offset.unwrap_or(1).max(1);
        let limit = a.limit.unwrap_or(DEFAULT_READ_LINES).min(MAX_READ_LINES);
        let total = text.split_inclusive('\n').count() as u64;
        let skip = usize::try_from(offset - 1).unwrap_or(usize::MAX);
        let take = usize::try_from(limit).unwrap_or(usize::MAX);
        let mut out = String::new();
        let mut returned = 0u64;
        for line in text.split_inclusive('\n').skip(skip).take(take) {
            out.push_str(line);
            returned += 1;
        }
        let end = offset - 1 + returned;
        let partial = offset > 1 || end < total;
        if partial {
            if !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            }
            if returned == 0 {
                out.push_str(&format!(
                    "[no lines at offset {offset}; the file has {total} lines]"
                ));
            } else {
                out.push_str(&format!("[showing lines {offset}-{end} of {total}]"));
            }
        }
        Ok(ToolOutput::text(out)
            .with_data(json!({"total_lines": total, "offset": offset, "returned_lines": returned}))
            .truncated(end < total))
    }
}

// ---- fs_write ----------------------------------------------------------

/// Create or overwrite a file atomically.
#[derive(Debug)]
pub struct FsWrite {
    meta: ToolMeta,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArgs {
    path: String,
    content: String,
    create_dirs: Option<bool>,
    overwrite: Option<bool>,
}

impl FsWrite {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new() -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "fs_write",
            ToolCategory::Filesystem,
            "Create a file or replace its whole content (atomically). Paths outside \
             the workspace are refused. Prefer `fs_edit` for small changes to an \
             existing file.",
            object_schema(
                json!({
                    "path": {"type": "string", "minLength": 1, "maxLength": 4096},
                    "content": {"type": "string", "description": "The complete new content."},
                    "create_dirs": {"type": "boolean", "description": "Create missing parent directories (default true)."},
                    "overwrite": {"type": "boolean", "description": "Replace an existing file (default true)."}
                }),
                &["path", "content"],
            ),
        )?
        .permissions([PermissionCategory::FilesystemWrite])
        .side_effect(SideEffectClass::SideEffecting)
        .replay(ReplayPolicy::ReexecuteWithApproval);
        Ok(Self { meta })
    }
}

#[async_trait]
impl Tool for FsWrite {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: WriteArgs = parse_args(args)?;
        path_permission(env, PermissionCategory::FilesystemWrite, &a.path)
    }

    fn file_effect(&self, args: &Value, workspace_root: &Path) -> Option<FileEffect> {
        let a: WriteArgs = parse_args(args).ok()?;
        single_path_effect(workspace_root, &a.path)
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: WriteArgs = parse_args(&args)?;
        if a.content.len() > ctx.limits.max_write_bytes {
            return Err(ToolError::invalid(format!(
                "content is {} bytes; the limit is {}",
                a.content.len(),
                ctx.limits.max_write_bytes
            )));
        }
        let path = ctx.resolve_path(&a.path)?;
        let outcome = ctx
            .files()?
            .write_file(
                &path,
                a.content.as_bytes(),
                WriteOptions {
                    create_parents: a.create_dirs.unwrap_or(true),
                    overwrite: a.overwrite.unwrap_or(true),
                },
                &ctx.exec_ctx("fs_write"),
            )
            .await?;
        let shown = display_rel(&ctx.workspace_root, &path);
        Ok(ToolOutput::text(format!(
            "{} {shown} ({} bytes)",
            if outcome.created {
                "created"
            } else {
                "overwrote"
            },
            outcome.bytes_written
        ))
        .with_data(json!({"created": outcome.created, "bytes_written": outcome.bytes_written})))
    }
}

// ---- fs_edit -----------------------------------------------------------

/// Exact-string replacement with a uniqueness check.
#[derive(Debug)]
pub struct FsEdit {
    meta: ToolMeta,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArgs {
    path: String,
    old_string: String,
    new_string: String,
    replace_all: Option<bool>,
}

impl FsEdit {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new() -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "fs_edit",
            ToolCategory::Filesystem,
            "Replace an exact string in an existing text file. `old_string` must match \
             exactly once (include enough context to make it unique) unless \
             `replace_all` is true. Returns a unified diff of the change.",
            object_schema(
                json!({
                    "path": {"type": "string", "minLength": 1, "maxLength": 4096},
                    "old_string": {"type": "string", "minLength": 1, "description": "Exact text to replace."},
                    "new_string": {"type": "string", "description": "Replacement text."},
                    "replace_all": {"type": "boolean", "description": "Replace every occurrence (default false)."}
                }),
                &["path", "old_string", "new_string"],
            ),
        )?
        .permissions([PermissionCategory::FilesystemWrite])
        .side_effect(SideEffectClass::SideEffecting)
        // Not idempotent for `replace_all` with overlapping text: never replay.
        .replay(ReplayPolicy::NeverReexecute);
        Ok(Self { meta })
    }
}

#[async_trait]
impl Tool for FsEdit {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: EditArgs = parse_args(args)?;
        path_permission(env, PermissionCategory::FilesystemWrite, &a.path)
    }

    fn file_effect(&self, args: &Value, workspace_root: &Path) -> Option<FileEffect> {
        let a: EditArgs = parse_args(args).ok()?;
        single_path_effect(workspace_root, &a.path)
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: EditArgs = parse_args(&args)?;
        if a.old_string.is_empty() {
            return Err(ToolError::invalid("old_string must not be empty"));
        }
        if a.old_string == a.new_string {
            return Err(ToolError::invalid(
                "old_string and new_string are identical; nothing to change",
            ));
        }
        let path = ctx.resolve_path(&a.path)?;
        let files = ctx.files()?;
        let ex = ctx.exec_ctx("fs_edit");
        let bytes = files
            .read_file(&path, Some(ctx.limits.max_read_bytes), &ex)
            .await?;
        let before = String::from_utf8(bytes).map_err(|_| {
            ToolError::invalid("the file is not valid UTF-8 text; refusing to edit")
        })?;
        let count = before.matches(a.old_string.as_str()).count();
        if count == 0 {
            return Err(ToolError::failed(
                "fs_edit.not_found",
                "old_string was not found in the file (it must match exactly, including whitespace)",
            ));
        }
        let replace_all = a.replace_all.unwrap_or(false);
        if count > 1 && !replace_all {
            return Err(ToolError::failed(
                "fs_edit.ambiguous",
                format!(
                    "old_string matches {count} places; add surrounding context to make it \
                     unique or set replace_all"
                ),
            ));
        }
        let after = if replace_all {
            before.replace(a.old_string.as_str(), &a.new_string)
        } else {
            before.replacen(a.old_string.as_str(), &a.new_string, 1)
        };
        if after.len() > ctx.limits.max_write_bytes {
            return Err(ToolError::invalid(
                "the edited file would exceed the size limit",
            ));
        }
        // Read-modify-write is not atomic against other writers: a concurrent
        // change between the read and the write is overwritten. Tools of one
        // session run under the session's single writer lease.
        files
            .write_file(
                &path,
                after.as_bytes(),
                WriteOptions {
                    create_parents: false,
                    overwrite: true,
                },
                &ex,
            )
            .await?;
        let shown = display_rel(&ctx.workspace_root, &path);
        let diff = similar::TextDiff::from_lines(&before, &after)
            .unified_diff()
            .context_radius(3)
            .header(&format!("a/{shown}"), &format!("b/{shown}"))
            .to_string();
        let preview = crate::runtime::truncate_utf8(&diff, MAX_DIFF_PREVIEW);
        let replaced = if replace_all { count } else { 1 };
        Ok(ToolOutput::text(format!(
            "edited {shown}: replaced {replaced} occurrence(s)\n{preview}"
        ))
        .with_data(json!({"replacements": replaced})))
    }
}

// ---- fs_list -----------------------------------------------------------

/// List a directory.
#[derive(Debug)]
pub struct FsList {
    meta: ToolMeta,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    path: Option<String>,
    recursive: Option<bool>,
    max_entries: Option<usize>,
}

impl FsList {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new() -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "fs_list",
            ToolCategory::Filesystem,
            "List the entries of a directory in the workspace (default: the workspace \
             root). Symbolic links are listed, never followed. The `.git` directory is hidden.",
            object_schema(
                json!({
                    "path": {"type": "string", "maxLength": 4096},
                    "recursive": {"type": "boolean"},
                    "max_entries": {"type": "integer", "minimum": 1, "maximum": 10000}
                }),
                &[],
            ),
        )?
        .permissions([PermissionCategory::FilesystemRead])
        .side_effect(SideEffectClass::PureReadOnly)
        .replay(ReplayPolicy::ReplayRecordedResult);
        Ok(Self { meta })
    }
}

#[async_trait]
impl Tool for FsList {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: ListArgs = parse_args(args)?;
        path_permission(
            env,
            PermissionCategory::FilesystemRead,
            a.path.as_deref().unwrap_or("."),
        )
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: ListArgs = parse_args(&args)?;
        let path = ctx.resolve_path(a.path.as_deref().unwrap_or("."))?;
        let max = a
            .max_entries
            .unwrap_or(ctx.limits.max_results)
            .min(ctx.limits.max_results);
        let listing = ctx
            .files()?
            .list_files(
                &path,
                ListOptions {
                    recursive: a.recursive.unwrap_or(false),
                    max_entries: max,
                },
                &ctx.exec_ctx("fs_list"),
            )
            .await?;
        let mut out = String::new();
        let mut shown = 0usize;
        for e in &listing.entries {
            if e.path.split('/').any(|c| c == ".git") {
                continue;
            }
            shown += 1;
            match e.kind {
                FileKind::Directory => out.push_str(&format!("d {}/\n", e.path)),
                FileKind::File => out.push_str(&format!("f {} ({} bytes)\n", e.path, e.size)),
                FileKind::Symlink => out.push_str(&format!("l {}\n", e.path)),
                FileKind::Other => out.push_str(&format!("? {}\n", e.path)),
            }
        }
        if listing.truncated {
            out.push_str(&format!("[listing truncated at {max} entries]\n"));
        }
        if shown == 0 && !listing.truncated {
            out.push_str("(empty)\n");
        }
        Ok(ToolOutput::text(out)
            .with_data(json!({"entries": shown}))
            .truncated(listing.truncated))
    }
}
