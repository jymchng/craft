//! [`WorkspaceInspector`]: read-only views of a workspace's files and git
//! state, and [`WorkspaceViewService`] (`workspace.list_files`,
//! `workspace.status`, `workspace.diff`).
//!
//! The control plane never touches the file system. The daemon implements the
//! port over the workspace's **executor** (and its path policy) and runs git
//! through the executor-backed runner, so:
//!
//! * a path outside the workspace root is never read;
//! * sensitive paths (the executor policy's list: `.env`, private keys, ...)
//!   are never listed, shown in a status or diffed;
//! * diff text is redacted with the daemon's secret redactor.
//!
//! Authorization is **session observer**: the caller sees the workspace of a
//! session it can see. Filtering, sorting and pagination happen here, so every
//! adapter behaves the same.

use std::sync::Arc;

use async_trait::async_trait;
use craft_domain::authz::Operation;
use craft_domain::entities::Workspace;
use craft_domain::ids::SessionId;

use super::context::ServiceContext;
use super::error::{ServiceError, ServiceResult};
use super::principal::Principal;
use crate::ports::{PortError, PortResult};

/// Most entries an adapter returns per scan.
pub const MAX_SCAN_ENTRIES: usize = 50_000;
/// Default and maximum page sizes of `list_files`.
pub const DEFAULT_LIST_LIMIT: usize = 200;
/// See [`DEFAULT_LIST_LIMIT`].
pub const MAX_LIST_LIMIT: usize = 1_000;
/// Default per-file diff text cap.
pub const DEFAULT_DIFF_FILE_BYTES: usize = 64 * 1024;
/// Maximum per-file diff text cap.
pub const MAX_DIFF_FILE_BYTES: usize = 256 * 1024;
/// Total diff text returned by one `diff` call.
pub const MAX_DIFF_TOTAL_BYTES: usize = 2 * 1024 * 1024;

/// Kind of a listed entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryKind {
    /// Regular file.
    File,
    /// Directory.
    Directory,
    /// Symbolic link (never followed).
    Symlink,
}

/// One listed entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// `/`-separated path relative to the workspace root.
    pub path: String,
    /// Kind.
    pub kind: EntryKind,
    /// Size in bytes, when known.
    pub size: Option<u64>,
}

/// How a scan was produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanSource {
    /// `git ls-files` (tracked + untracked, ignore rules applied).
    Git,
    /// A bounded directory walk.
    Walk,
}

/// What an adapter found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileScan {
    /// Files and symlinks (directories are derived by the service).
    pub entries: Vec<FileEntry>,
    /// How the entries were produced.
    pub source: ScanSource,
    /// The scan stopped at its limit.
    pub truncated: bool,
}

/// Inputs of a scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanRequest {
    /// Only entries under this directory prefix are needed (a hint: adapters
    /// may return more, the service filters).
    pub prefix: Option<String>,
    /// Stop after this many entries.
    pub max_entries: usize,
}

/// How a file differs from `HEAD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChangeKind {
    /// New, staged.
    Added,
    /// Content changed.
    Modified,
    /// Removed.
    Deleted,
    /// Moved.
    Renamed,
    /// Copied.
    Copied,
    /// Type changed.
    TypeChanged,
    /// Untracked, not ignored.
    Untracked,
    /// Merge conflict.
    Conflicted,
}

/// One changed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStatus {
    /// Path relative to the workspace root.
    pub path: String,
    /// Previous path (renames, copies).
    pub original_path: Option<String>,
    /// Overall change.
    pub change: ChangeKind,
    /// Staged in the index.
    pub staged: bool,
    /// Working tree differs from the index.
    pub unstaged: bool,
}

/// Git state of a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusView {
    /// Branch (absent when detached).
    pub branch: Option<String>,
    /// `HEAD` commit (absent when unborn).
    pub head: Option<String>,
    /// Upstream branch.
    pub upstream: Option<String>,
    /// Ahead of upstream.
    pub ahead: Option<u32>,
    /// Behind upstream.
    pub behind: Option<u32>,
    /// Changed files.
    pub files: Vec<FileStatus>,
}

/// Inputs of a diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffQuery {
    /// Restrict to these workspace-relative paths (empty = all).
    pub paths: Vec<String>,
    /// Include untracked files as additions.
    pub include_untracked: bool,
    /// Per-file text cap in bytes.
    pub max_bytes_per_file: usize,
    /// Total text cap in bytes.
    pub max_total_bytes: usize,
}

/// One file of a diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// Path relative to the workspace root.
    pub path: String,
    /// Previous path (renames).
    pub original_path: Option<String>,
    /// Change.
    pub change: ChangeKind,
    /// Added lines (`None` for binary).
    pub additions: Option<u64>,
    /// Deleted lines (`None` for binary).
    pub deletions: Option<u64>,
    /// Binary content.
    pub binary: bool,
    /// Unified diff text (redacted), when within budget.
    pub diff: Option<String>,
    /// Text was cut or omitted.
    pub truncated: bool,
}

/// A diff of the working tree against `HEAD`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffView {
    /// Commit id compared against, or `empty` on an unborn branch.
    pub base: String,
    /// Changed files.
    pub files: Vec<FileDiff>,
    /// Some text was cut or omitted.
    pub truncated: bool,
}

/// Read-only workspace inspection (implemented by the daemon over the
/// workspace's executor).
///
/// Errors: [`PortError::Unsupported`] for git views of a workspace that is not
/// a git repository (or whose executor cannot run commands).
#[async_trait]
pub trait WorkspaceInspector: Send + Sync {
    /// Files of the workspace, policy-filtered, ignore rules applied when it
    /// is a git repository.
    async fn list_files(
        &self,
        workspace: &Workspace,
        request: &ScanRequest,
    ) -> PortResult<FileScan>;

    /// Git status of the workspace.
    async fn status(&self, workspace: &Workspace) -> PortResult<StatusView>;

    /// Working tree (staged + unstaged, optionally untracked) against `HEAD`.
    async fn diff(&self, workspace: &Workspace, query: &DiffQuery) -> PortResult<DiffView>;

    /// Read one workspace path for a `turn.start` file reference: a file's
    /// text (redacted) or a directory's entries, through the same path policy
    /// as the listings (root confinement, symlink checks, sensitive paths).
    ///
    /// Errors: [`PortError::NotFound`] when the path does not exist,
    /// [`PortError::Constraint`] when the policy refuses it (sensitive,
    /// outside the root, not a regular file or directory). The default
    /// implementation answers [`PortError::Unsupported`].
    async fn read_reference(
        &self,
        workspace: &Workspace,
        query: &ReferenceQuery,
    ) -> PortResult<ReferenceRead> {
        let _ = (workspace, query);
        Err(not_wired())
    }
}

/// Inputs of [`WorkspaceInspector::read_reference`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceQuery {
    /// Validated, `/`-separated path relative to the workspace root.
    pub path: String,
    /// Largest file read; a bigger file is reported as
    /// [`ReferenceRead::TooLarge`].
    pub max_file_bytes: u64,
    /// Most directory entries returned.
    pub max_entries: usize,
}

/// What [`WorkspaceInspector::read_reference`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReferenceRead {
    /// A regular file.
    File {
        /// Its text (lossy UTF-8, secrets redacted); empty when `binary`.
        text: String,
        /// Size in bytes.
        size: u64,
        /// The file holds NUL bytes: no text.
        binary: bool,
    },
    /// A regular file above `max_file_bytes` (not read).
    TooLarge {
        /// Size in bytes.
        size: u64,
    },
    /// A directory.
    Directory {
        /// Direct entries (names relative to the directory, sorted),
        /// sensitive ones removed.
        entries: Vec<FileEntry>,
        /// More entries exist than `max_entries`.
        truncated: bool,
    },
}

/// The inspector when nothing is wired: every call is `unsupported`.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoWorkspaceInspector;

fn not_wired() -> PortError {
    PortError::Unsupported("no workspace inspector is attached to this server".to_owned())
}

#[async_trait]
impl WorkspaceInspector for NoWorkspaceInspector {
    async fn list_files(&self, _: &Workspace, _: &ScanRequest) -> PortResult<FileScan> {
        Err(not_wired())
    }
    async fn status(&self, _: &Workspace) -> PortResult<StatusView> {
        Err(not_wired())
    }
    async fn diff(&self, _: &Workspace, _: &DiffQuery) -> PortResult<DiffView> {
        Err(not_wired())
    }
}

/// A `list_files` request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileQuery {
    /// Path prefix (`/`-separated, relative).
    pub prefix: Option<String>,
    /// Glob (`*`, `?`, `**`).
    pub glob: Option<String>,
    /// Match the glob ignoring case.
    pub case_insensitive: bool,
    /// Also return directories derived from the files.
    pub include_directories: bool,
    /// Opaque cursor from a previous page.
    pub cursor: Option<String>,
    /// Page size (default [`DEFAULT_LIST_LIMIT`], clamped to [`MAX_LIST_LIMIT`]).
    pub limit: Option<usize>,
}

/// A page of `list_files`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePage {
    /// Entries, sorted by path.
    pub entries: Vec<FileEntry>,
    /// Cursor of the next page.
    pub next_cursor: Option<String>,
    /// How the listing was produced.
    pub source: ScanSource,
    /// The workspace scan hit its limit.
    pub truncated: bool,
}

/// `workspace.list_files`, `workspace.status`, `workspace.diff`.
#[derive(Clone)]
pub struct WorkspaceViewService {
    ctx: Arc<ServiceContext>,
    inspector: Arc<dyn WorkspaceInspector>,
}

impl std::fmt::Debug for WorkspaceViewService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceViewService")
            .finish_non_exhaustive()
    }
}

impl WorkspaceViewService {
    /// New service over `inspector`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>, inspector: Arc<dyn WorkspaceInspector>) -> Self {
        Self { ctx, inspector }
    }

    async fn workspace_of(
        &self,
        principal: &Principal,
        session: &SessionId,
    ) -> ServiceResult<Workspace> {
        let (s, _) = self
            .ctx
            .authorize_session(principal, session, Operation::Get)
            .await?;
        Ok(self.ctx.ports.workspaces.get(&s.value.workspace_id).await?)
    }

    /// List the files of `session`'s workspace.
    pub async fn list_files(
        &self,
        principal: &Principal,
        session: &SessionId,
        query: FileQuery,
    ) -> ServiceResult<FilePage> {
        let cmd = self.ctx.command(principal, "workspace.list_files");
        self.ctx
            .traced(&cmd, Some(*session), async {
                let prefix = query
                    .prefix
                    .as_deref()
                    .map(|p| normalize_relative(p, "prefix", true))
                    .transpose()?
                    .filter(|p| !p.is_empty());
                let glob = match query.glob.as_deref() {
                    Some(g) if g.len() > 512 || g.contains('\0') => {
                        return Err(ServiceError::validation(
                            "glob",
                            "must be at most 512 bytes without NUL",
                        ));
                    }
                    Some(g) if !g.is_empty() => Some(Glob::new(g, query.case_insensitive)),
                    _ => None,
                };
                let limit = query
                    .limit
                    .unwrap_or(DEFAULT_LIST_LIMIT)
                    .clamp(1, MAX_LIST_LIMIT);
                // Case-sensitive filters keep their earlier key, so cursors
                // issued before the option existed stay valid.
                let filter_key = format!(
                    "{}\u{0}{}\u{0}{}{}",
                    prefix.as_deref().unwrap_or(""),
                    query.glob.as_deref().unwrap_or(""),
                    query.include_directories,
                    if query.case_insensitive { "\u{0}i" } else { "" }
                );
                let after = query
                    .cursor
                    .as_deref()
                    .map(|c| decode_cursor(c, &filter_key))
                    .transpose()?;

                let workspace = self.workspace_of(principal, session).await?;
                let scan = self
                    .inspector
                    .list_files(
                        &workspace,
                        &ScanRequest {
                            prefix: prefix.clone(),
                            max_entries: MAX_SCAN_ENTRIES,
                        },
                    )
                    .await
                    .map_err(port_error)?;
                let mut entries = scan.entries;
                if query.include_directories {
                    entries.extend(derive_directories(&entries));
                }
                let mut matching: Vec<FileEntry> = entries
                    .into_iter()
                    .filter(|e| prefix.as_deref().is_none_or(|p| e.path.starts_with(p)))
                    .filter(|e| glob.as_ref().is_none_or(|g| g.matches(&e.path)))
                    .filter(|e| after.as_deref().is_none_or(|a| e.path.as_str() > a))
                    .collect();
                matching.sort_by(|a, b| a.path.cmp(&b.path));
                matching.dedup_by(|a, b| a.path == b.path);
                let next_cursor = if matching.len() > limit {
                    matching.truncate(limit);
                    matching.last().map(|e| encode_cursor(&e.path, &filter_key))
                } else {
                    None
                };
                Ok(FilePage {
                    entries: matching,
                    next_cursor,
                    source: scan.source,
                    truncated: scan.truncated,
                })
            })
            .await
    }

    /// Git status of `session`'s workspace.
    pub async fn status(
        &self,
        principal: &Principal,
        session: &SessionId,
    ) -> ServiceResult<StatusView> {
        let cmd = self.ctx.command(principal, "workspace.status");
        self.ctx
            .traced(&cmd, Some(*session), async {
                let workspace = self.workspace_of(principal, session).await?;
                let mut view = self
                    .inspector
                    .status(&workspace)
                    .await
                    .map_err(port_error)?;
                view.files.sort_by(|a, b| a.path.cmp(&b.path));
                Ok(view)
            })
            .await
    }

    /// Diff of `session`'s workspace against `HEAD`.
    pub async fn diff(
        &self,
        principal: &Principal,
        session: &SessionId,
        paths: &[String],
        include_untracked: bool,
        max_bytes_per_file: Option<usize>,
    ) -> ServiceResult<DiffView> {
        let cmd = self.ctx.command(principal, "workspace.diff");
        self.ctx
            .traced(&cmd, Some(*session), async {
                if paths.len() > 256 {
                    return Err(ServiceError::validation("paths", "at most 256 paths"));
                }
                let paths = paths
                    .iter()
                    .map(|p| normalize_relative(p, "paths", false))
                    .collect::<ServiceResult<Vec<_>>>()?;
                let query = DiffQuery {
                    paths,
                    include_untracked,
                    max_bytes_per_file: max_bytes_per_file
                        .unwrap_or(DEFAULT_DIFF_FILE_BYTES)
                        .clamp(1024, MAX_DIFF_FILE_BYTES),
                    max_total_bytes: MAX_DIFF_TOTAL_BYTES,
                };
                let workspace = self.workspace_of(principal, session).await?;
                let mut view = self
                    .inspector
                    .diff(&workspace, &query)
                    .await
                    .map_err(port_error)?;
                view.files.sort_by(|a, b| a.path.cmp(&b.path));
                Ok(view)
            })
            .await
    }
}

/// `Unsupported` from the adapter is a structured `unsupported` error the
/// client can act on (for example "not a git repository").
fn port_error(e: PortError) -> ServiceError {
    match e {
        PortError::Unsupported(reason) => {
            ServiceError::unsupported(reason.clone()).with_detail("reason", reason)
        }
        other => other.into(),
    }
}

/// Validate a client-supplied relative path: `/`-separated, no `..`, not
/// absolute, no NUL / control characters, no leading `-`. Returns it without
/// a leading `./`. With `allow_partial` a trailing partial segment is fine (a
/// prefix like `src/ma`).
pub(crate) fn normalize_relative(
    raw: &str,
    field: &str,
    allow_partial: bool,
) -> ServiceResult<String> {
    let invalid = |why: &str| ServiceError::validation(field, why.to_owned());
    if raw.len() > 4096 {
        return Err(invalid("path too long"));
    }
    if raw.chars().any(char::is_control) {
        return Err(invalid("control characters are not allowed"));
    }
    if raw.starts_with('/') || raw.starts_with('\\') || raw.contains(':') && cfg!(windows) {
        return Err(invalid("must be relative to the workspace root"));
    }
    let trimmed = raw.strip_prefix("./").unwrap_or(raw);
    if trimmed.starts_with('-') {
        return Err(invalid("must not start with `-`"));
    }
    for segment in trimmed.split('/') {
        if segment == ".." {
            return Err(invalid("`..` is not allowed"));
        }
        if segment.is_empty() && !allow_partial && !trimmed.is_empty() {
            return Err(invalid("empty path segment"));
        }
    }
    if !allow_partial && trimmed.is_empty() {
        return Err(invalid("must not be empty"));
    }
    Ok(trimmed.to_owned())
}

/// Every ancestor directory of the listed entries.
fn derive_directories(entries: &[FileEntry]) -> Vec<FileEntry> {
    let mut dirs = std::collections::BTreeSet::new();
    for e in entries {
        let mut rest = e.path.as_str();
        while let Some((parent, _)) = rest.rsplit_once('/') {
            if !dirs.insert(parent.to_owned()) {
                break;
            }
            rest = parent;
        }
    }
    let existing: std::collections::BTreeSet<&str> =
        entries.iter().map(|e| e.path.as_str()).collect();
    dirs.into_iter()
        .filter(|d| !existing.contains(d.as_str()))
        .map(|path| FileEntry {
            path,
            kind: EntryKind::Directory,
            size: None,
        })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Cursor: `wf1.<filter fingerprint>.<hex(last path)>`.
fn encode_cursor(last: &str, filter_key: &str) -> String {
    format!(
        "wf1.{}.{}",
        super::turn::fingerprint(&[filter_key.as_bytes()]),
        hex(last.as_bytes())
    )
}

fn decode_cursor(cursor: &str, filter_key: &str) -> ServiceResult<String> {
    let invalid = || {
        ServiceError::new(
            super::error::ErrorKind::CursorInvalid,
            "the cursor is invalid for this listing (filters must not change between pages)",
        )
        .with_detail("reason", "cursor_mismatch")
    };
    let mut parts = cursor.splitn(3, '.');
    let (Some("wf1"), Some(fp), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(invalid());
    };
    if fp != super::turn::fingerprint(&[filter_key.as_bytes()]) {
        return Err(invalid());
    }
    let bytes = unhex(path).ok_or_else(invalid)?;
    String::from_utf8(bytes).map_err(|_| invalid())
}

/// A small glob matcher over `/`-separated paths: `*` and `?` never cross a
/// `/`, `**` matches any number of whole segments (including none), every
/// other character matches itself (ignoring case when asked: both sides are
/// lower-cased with Unicode rules).
#[derive(Debug, Clone)]
struct Glob {
    segments: Vec<String>,
    case_insensitive: bool,
}

impl Glob {
    fn new(pattern: &str, case_insensitive: bool) -> Self {
        let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
        Self {
            segments: pattern
                .split('/')
                .filter(|s| !s.is_empty())
                .map(|s| {
                    if case_insensitive {
                        s.to_lowercase()
                    } else {
                        s.to_owned()
                    }
                })
                .collect(),
            case_insensitive,
        }
    }

    fn matches(&self, path: &str) -> bool {
        if self.case_insensitive {
            let lower = path.to_lowercase();
            let parts: Vec<&str> = lower.split('/').collect();
            match_segments(&self.segments, &parts)
        } else {
            let parts: Vec<&str> = path.split('/').collect();
            match_segments(&self.segments, &parts)
        }
    }
}

fn match_segments(pattern: &[String], parts: &[&str]) -> bool {
    match pattern.split_first() {
        None => parts.is_empty(),
        Some((first, rest)) if first == "**" => {
            (0..=parts.len()).any(|skip| match_segments(rest, &parts[skip..]))
        }
        Some((first, rest)) => match parts.split_first() {
            Some((part, tail)) => {
                match_segment(first.as_bytes(), part.as_bytes()) && { match_segments(rest, tail) }
            }
            None => false,
        },
    }
}

/// `*` / `?` wildcard match of one segment (iterative, no backtracking blowup).
fn match_segment(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == b'*' {
            star = Some((p, t));
            p += 1;
        } else if let Some((sp, st)) = star {
            p = sp + 1;
            t = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_insensitive_glob_matching() {
        let g = Glob::new("**/*readme*", true);
        assert!(g.matches("README.md"));
        assert!(g.matches("docs/ReadMe.txt"));
        assert!(!Glob::new("**/*readme*", false).matches("README.md"));
        assert!(Glob::new("SRC/*.RS", true).matches("src/main.rs"));
        assert!(Glob::new("Ä?", true).matches("äb"));
        // `?` still never crosses a segment.
        assert!(!Glob::new("A?C", true).matches("a/c"));
    }

    #[test]
    fn glob_matching() {
        let g = Glob::new("src/**/*.rs", false);
        assert!(g.matches("src/main.rs"));
        assert!(g.matches("src/a/b/c.rs"));
        assert!(!g.matches("src/a/b/c.rst"));
        assert!(!g.matches("tests/main.rs"));
        assert!(Glob::new("*.md", false).matches("README.md"));
        assert!(!Glob::new("*.md", false).matches("docs/README.md"));
        assert!(Glob::new("**/*.md", false).matches("docs/README.md"));
        assert!(Glob::new("**", false).matches("a/b/c"));
        assert!(Glob::new("a?c", false).matches("abc"));
        assert!(!Glob::new("a?c", false).matches("a/c"));
        assert!(Glob::new("*a*b*", false).matches("xxaxxbxx"));
        assert!(!Glob::new("*a*b", false).matches("xxaxxbxx"));
    }

    #[test]
    fn relative_paths_are_validated() {
        assert_eq!(normalize_relative("./src/ma", "p", true).unwrap(), "src/ma");
        assert_eq!(normalize_relative("src/", "p", true).unwrap(), "src/");
        assert!(normalize_relative("../etc", "p", true).is_err());
        assert!(normalize_relative("a/../../b", "p", true).is_err());
        assert!(normalize_relative("/etc/passwd", "p", true).is_err());
        assert!(normalize_relative("-rf", "p", false).is_err());
        assert!(normalize_relative("a\u{7}", "p", false).is_err());
        assert!(normalize_relative("", "p", false).is_err());
        assert!(normalize_relative("a//b", "p", false).is_err());
    }

    #[test]
    fn cursors_roundtrip_and_are_bound_to_the_filter() {
        let c = encode_cursor("src/é.rs", "k1");
        assert_eq!(decode_cursor(&c, "k1").unwrap(), "src/é.rs");
        assert!(decode_cursor(&c, "k2").is_err());
        assert!(decode_cursor("garbage", "k1").is_err());
        assert!(decode_cursor("wf1.x.zz", "k1").is_err());
    }

    #[test]
    fn directories_are_derived_once() {
        let files = vec![
            FileEntry {
                path: "a/b/c.txt".into(),
                kind: EntryKind::File,
                size: None,
            },
            FileEntry {
                path: "a/d.txt".into(),
                kind: EntryKind::File,
                size: None,
            },
        ];
        let dirs: Vec<String> = derive_directories(&files)
            .into_iter()
            .map(|d| d.path)
            .collect();
        assert_eq!(dirs, ["a", "a/b"]);
    }
}
