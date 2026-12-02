//! Search tools: `fs_glob` and `fs_grep`.
//!
//! Both walk the workspace through the executor's `list_files` and read files
//! through `read_file`; neither shells out. Every dimension is bounded: files
//! walked, files read, bytes read, results returned, line length, regex size.

use async_trait::async_trait;
use craft_domain::entities::{PermissionCategory, ReplayPolicy, SideEffectClass, ToolCategory};
use craft_domain::errors::ValidationError;
use craft_execution::{DirEntryInfo, FileKind, ListOptions};
use globset::{GlobBuilder, GlobMatcher};
use regex::RegexBuilder;
use serde::Deserialize;
use serde_json::{Value, json};

use super::support::{display_rel, looks_binary, object_schema, path_permission};
use crate::error::ToolError;
use crate::tool::{
    PermissionEnv, Tool, ToolExecContext, ToolMeta, ToolOutput, ToolPermission, parse_args,
};

/// Entries a walk may visit.
const WALK_LIMIT: usize = 50_000;
/// Files `fs_grep` may read per call.
const MAX_FILES_READ: usize = 5_000;
/// Bytes `fs_grep` may read per call.
const MAX_BYTES_READ: u64 = 64 * 1024 * 1024;
/// Longest matched line shown.
const MAX_LINE_CHARS: usize = 400;
/// Compiled regex size limit (bytes).
const REGEX_SIZE_LIMIT: usize = 1 << 20;
/// Longest accepted pattern.
const MAX_PATTERN_LEN: usize = 1024;

fn in_git_dir(path: &str) -> bool {
    path.split('/').any(|c| c == ".git")
}

fn compile_glob(pattern: &str) -> Result<GlobMatcher, ToolError> {
    if pattern.len() > MAX_PATTERN_LEN {
        return Err(ToolError::invalid("glob pattern is too long"));
    }
    if pattern.split('/').any(|c| c == "..") {
        return Err(ToolError::invalid("glob patterns must not contain `..`"));
    }
    // A pattern without a separator matches at any depth, like `*.rs` in a
    // gitignore: the common intent.
    let effective = if pattern.contains('/') {
        pattern.to_owned()
    } else {
        format!("**/{pattern}")
    };
    GlobBuilder::new(&effective)
        .literal_separator(true)
        .build()
        .map(|g| g.compile_matcher())
        .map_err(|e| ToolError::invalid(format!("invalid glob pattern: {e}")))
}

async fn walk(
    ctx: &ToolExecContext,
    dir: &std::path::Path,
    label: &str,
) -> Result<(Vec<DirEntryInfo>, bool), ToolError> {
    let listing = ctx
        .files()?
        .list_files(
            dir,
            ListOptions {
                recursive: true,
                max_entries: WALK_LIMIT,
            },
            &ctx.exec_ctx(label),
        )
        .await?;
    Ok((listing.entries, listing.truncated))
}

// ---- fs_glob -----------------------------------------------------------

/// Find files by glob pattern.
#[derive(Debug)]
pub struct FsGlob {
    meta: ToolMeta,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobArgs {
    pattern: String,
    path: Option<String>,
}

impl FsGlob {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new() -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "fs_glob",
            ToolCategory::Search,
            "Find files whose path matches a glob pattern (for example `**/*.rs` or \
             `src/*.toml`). A pattern without `/` matches at any depth. Returns paths \
             relative to the searched directory, sorted.",
            object_schema(
                json!({
                    "pattern": {"type": "string", "minLength": 1, "maxLength": MAX_PATTERN_LEN},
                    "path": {"type": "string", "maxLength": 4096, "description": "Directory to search (default: workspace root)."}
                }),
                &["pattern"],
            ),
        )?
        .permissions([PermissionCategory::FilesystemRead])
        .side_effect(SideEffectClass::PureReadOnly)
        .replay(ReplayPolicy::ReplayRecordedResult);
        Ok(Self { meta })
    }
}

#[async_trait]
impl Tool for FsGlob {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: GlobArgs = parse_args(args)?;
        path_permission(
            env,
            PermissionCategory::FilesystemRead,
            a.path.as_deref().unwrap_or("."),
        )
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: GlobArgs = parse_args(&args)?;
        let matcher = compile_glob(&a.pattern)?;
        let dir = ctx.resolve_path(a.path.as_deref().unwrap_or("."))?;
        let (entries, walk_truncated) = walk(ctx, &dir, "fs_glob").await?;
        let mut matches: Vec<&str> = entries
            .iter()
            .filter(|e| e.kind == FileKind::File && !in_git_dir(&e.path))
            .filter(|e| matcher.is_match(&e.path))
            .map(|e| e.path.as_str())
            .collect();
        matches.sort_unstable();
        let total = matches.len();
        let cap = ctx.limits.max_results;
        let truncated = total > cap || walk_truncated;
        matches.truncate(cap);
        let mut out = matches.join("\n");
        if matches.is_empty() {
            out.push_str("(no matches)");
        }
        if truncated {
            out.push_str(&format!(
                "\n[results truncated: {total} matches{}]",
                if walk_truncated {
                    "; the directory walk was also cut short"
                } else {
                    ""
                }
            ));
        }
        Ok(ToolOutput::text(out)
            .with_data(json!({"matches": total}))
            .truncated(truncated))
    }
}

// ---- fs_grep -----------------------------------------------------------

/// Search file contents with a regular expression.
#[derive(Debug)]
pub struct FsGrep {
    meta: ToolMeta,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GrepArgs {
    pattern: String,
    path: Option<String>,
    glob: Option<String>,
    case_insensitive: Option<bool>,
    fixed_string: Option<bool>,
    max_results: Option<usize>,
}

impl FsGrep {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new() -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "fs_grep",
            ToolCategory::Search,
            "Search file contents for a regular expression (Rust regex syntax, linear \
             time). Returns `path:line: text` for each match. Binary and very large \
             files are skipped. Narrow with `glob` and `path`.",
            object_schema(
                json!({
                    "pattern": {"type": "string", "minLength": 1, "maxLength": MAX_PATTERN_LEN},
                    "path": {"type": "string", "maxLength": 4096, "description": "Directory or file to search (default: workspace root)."},
                    "glob": {"type": "string", "maxLength": MAX_PATTERN_LEN, "description": "Only search files whose path matches this glob."},
                    "case_insensitive": {"type": "boolean"},
                    "fixed_string": {"type": "boolean", "description": "Treat the pattern as literal text."},
                    "max_results": {"type": "integer", "minimum": 1, "maximum": 5000}
                }),
                &["pattern"],
            ),
        )?
        .permissions([PermissionCategory::FilesystemRead])
        .side_effect(SideEffectClass::PureReadOnly)
        .replay(ReplayPolicy::ReplayRecordedResult);
        Ok(Self { meta })
    }
}

#[async_trait]
impl Tool for FsGrep {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: GrepArgs = parse_args(args)?;
        path_permission(
            env,
            PermissionCategory::FilesystemRead,
            a.path.as_deref().unwrap_or("."),
        )
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: GrepArgs = parse_args(&args)?;
        if a.pattern.len() > MAX_PATTERN_LEN {
            return Err(ToolError::invalid("pattern is too long"));
        }
        let source = if a.fixed_string.unwrap_or(false) {
            regex::escape(&a.pattern)
        } else {
            a.pattern.clone()
        };
        let re = RegexBuilder::new(&source)
            .case_insensitive(a.case_insensitive.unwrap_or(false))
            .size_limit(REGEX_SIZE_LIMIT)
            .dfa_size_limit(REGEX_SIZE_LIMIT)
            .build()
            .map_err(|e| ToolError::invalid(format!("invalid regular expression: {e}")))?;
        let glob = a.glob.as_deref().map(compile_glob).transpose()?;
        let root = ctx.resolve_path(a.path.as_deref().unwrap_or("."))?;
        let cap = a
            .max_results
            .unwrap_or(ctx.limits.max_results)
            .min(ctx.limits.max_results);

        // The path may be a single file or a directory.
        let stat = ctx.files()?.stat(&root, &ctx.exec_ctx("fs_grep")).await?;
        let (base, files): (std::path::PathBuf, Vec<DirEntryInfo>) = if stat.kind == FileKind::File
        {
            let parent = root
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_default();
            let name = root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            (
                parent,
                vec![DirEntryInfo {
                    path: name,
                    kind: FileKind::File,
                    size: stat.size,
                }],
            )
        } else {
            let (entries, _) = walk(ctx, &root, "fs_grep").await?;
            (root.clone(), entries)
        };

        let mut results = Vec::new();
        let mut files_read = 0usize;
        let mut bytes_read = 0u64;
        let mut truncated = false;
        let mut skipped = 0usize;
        'files: for f in files
            .iter()
            .filter(|f| f.kind == FileKind::File && !in_git_dir(&f.path))
        {
            if glob.as_ref().is_some_and(|g| !g.is_match(&f.path)) {
                continue;
            }
            if f.size > ctx.limits.max_read_bytes {
                skipped += 1;
                continue;
            }
            if ctx.cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            if files_read >= MAX_FILES_READ || bytes_read >= MAX_BYTES_READ {
                truncated = true;
                break;
            }
            let full = base.join(&f.path);
            let Ok(bytes) = ctx
                .files()?
                .read_file(
                    &full,
                    Some(ctx.limits.max_read_bytes),
                    &ctx.exec_ctx("fs_grep"),
                )
                .await
            else {
                skipped += 1;
                continue;
            };
            files_read += 1;
            bytes_read += bytes.len() as u64;
            if looks_binary(&bytes) {
                skipped += 1;
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            for (idx, line) in text.lines().enumerate() {
                if re.is_match(line) {
                    if results.len() >= cap {
                        truncated = true;
                        break 'files;
                    }
                    let shown: String = line.chars().take(MAX_LINE_CHARS).collect();
                    results.push(format!(
                        "{}:{}: {}",
                        display_rel(&ctx.workspace_root, &full),
                        idx + 1,
                        shown
                    ));
                }
            }
        }
        let mut out = results.join("\n");
        if results.is_empty() {
            out.push_str("(no matches)");
        }
        if truncated {
            out.push_str(&format!(
                "\n[results truncated at {cap} matches or the search budget]"
            ));
        }
        if skipped > 0 {
            out.push_str(&format!(
                "\n[{skipped} binary, unreadable or oversized files skipped]"
            ));
        }
        Ok(ToolOutput::text(out)
            .with_data(json!({"matches": results.len(), "files_read": files_read}))
            .truncated(truncated))
    }
}
