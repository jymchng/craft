//! [`ExecutorWorkspaceInspector`]: the daemon's
//! [`WorkspaceInspector`](craft_application::services::WorkspaceInspector),
//! read-only views of a workspace's files and git state.
//!
//! Nothing here touches workspace files directly:
//!
//! * file listings of a plain directory and every file read go through the
//!   [`WorkspaceExecutor`]'s file system (root confinement, symlink checks and
//!   the sensitive-path denylist of the routed executor's policy);
//! * git runs through `craft-git`'s hardened [`GitClient`] over an
//!   [`ExecutorGitRunner`], so it is spawned by the executor (working
//!   directory confined to a recorded root, executable repository config
//!   neutralised, hooks off, literal pathspecs).
//!
//! Paths learned from git (`ls-files`, `status`, `diff`) did not pass the
//! executor's listing filter, so each one is checked with
//! [`WorkspaceExecutor::is_sensitive`]: a sensitive path (or a rename from or
//! to one) is dropped from every view, and its diff text is never returned.
//! All diff text is redacted with the daemon's [`Redactor`].
//!
//! # Git detection
//!
//! The working directory is a git workspace when `git rev-parse` (via
//! [`GitRepo::discover`]) finds a non-bare repository whose root is reachable
//! through the executor. A repository root outside every recorded root (the
//! workspace is a subdirectory of an unrelated repository, e.g. a home
//! directory under version control) is treated as "not a git repository".
//! When the working directory is a subdirectory of the repository, only the
//! entries below it are shown, relative to it.
//!
//! # Limits
//!
//! * Like the git tools, discovery resolves the working directory on the
//!   daemon host (`canonicalize`), so this adapter serves workspaces whose
//!   directory exists on the host (the local executor).
//! * Tracked files deleted from the working tree are still listed by the git
//!   listing (they are in the index); gitlinks (submodules) are listed as
//!   files; symlinks are only reported as such by the directory walk.
//! * An untracked file larger than the per-file cap is reported as truncated
//!   without text or line counts (the executor refuses partial reads).

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use craft_application::ports::{PortError, PortResult};
use craft_application::services::workspace_view::{
    ChangeKind, DiffQuery, DiffView, EntryKind, FileDiff, FileEntry, FileScan, FileStatus,
    ReferenceQuery, ReferenceRead, ScanRequest, ScanSource, StatusView, WorkspaceInspector,
};
use craft_domain::entities::Workspace;
use craft_execution::policy::Actor;
use craft_execution::{ExecContext, ExecutionError, Executor, FileKind, FileSystem, ListOptions};
use craft_git::{
    ChangeBase, ChangedFile, DiffRequest, DiffTarget, FileStat, GitClient, GitError, GitOptions,
    GitRepo, StatusEntry, StatusOptions, UntrackedMode,
};
use craft_observability::Redactor;
use craft_tools::builtin::ExecutorGitRunner;

use super::executors::WorkspaceExecutor;

/// Timeout of one git invocation.
const GIT_TIMEOUT: Duration = Duration::from_secs(60);
/// Output cap of one git invocation (status, name-status, ...).
const GIT_MAX_OUTPUT: usize = 16 * 1024 * 1024;
/// `ls-files` output budget per requested entry (bytes).
const LIST_BYTES_PER_ENTRY: usize = 512;
/// Smallest `ls-files` output budget.
const MIN_LIST_BYTES: usize = 64 * 1024;
/// Most raw unified-diff text read from git in one call. Per-file caps
/// shrink it afterwards, so it may exceed the total text budget.
const MAX_RAW_DIFF_BYTES: usize = 32 * 1024 * 1024;
/// Above this many changed paths the diff is restricted by directory
/// pathspecs instead of the exact file list (argv length).
const MAX_EXPLICIT_PATHSPECS: usize = 1_000;
/// Label of the audit actor of every executor call made here.
const ACTOR: &str = "workspace-inspector";
const NOT_A_REPO: &str = "the workspace is not a git repository";

/// [`WorkspaceInspector`] over the [`WorkspaceExecutor`]. See the module docs.
#[derive(Debug, Clone)]
pub struct ExecutorWorkspaceInspector {
    executor: Arc<WorkspaceExecutor>,
    redactor: Arc<Redactor>,
}

/// A workspace that is (inside) a git working tree.
struct GitWorkspace {
    repo: GitRepo,
    /// Canonical repository root (what git reports paths against).
    root: PathBuf,
    /// The working directory relative to `root` (empty when they coincide).
    prefix: PathBuf,
}

enum Detected {
    Git(GitWorkspace),
    /// Not a git workspace, with the reason shown to clients.
    NotGit(String),
}

impl ExecutorWorkspaceInspector {
    /// An inspector over `executor`; diff text is redacted with `redactor`.
    #[must_use]
    pub fn new(executor: Arc<WorkspaceExecutor>, redactor: Arc<Redactor>) -> Self {
        Self { executor, redactor }
    }

    fn ctx() -> ExecContext {
        ExecContext::new().with_actor(Actor::labelled(ACTOR))
    }

    fn client(&self) -> GitClient {
        let executor: Arc<dyn Executor> = Arc::clone(&self.executor) as Arc<dyn Executor>;
        let runner = ExecutorGitRunner::new(executor).with_actor(Actor::labelled(ACTOR));
        GitClient::new(
            Arc::new(runner),
            GitOptions {
                timeout: GIT_TIMEOUT,
                max_output: GIT_MAX_OUTPUT,
                ..GitOptions::default()
            },
        )
    }

    fn files(&self) -> PortResult<&dyn FileSystem> {
        self.executor.files().ok_or_else(|| {
            PortError::Unsupported("the workspace executor has no file system".to_owned())
        })
    }

    async fn detect(&self, workspace: &Workspace) -> PortResult<Detected> {
        let wd = working_directory(workspace)?;
        let repo = match GitRepo::discover(&self.client(), &wd).await {
            Ok(repo) => repo,
            Err(GitError::NotARepo { .. }) => return Ok(Detected::NotGit(NOT_A_REPO.to_owned())),
            Err(GitError::PathEscape { .. }) => {
                return Ok(Detected::NotGit(
                    "the workspace's git repository lies outside its directory".to_owned(),
                ));
            }
            Err(GitError::Unsupported(_)) => {
                return Ok(Detected::NotGit(
                    "the workspace executor cannot run git".to_owned(),
                ));
            }
            Err(GitError::Io { .. }) => return Err(directory_unavailable()),
            Err(e) => return Err(git_error(&e)),
        };
        if repo.info().is_bare() {
            return Ok(Detected::NotGit(NOT_A_REPO.to_owned()));
        }
        let canonical_wd = tokio::fs::canonicalize(&wd)
            .await
            .map_err(|_| directory_unavailable())?;
        let root = tokio::fs::canonicalize(repo.root())
            .await
            .unwrap_or_else(|_| repo.root().to_path_buf());
        // git would run in the repository root: it must be a recorded root
        // or lie below one, or every later call is denied by the executor.
        if !self.executor.roots().iter().any(|r| root.starts_with(r)) {
            return Ok(Detected::NotGit(NOT_A_REPO.to_owned()));
        }
        let Ok(prefix) = canonical_wd.strip_prefix(&root).map(Path::to_path_buf) else {
            return Ok(Detected::NotGit(NOT_A_REPO.to_owned()));
        };
        Ok(Detected::Git(GitWorkspace { repo, root, prefix }))
    }

    async fn require_git(&self, workspace: &Workspace) -> PortResult<GitWorkspace> {
        match self.detect(workspace).await? {
            Detected::Git(git) => Ok(git),
            Detected::NotGit(reason) => Err(PortError::Unsupported(reason)),
        }
    }

    /// The workspace-relative form of a repository-relative path, or `None`
    /// when it is outside the working directory, malformed or sensitive.
    fn visible(&self, git: &GitWorkspace, repo_relative: &Path) -> Option<String> {
        let relative = repo_relative.strip_prefix(&git.prefix).ok()?;
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return None;
        }
        if self.executor.is_sensitive(&git.root.join(repo_relative)) {
            return None;
        }
        Some(slash_path(relative))
    }

    /// [`visible`](Self::visible) for a path and its rename source: `None`
    /// when either is sensitive; the source is dropped (not the entry) when it
    /// lies outside the working directory.
    fn visible_pair(
        &self,
        git: &GitWorkspace,
        path: &Path,
        orig: Option<&Path>,
    ) -> Option<(String, Option<String>)> {
        let shown = self.visible(git, path)?;
        let orig = match orig {
            Some(o) if self.executor.is_sensitive(&git.root.join(o)) => return None,
            Some(o) => self.visible(git, o),
            None => None,
        };
        Some((shown, orig))
    }

    async fn list_git(&self, git: &GitWorkspace, request: &ScanRequest) -> PortResult<FileScan> {
        let mut pathspec = git.prefix.clone();
        if let Some(dir) = request.prefix.as_deref().and_then(prefix_directory) {
            pathspec.push(dir);
        }
        let pathspecs: Vec<PathBuf> = if pathspec.as_os_str().is_empty() {
            Vec::new()
        } else {
            vec![pathspec]
        };
        let budget = request
            .max_entries
            .saturating_mul(LIST_BYTES_PER_ENTRY)
            .clamp(MIN_LIST_BYTES, GIT_MAX_OUTPUT);
        let listed = git
            .repo
            .list_files(&pathspecs, budget)
            .await
            .map_err(|e| git_error(&e))?;
        let mut truncated = listed.truncated;
        let mut entries = Vec::new();
        for path in &listed.paths {
            // An untracked nested repository (`dir/`) is not a file.
            if path.as_os_str().as_encoded_bytes().ends_with(b"/") {
                continue;
            }
            let Some(shown) = self.visible(git, path) else {
                continue;
            };
            if entries.len() >= request.max_entries {
                truncated = true;
                break;
            }
            entries.push(FileEntry {
                path: shown,
                kind: EntryKind::File,
                size: None,
            });
        }
        Ok(FileScan {
            entries,
            source: ScanSource::Git,
            truncated,
        })
    }

    async fn list_walk(
        &self,
        workspace: &Workspace,
        request: &ScanRequest,
    ) -> PortResult<FileScan> {
        let wd = working_directory(workspace)?;
        let listing = self
            .files()?
            .list_files(
                &wd,
                ListOptions {
                    recursive: true,
                    max_entries: request.max_entries,
                },
                &Self::ctx(),
            )
            .await
            .map_err(|e| execution_error(&e))?;
        let entries = listing
            .entries
            .into_iter()
            .filter(|e| !e.path.split('/').any(|segment| segment == ".git"))
            .filter_map(|e| {
                let (kind, size) = match e.kind {
                    FileKind::File => (EntryKind::File, Some(e.size)),
                    FileKind::Symlink => (EntryKind::Symlink, None),
                    FileKind::Directory | FileKind::Other => return None,
                };
                Some(FileEntry {
                    path: e.path,
                    kind,
                    size,
                })
            })
            .collect();
        Ok(FileScan {
            entries,
            source: ScanSource::Walk,
            truncated: listing.truncated,
        })
    }

    fn status_entry(&self, git: &GitWorkspace, entry: &StatusEntry) -> Option<FileStatus> {
        use craft_git::EntryKind as Record;
        let change = match entry.kind {
            Record::Ignored => return None,
            Record::Untracked => ChangeKind::Untracked,
            Record::Conflicted => ChangeKind::Conflicted,
            Record::Ordinary | Record::Renamed => overall_change(entry.index, entry.worktree),
        };
        let (path, original_path) =
            self.visible_pair(git, &entry.path, entry.orig_path.as_deref())?;
        Some(FileStatus {
            path,
            original_path,
            change,
            staged: entry.is_staged(),
            unstaged: entry.is_unstaged(),
        })
    }

    /// Diff of the tracked files in `tracked` against `base`.
    async fn tracked_diff(
        &self,
        git: &GitWorkspace,
        base: &str,
        query: &DiffQuery,
        tracked: &[Change],
        budget: &mut Budget,
    ) -> PortResult<Vec<FileDiff>> {
        if tracked.is_empty() {
            return Ok(Vec::new());
        }
        let explicit = tracked.len().saturating_mul(2) <= MAX_EXPLICIT_PATHSPECS;
        let paths: Vec<PathBuf> = if explicit {
            tracked
                .iter()
                .flat_map(|c| std::iter::once(c.repo_path.clone()).chain(c.repo_orig.clone()))
                .collect()
        } else if query.paths.is_empty() {
            if git.prefix.as_os_str().is_empty() {
                Vec::new()
            } else {
                vec![git.prefix.clone()]
            }
        } else {
            query.paths.iter().map(|p| git.prefix.join(p)).collect()
        };
        let raw_cap = query
            .max_total_bytes
            .saturating_mul(4)
            .min(MAX_RAW_DIFF_BYTES)
            .max(query.max_total_bytes);
        let result = git
            .repo
            .diff(&DiffRequest {
                target: DiffTarget::AgainstRev(base.to_owned()),
                paths,
                context_lines: 3,
                max_bytes: raw_cap,
                find_renames: true,
            })
            .await
            .map_err(|e| git_error(&e))?;

        let by_path: HashMap<&Path, &Change> =
            tracked.iter().map(|c| (c.repo_path.as_path(), c)).collect();
        let chunks = assign_chunks(&result.stats, &result.text);
        let last_chunked = chunks.iter().rposition(|c| !c.is_empty());

        let mut out = Vec::new();
        for (index, stat) in result.stats.iter().enumerate() {
            let Some(change) = by_path.get(stat.path.as_path()) else {
                // Outside the requested/visible set (directory pathspecs).
                continue;
            };
            let binary = stat.additions.is_none() || stat.deletions.is_none();
            let mut file = FileDiff {
                path: change.path.clone(),
                original_path: change.orig.clone(),
                change: change.kind,
                additions: stat.additions,
                deletions: stat.deletions,
                binary,
                diff: None,
                truncated: false,
            };
            let raw_cut =
                result.truncated && (chunks[index].is_empty() || Some(index) == last_chunked);
            if !binary {
                if chunks[index].is_empty() {
                    file.truncated = raw_cut;
                } else {
                    let text = chunks[index].concat();
                    self.attach_text(&mut file, &text, query, budget);
                    file.truncated |= raw_cut;
                }
            }
            budget.truncated |= file.truncated;
            out.push(file);
        }
        Ok(out)
    }

    /// Redact `text`, cap it per file and charge it to the total budget.
    fn attach_text(&self, file: &mut FileDiff, text: &str, query: &DiffQuery, budget: &mut Budget) {
        if budget.exhausted {
            file.truncated = true;
            return;
        }
        // Bound the redaction work; the per-file cap below is the real limit.
        let (pre, _) = cap_utf8(text, query.max_bytes_per_file.saturating_mul(4));
        let redacted = self.redactor.redact_str(pre);
        let (capped, cut) = cap_utf8(&redacted, query.max_bytes_per_file);
        let cut = cut || pre.len() < text.len();
        if budget.used.saturating_add(capped.len()) > query.max_total_bytes {
            budget.exhausted = true;
            file.truncated = true;
            return;
        }
        budget.used += capped.len();
        file.diff = Some(capped.to_owned());
        file.truncated = cut;
    }

    /// Untracked files as synthesized additions, read through the executor.
    async fn untracked_diff(
        &self,
        git: &GitWorkspace,
        query: &DiffQuery,
        untracked: &[Change],
        budget: &mut Budget,
    ) -> PortResult<Vec<FileDiff>> {
        let files = self.files()?;
        let ctx = Self::ctx();
        let limit = u64::try_from(query.max_bytes_per_file)
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        let mut out = Vec::new();
        for change in untracked {
            let mut file = FileDiff {
                path: change.path.clone(),
                original_path: None,
                change: ChangeKind::Untracked,
                additions: None,
                deletions: None,
                binary: false,
                diff: None,
                truncated: false,
            };
            if budget.exhausted {
                file.truncated = true;
                budget.truncated = true;
                out.push(file);
                continue;
            }
            let bytes = match files
                .read_file(&git.root.join(&change.repo_path), Some(limit), &ctx)
                .await
            {
                Ok(bytes) => bytes,
                Err(ExecutionError::TooLarge { .. }) => {
                    file.truncated = true;
                    budget.truncated = true;
                    out.push(file);
                    continue;
                }
                // Gone since the listing, denied by the policy (sensitive,
                // symlink out of the root) or not a regular file: not shown.
                Err(
                    ExecutionError::NotFound { .. }
                    | ExecutionError::PathDenied { .. }
                    | ExecutionError::InvalidInput(_),
                ) => continue,
                Err(e) => return Err(execution_error(&e)),
            };
            if bytes.contains(&0) {
                file.binary = true;
                out.push(file);
                continue;
            }
            let content = String::from_utf8_lossy(&bytes);
            let (text, lines) = synthesize_addition(&slash_path(&change.repo_path), &content);
            file.additions = Some(lines);
            file.deletions = Some(0);
            self.attach_text(&mut file, &text, query, budget);
            budget.truncated |= file.truncated;
            out.push(file);
        }
        Ok(out)
    }
}

/// One changed file selected for a diff.
struct Change {
    repo_path: PathBuf,
    repo_orig: Option<PathBuf>,
    path: String,
    orig: Option<String>,
    kind: ChangeKind,
}

/// Running text budget of one diff.
#[derive(Default)]
struct Budget {
    used: usize,
    exhausted: bool,
    truncated: bool,
}

#[async_trait]
impl WorkspaceInspector for ExecutorWorkspaceInspector {
    async fn list_files(
        &self,
        workspace: &Workspace,
        request: &ScanRequest,
    ) -> PortResult<FileScan> {
        match self.detect(workspace).await? {
            Detected::Git(git) => self.list_git(&git, request).await,
            Detected::NotGit(_) => self.list_walk(workspace, request).await,
        }
    }

    async fn status(&self, workspace: &Workspace) -> PortResult<StatusView> {
        let git = self.require_git(workspace).await?;
        let status = git
            .repo
            .status(StatusOptions {
                untracked: UntrackedMode::All,
                include_ignored: false,
            })
            .await
            .map_err(|e| git_error(&e))?;
        let files = status
            .entries
            .iter()
            .filter_map(|e| self.status_entry(&git, e))
            .collect();
        let branch = status.branch;
        Ok(StatusView {
            branch: branch.head,
            head: branch.oid,
            upstream: branch.upstream,
            ahead: branch.ahead,
            behind: branch.behind,
            files,
        })
    }

    async fn diff(&self, workspace: &Workspace, query: &DiffQuery) -> PortResult<DiffView> {
        let git = self.require_git(workspace).await?;
        let head = git.repo.head().await.map_err(|e| git_error(&e))?;
        let base = match &head {
            Some(oid) => oid.clone(),
            None => git.repo.empty_tree().await.map_err(|e| git_error(&e))?,
        };
        let changed = git
            .repo
            .changed_files(&ChangeBase::Head)
            .await
            .map_err(|e| git_error(&e))?;

        let mut tracked = Vec::new();
        let mut untracked = Vec::new();
        for file in changed {
            if file.untracked && !query.include_untracked {
                continue;
            }
            if file.path.as_os_str().as_encoded_bytes().ends_with(b"/") {
                continue;
            }
            let Some(change) = select_change(self, &git, query, file) else {
                continue;
            };
            if change.kind == ChangeKind::Untracked {
                untracked.push(change);
            } else {
                tracked.push(change);
            }
        }

        let mut budget = Budget::default();
        let mut files = self
            .tracked_diff(&git, &base, query, &tracked, &mut budget)
            .await?;
        files.extend(
            self.untracked_diff(&git, query, &untracked, &mut budget)
                .await?,
        );
        Ok(DiffView {
            base: head.unwrap_or_else(|| "empty".to_owned()),
            files,
            truncated: budget.truncated,
        })
    }

    async fn read_reference(
        &self,
        workspace: &Workspace,
        query: &ReferenceQuery,
    ) -> PortResult<ReferenceRead> {
        let relative = Path::new(&query.path);
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|c| !matches!(c, Component::Normal(_)) || c.as_os_str() == ".git")
        {
            return Err(PortError::Constraint(
                "not a plain path inside the workspace".to_owned(),
            ));
        }
        let path = working_directory(workspace)?.join(relative);
        // The executor denies sensitive paths too; checking first gives the
        // client the reason instead of a generic denial.
        if self.executor.is_sensitive(&path) {
            return Err(PortError::Constraint(
                "sensitive paths (credentials, keys, .env files) are never attached".to_owned(),
            ));
        }
        let files = self.files()?;
        let ctx = Self::ctx();
        let stat = files
            .stat(&path, &ctx)
            .await
            .map_err(|e| reference_error(&e))?;
        match stat.kind {
            FileKind::File => {
                if stat.size > query.max_file_bytes {
                    return Ok(ReferenceRead::TooLarge { size: stat.size });
                }
                let bytes = match files
                    .read_file(&path, Some(query.max_file_bytes), &ctx)
                    .await
                {
                    Ok(bytes) => bytes,
                    Err(ExecutionError::TooLarge { .. }) => {
                        return Ok(ReferenceRead::TooLarge { size: stat.size });
                    }
                    Err(e) => return Err(reference_error(&e)),
                };
                let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                if bytes.contains(&0) {
                    return Ok(ReferenceRead::File {
                        text: String::new(),
                        size,
                        binary: true,
                    });
                }
                let text = self
                    .redactor
                    .redact_str(&String::from_utf8_lossy(&bytes))
                    .into_owned();
                Ok(ReferenceRead::File {
                    text,
                    size,
                    binary: false,
                })
            }
            FileKind::Directory => {
                let listing = files
                    .list_files(
                        &path,
                        ListOptions {
                            recursive: false,
                            max_entries: query.max_entries.saturating_add(1),
                        },
                        &ctx,
                    )
                    .await
                    .map_err(|e| reference_error(&e))?;
                let mut entries: Vec<FileEntry> = listing
                    .entries
                    .into_iter()
                    .filter(|e| {
                        e.path != ".git" && !self.executor.is_sensitive(&path.join(&e.path))
                    })
                    .filter_map(|e| {
                        let (kind, size) = match e.kind {
                            FileKind::File => (EntryKind::File, Some(e.size)),
                            FileKind::Directory => (EntryKind::Directory, None),
                            FileKind::Symlink => (EntryKind::Symlink, None),
                            FileKind::Other => return None,
                        };
                        Some(FileEntry {
                            path: e.path,
                            kind,
                            size,
                        })
                    })
                    .collect();
                entries.sort_by(|a, b| a.path.cmp(&b.path));
                let truncated = listing.truncated || entries.len() > query.max_entries;
                entries.truncate(query.max_entries);
                Ok(ReferenceRead::Directory { entries, truncated })
            }
            FileKind::Symlink | FileKind::Other => Err(PortError::Constraint(
                "not a regular file or directory".to_owned(),
            )),
        }
    }
}

/// Map an executor failure of a file-reference read: a missing path is
/// `NotFound`, a policy denial (sensitive, outside the root, symlink escape)
/// a `Constraint` the client sees as "refused". No paths or contents leak.
fn reference_error(e: &ExecutionError) -> PortError {
    match e {
        ExecutionError::NotFound { .. } => PortError::NotFound {
            entity: "workspace path",
            id: String::new(),
        },
        ExecutionError::PathDenied { .. } => PortError::Constraint(
            "denied by the workspace policy (sensitive, or outside the workspace)".to_owned(),
        ),
        ExecutionError::InvalidInput(_) => {
            PortError::Constraint("not a regular file or directory".to_owned())
        }
        other => execution_error(other),
    }
}

/// Keep `file` when it is visible and matches the query's paths.
fn select_change(
    inspector: &ExecutorWorkspaceInspector,
    git: &GitWorkspace,
    query: &DiffQuery,
    file: ChangedFile,
) -> Option<Change> {
    let (path, orig) = inspector.visible_pair(git, &file.path, file.orig_path.as_deref())?;
    let wanted = query.paths.is_empty()
        || query
            .paths
            .iter()
            .any(|p| path_matches(&path, p) || orig.as_deref().is_some_and(|o| path_matches(o, p)));
    if !wanted {
        return None;
    }
    let kind = if file.untracked {
        ChangeKind::Untracked
    } else {
        map_change(file.change)
    };
    Some(Change {
        repo_path: file.path,
        repo_orig: file.orig_path,
        path,
        orig,
        kind,
    })
}

/// `path` is `wanted` or below it.
fn path_matches(path: &str, wanted: &str) -> bool {
    let wanted = wanted.trim_end_matches('/');
    path == wanted
        || path
            .strip_prefix(wanted)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The directory part of a listing prefix hint (`src/ma` -> `src`), when it
/// is a clean relative path.
fn prefix_directory(prefix: &str) -> Option<PathBuf> {
    let (dir, _) = prefix.rsplit_once('/')?;
    let dir = Path::new(dir);
    let clean =
        !dir.as_os_str().is_empty() && dir.components().all(|c| matches!(c, Component::Normal(_)));
    clean.then(|| dir.to_path_buf())
}

/// The workspace's working directory, which must be an absolute path.
fn working_directory(workspace: &Workspace) -> PortResult<PathBuf> {
    let wd = PathBuf::from(&workspace.working_directory);
    if wd.is_absolute() {
        Ok(wd)
    } else {
        Err(PortError::Unsupported(
            "the workspace directory is not an absolute local path".to_owned(),
        ))
    }
}

/// `/`-separated, lossy UTF-8 form of a relative path.
fn slash_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// The overall change of an ordinary status entry against `HEAD`.
fn overall_change(index: craft_git::ChangeKind, worktree: craft_git::ChangeKind) -> ChangeKind {
    use craft_git::ChangeKind as Side;
    if index == Side::Unmerged || worktree == Side::Unmerged {
        ChangeKind::Conflicted
    } else if worktree == Side::Deleted {
        ChangeKind::Deleted
    } else if index != Side::Unmodified {
        map_change(index)
    } else {
        map_change(worktree)
    }
}

fn map_change(kind: craft_git::ChangeKind) -> ChangeKind {
    use craft_git::ChangeKind as Side;
    match kind {
        Side::Added => ChangeKind::Added,
        Side::Deleted => ChangeKind::Deleted,
        Side::Renamed => ChangeKind::Renamed,
        Side::Copied => ChangeKind::Copied,
        Side::TypeChanged => ChangeKind::TypeChanged,
        Side::Unmerged => ChangeKind::Conflicted,
        Side::Modified | Side::Unmodified => ChangeKind::Modified,
    }
}

/// Split unified diff text into per-file chunks (each starts with a
/// `diff --git ` line; content lines never do, they carry a ` `/`+`/`-`
/// prefix) and attach them to `stats` by index.
///
/// A chunk whose header names a stat's paths (`diff --git a/<old> b/<new>`)
/// goes to that stat (a type change produces two chunks for one path). A
/// header git quoted (unusual characters) or prefixed differently matches
/// nothing; such chunks fall back to positional matching when there is
/// exactly one chunk per stat, and are dropped otherwise.
fn assign_chunks<'a>(stats: &[FileStat], text: &'a str) -> Vec<Vec<&'a str>> {
    let mut starts: Vec<usize> = text
        .match_indices("diff --git ")
        .map(|(i, _)| i)
        .filter(|&i| i == 0 || text.as_bytes().get(i - 1) == Some(&b'\n'))
        .collect();
    let mut chunks = Vec::with_capacity(starts.len());
    starts.push(text.len());
    for pair in starts.windows(2) {
        if let Some(chunk) = text.get(pair[0]..pair[1]) {
            chunks.push(chunk);
        }
    }

    let headers: HashMap<String, usize> = stats
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let new = s.path.to_string_lossy();
            let old = s
                .orig_path
                .as_deref()
                .map_or_else(|| new.clone(), Path::to_string_lossy);
            (format!("diff --git a/{old} b/{new}"), i)
        })
        .collect();
    let positional = chunks.len() == stats.len();
    let mut assigned: Vec<Vec<&str>> = vec![Vec::new(); stats.len()];
    for (position, chunk) in chunks.into_iter().enumerate() {
        let header = chunk.lines().next().unwrap_or_default();
        let target = headers
            .get(header)
            .copied()
            .or_else(|| positional.then_some(position));
        if let Some(slot) = target.and_then(|i| assigned.get_mut(i)) {
            slot.push(chunk);
        }
    }
    assigned
}

/// `text` cut to at most `max` bytes on a character boundary, and whether it
/// was cut.
fn cap_utf8(text: &str, max: usize) -> (&str, bool) {
    if text.len() <= max {
        return (text, false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

/// A `new file` unified diff of `content` at `path`, and its line count.
fn synthesize_addition(path: &str, content: &str) -> (String, u64) {
    let lines: Vec<&str> = content.split_inclusive('\n').collect();
    let count = lines.len() as u64;
    let mut out = format!(
        "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n"
    );
    if count > 0 {
        if count == 1 {
            out.push_str("@@ -0,0 +1 @@\n");
        } else {
            out.push_str(&format!("@@ -0,0 +1,{count} @@\n"));
        }
        for line in lines {
            out.push('+');
            out.push_str(line);
            if !line.ends_with('\n') {
                out.push_str("\n\\ No newline at end of file\n");
            }
        }
    }
    (out, count)
}

fn directory_unavailable() -> PortError {
    PortError::Unavailable("the workspace directory is unavailable".to_owned())
}

/// Map a git failure without paths, stderr or file contents.
fn git_error(e: &GitError) -> PortError {
    match e {
        GitError::NotARepo { .. } => PortError::Unsupported(NOT_A_REPO.to_owned()),
        GitError::Unsupported(reason) => PortError::Unsupported(reason.clone()),
        GitError::UnsafeRepository { .. } => {
            PortError::Unsupported("git refuses the repository (dubious ownership)".to_owned())
        }
        GitError::GitUnavailable(_) => PortError::Unavailable("git is not available".to_owned()),
        GitError::Timeout(_) => PortError::Unavailable("git timed out".to_owned()),
        GitError::Cancelled => PortError::Unavailable("git was cancelled".to_owned()),
        GitError::CommandFailed { .. } if e.is_lock_contention() => {
            PortError::Unavailable("the repository is locked by another git process".to_owned())
        }
        GitError::CommandFailed { command, code, .. } => {
            PortError::Other(format!("git {command} failed (exit code {code:?})"))
        }
        GitError::PathEscape { .. } | GitError::InvalidPath(_) => {
            PortError::Other("a path was rejected by the workspace policy".to_owned())
        }
        GitError::Parse(_) => PortError::Other("unexpected git output".to_owned()),
        GitError::Io { .. } => directory_unavailable(),
        _ => PortError::Other("git failed".to_owned()),
    }
}

/// Map an executor failure without paths or file contents.
fn execution_error(e: &ExecutionError) -> PortError {
    match e {
        ExecutionError::Unsupported { .. } => PortError::Unsupported(
            "the workspace executor does not support this operation".to_owned(),
        ),
        ExecutionError::TimedOut
        | ExecutionError::Cancelled
        | ExecutionError::LimitExceeded { .. } => {
            PortError::Unavailable("the workspace executor is busy or timed out".to_owned())
        }
        ExecutionError::NotFound { .. } => directory_unavailable(),
        ExecutionError::PathDenied { .. } => {
            PortError::Other("the workspace directory is denied by the executor policy".to_owned())
        }
        _ => PortError::Other("the workspace executor failed".to_owned()),
    }
}

#[cfg(test)]
mod tests;
