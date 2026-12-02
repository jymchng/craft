//! [`GitRepo`]: a handle on one repository (or one worktree of it).
//!
//! All operations are non-destructive unless they take a
//! [`DestructiveOk`](crate::DestructiveOk) token. Every path argument is
//! validated and passed after `--`; every revision/branch argument is
//! validated so it cannot be mistaken for an option.

use std::path::{Path, PathBuf};

use crate::client::{Call, GitClient, argv};
use crate::error::{GitError, GitResult};
use crate::parse::{self, LOG_FORMAT};
use crate::refname::{relative_pathspec, validate_branch_name, validate_revision};
use crate::status::{RepoStatus, parse_status_v2};
use crate::types::{
    BranchInfo, BranchScope, ChangeBase, ChangedFile, CommitDetail, CommitInfo, CommitRequest,
    CommitScope, DestructiveOk, DiffRequest, DiffResult, DiffTarget, FileList, LogRequest,
    RepoInfo, RepoKind, StatusOptions, UntrackedMode,
};

/// A handle on a repository working tree (or bare repository).
///
/// Cheap to clone; holds no open resources.
#[derive(Debug, Clone)]
pub struct GitRepo {
    client: GitClient,
    info: RepoInfo,
}

impl GitRepo {
    /// Locate the repository containing `path` (walking up parents).
    ///
    /// Handles ordinary repositories, bare repositories, linked worktrees
    /// and submodules.
    ///
    /// # Errors
    /// [`GitError::NotARepo`] if `path` is not inside a repository;
    /// [`GitError::UnsafeRepository`] if git refuses it for ownership
    /// reasons.
    pub async fn discover(client: &GitClient, path: &Path) -> GitResult<Self> {
        let canonical = tokio::fs::canonicalize(path)
            .await
            .map_err(|e| GitError::io(format!("resolving {}", path.display()), e))?;
        let cwd = if tokio::fs::metadata(&canonical)
            .await
            .is_ok_and(|m| m.is_dir())
        {
            canonical.clone()
        } else {
            canonical
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or(canonical.clone())
        };
        let out = client
            .exec_ok(
                &cwd,
                argv!(
                    "rev-parse",
                    "--is-bare-repository",
                    "--absolute-git-dir",
                    "--path-format=absolute",
                    "--git-common-dir"
                ),
                Call::light(),
            )
            .await?;
        let text = out.stdout_lossy();
        let mut lines = text.lines();
        let (Some(bare), Some(git_dir), Some(common)) = (lines.next(), lines.next(), lines.next())
        else {
            return Err(GitError::Parse("rev-parse: unexpected output".into()));
        };
        let git_dir = PathBuf::from(git_dir);
        let common_dir = PathBuf::from(common);
        if bare.trim() == "true" {
            return Ok(Self {
                client: client.clone(),
                info: RepoInfo {
                    root: git_dir.clone(),
                    git_dir,
                    common_dir,
                    kind: RepoKind::Bare,
                },
            });
        }
        let top = client
            .exec(&cwd, argv!("rev-parse", "--show-toplevel"), Call::light())
            .await?;
        if !top.success() {
            // Inside the .git directory of a non-bare repository.
            return Err(GitError::NotARepo { path: cwd });
        }
        let root = PathBuf::from(top.stdout_lossy().trim_end_matches('\n'));
        let sup = client
            .exec(
                &root,
                argv!("rev-parse", "--show-superproject-working-tree"),
                Call::light(),
            )
            .await?;
        let superproject = sup.stdout_lossy().trim().to_owned();
        let kind = if sup.success() && !superproject.is_empty() {
            RepoKind::Submodule {
                superproject: PathBuf::from(superproject),
            }
        } else if git_dir != common_dir {
            RepoKind::LinkedWorktree
        } else {
            RepoKind::Normal
        };
        Ok(Self {
            client: client.clone(),
            info: RepoInfo {
                root,
                git_dir,
                common_dir,
                kind,
            },
        })
    }

    /// Like [`discover`](Self::discover) but `path` must be the repository
    /// root itself (no walking up into a parent repository).
    ///
    /// # Errors
    /// [`GitError::NotARepo`] if `path` is not a repository root.
    pub async fn open(client: &GitClient, path: &Path) -> GitResult<Self> {
        let repo = Self::discover(client, path).await?;
        let canonical = tokio::fs::canonicalize(path)
            .await
            .map_err(|e| GitError::io(format!("resolving {}", path.display()), e))?;
        let root = tokio::fs::canonicalize(&repo.info.root)
            .await
            .unwrap_or(repo.info.root.clone());
        if root == canonical {
            Ok(repo)
        } else {
            Err(GitError::NotARepo { path: canonical })
        }
    }

    /// Initialise a repository at `path` (created if missing).
    ///
    /// `initial_branch` is validated as a branch name.
    ///
    /// # Errors
    /// Validation, I/O or git failures.
    pub async fn init(
        client: &GitClient,
        path: &Path,
        bare: bool,
        initial_branch: Option<&str>,
    ) -> GitResult<Self> {
        tokio::fs::create_dir_all(path)
            .await
            .map_err(|e| GitError::io(format!("creating {}", path.display()), e))?;
        let mut args = argv!("init", "--quiet");
        if bare {
            args.push("--bare".into());
        }
        if let Some(b) = initial_branch {
            validate_branch_name(b)?;
            args.push(format!("--initial-branch={b}"));
        }
        let cwd = tokio::fs::canonicalize(path)
            .await
            .map_err(|e| GitError::io(format!("resolving {}", path.display()), e))?;
        client.exec_ok(&cwd, args, Call::light()).await?;
        Self::open(client, &cwd).await
    }

    /// The client (hardening, runner, cancellation) this handle uses.
    #[must_use]
    pub fn client(&self) -> &GitClient {
        &self.client
    }

    /// A handle whose operations are cancelled by `token`.
    #[must_use]
    pub fn with_cancel(&self, token: tokio_util::sync::CancellationToken) -> Self {
        Self {
            client: self.client.with_cancel(token),
            info: self.info.clone(),
        }
    }

    /// Facts found by discovery.
    #[must_use]
    pub fn info(&self) -> &RepoInfo {
        &self.info
    }

    /// Working tree root (git dir for bare repositories).
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.info.root
    }

    async fn ok(&self, args: Vec<String>, call: Call) -> GitResult<crate::runner::GitOutput> {
        self.client.exec_ok(&self.info.root, args, call).await
    }

    fn require_worktree(&self) -> GitResult<()> {
        if self.info.is_bare() {
            Err(GitError::Unsupported(
                "operation requires a working tree".into(),
            ))
        } else {
            Ok(())
        }
    }

    fn pathspecs(&self, paths: &[PathBuf]) -> GitResult<Vec<String>> {
        paths
            .iter()
            .map(|p| relative_pathspec(&self.info.root, p))
            .collect()
    }

    // ---- refs ----------------------------------------------------------

    /// Resolve `rev` to a commit id.
    ///
    /// # Errors
    /// [`GitError::InvalidRef`] or [`GitError::RevisionNotFound`].
    pub async fn rev_parse(&self, rev: &str) -> GitResult<String> {
        validate_revision(rev)?;
        let out = self
            .client
            .exec(
                &self.info.root,
                vec![
                    "rev-parse".into(),
                    "--verify".into(),
                    "--quiet".into(),
                    "--end-of-options".into(),
                    format!("{rev}^{{commit}}"),
                ],
                Call::light(),
            )
            .await?;
        if out.success() {
            Ok(out.stdout_lossy().trim().to_owned())
        } else {
            Err(GitError::RevisionNotFound(rev.chars().take(64).collect()))
        }
    }

    /// The commit `HEAD` points at, `None` on an unborn branch.
    ///
    /// # Errors
    /// git failures other than an unborn HEAD.
    pub async fn head(&self) -> GitResult<Option<String>> {
        match self.rev_parse("HEAD").await {
            Ok(id) => Ok(Some(id)),
            Err(GitError::RevisionNotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The checked-out branch, `None` when `HEAD` is detached.
    ///
    /// # Errors
    /// git failures.
    pub async fn current_branch(&self) -> GitResult<Option<String>> {
        let out = self
            .client
            .exec(
                &self.info.root,
                argv!("symbolic-ref", "--quiet", "--short", "HEAD"),
                Call::light(),
            )
            .await?;
        if out.success() {
            Ok(Some(out.stdout_lossy().trim().to_owned()))
        } else {
            Ok(None)
        }
    }

    /// List branches.
    ///
    /// # Errors
    /// git or parse failures.
    pub async fn branches(&self, scope: BranchScope) -> GitResult<Vec<BranchInfo>> {
        let mut args = argv!(
            "for-each-ref",
            "--format=%(refname)%00%(objectname)%00%(upstream:short)%00%(HEAD)"
        );
        if matches!(scope, BranchScope::Local | BranchScope::All) {
            args.push("refs/heads".into());
        }
        if matches!(scope, BranchScope::Remote | BranchScope::All) {
            args.push("refs/remotes".into());
        }
        let out = self.ok(args, Call::light()).await?;
        let mut v = Vec::new();
        for line in out.stdout_lossy().lines() {
            let mut f = line.split('\0');
            let (Some(refname), Some(oid), Some(up), Some(head)) =
                (f.next(), f.next(), f.next(), f.next())
            else {
                return Err(GitError::Parse("for-each-ref: malformed line".into()));
            };
            let (name, is_remote) = if let Some(n) = refname.strip_prefix("refs/heads/") {
                (n, false)
            } else if let Some(n) = refname.strip_prefix("refs/remotes/") {
                (n, true)
            } else {
                continue;
            };
            if is_remote && name.ends_with("/HEAD") {
                continue;
            }
            v.push(BranchInfo {
                name: name.to_owned(),
                is_remote,
                oid: oid.to_owned(),
                upstream: (!up.is_empty()).then(|| up.to_owned()),
                is_current: head == "*",
            });
        }
        Ok(v)
    }

    /// Whether a local branch exists.
    ///
    /// # Errors
    /// Validation or git failures.
    pub async fn branch_exists(&self, name: &str) -> GitResult<bool> {
        validate_branch_name(name)?;
        let out = self
            .client
            .exec(
                &self.info.root,
                argv!(
                    "show-ref",
                    "--verify",
                    "--quiet",
                    format!("refs/heads/{name}")
                ),
                Call::light(),
            )
            .await?;
        Ok(out.success())
    }

    /// Create a branch at `start_point` (default `HEAD`) without switching to it.
    ///
    /// # Errors
    /// [`GitError::InvalidRef`], [`GitError::BranchExists`],
    /// [`GitError::RevisionNotFound`].
    pub async fn create_branch(
        &self,
        name: &str,
        start_point: Option<&str>,
    ) -> GitResult<BranchInfo> {
        validate_branch_name(name)?;
        let start = match start_point {
            Some(s) => self.rev_parse(s).await?,
            None => self
                .head()
                .await?
                .ok_or_else(|| GitError::RevisionNotFound("HEAD (unborn branch)".into()))?,
        };
        if self.branch_exists(name).await? {
            return Err(GitError::BranchExists(name.to_owned()));
        }
        self.ok(
            argv!("branch", "--no-track", "--", name, start.as_str()),
            Call::light(),
        )
        .await?;
        Ok(BranchInfo {
            name: name.to_owned(),
            is_remote: false,
            oid: start,
            upstream: None,
            is_current: false,
        })
    }

    /// Delete a local branch (`git branch -D`). **Destructive**: unmerged
    /// commits may become unreachable.
    ///
    /// # Errors
    /// Validation or git failures (git refuses to delete the checked-out branch).
    pub async fn delete_branch(&self, name: &str, ok: &DestructiveOk) -> GitResult<()> {
        validate_branch_name(name)?;
        ok.log_use("branch -D");
        self.ok(argv!("branch", "-D", "--", name), Call::light())
            .await?;
        Ok(())
    }

    /// `git reset --hard <rev>`. **Destructive**: discards uncommitted changes.
    ///
    /// # Errors
    /// Validation or git failures.
    pub async fn reset_hard(&self, rev: &str, ok: &DestructiveOk) -> GitResult<()> {
        self.require_worktree()?;
        validate_revision(rev)?;
        ok.log_use("reset --hard");
        self.ok(
            argv!("reset", "--hard", "--quiet", rev, "--"),
            Call::heavy(),
        )
        .await?;
        Ok(())
    }

    // ---- status / diff -------------------------------------------------

    /// Working tree status (porcelain v2).
    ///
    /// # Errors
    /// git or parse failures.
    pub async fn status(&self, opts: StatusOptions) -> GitResult<RepoStatus> {
        self.require_worktree()?;
        let untracked = match opts.untracked {
            UntrackedMode::No => "--untracked-files=no",
            UntrackedMode::Normal => "--untracked-files=normal",
            UntrackedMode::All => "--untracked-files=all",
        };
        let mut args = argv!("status", "--porcelain=v2", "-z", "--branch", untracked);
        args.push(
            if opts.include_ignored {
                "--ignored=traditional"
            } else {
                "--ignored=no"
            }
            .into(),
        );
        let out = self.ok(args, Call::heavy()).await?;
        parse_status_v2(&out.stdout)
    }

    /// Whether the working tree has any uncommitted or untracked change.
    ///
    /// # Errors
    /// git or parse failures.
    pub async fn is_dirty(&self) -> GitResult<bool> {
        Ok(!self.status(StatusOptions::default()).await?.is_clean())
    }

    /// Statistics plus unified diff text for a [`DiffRequest`].
    ///
    /// External diff programs and textconv filters are never run.
    ///
    /// # Errors
    /// Validation or git failures.
    pub async fn diff(&self, req: &DiffRequest) -> GitResult<DiffResult> {
        self.require_worktree()?;
        let mut base = argv!(
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--submodule=short"
        );
        base.push(
            if req.find_renames {
                "-M"
            } else {
                "--no-renames"
            }
            .into(),
        );
        let mut revs: Vec<String> = Vec::new();
        match &req.target {
            DiffTarget::Unstaged => {}
            DiffTarget::Staged => base.push("--cached".into()),
            DiffTarget::AgainstRev(r) => {
                validate_revision(r)?;
                revs.push(r.clone());
            }
            DiffTarget::Between { from, to } => {
                validate_revision(from)?;
                validate_revision(to)?;
                revs.push(from.clone());
                revs.push(to.clone());
            }
        }
        let paths = self.pathspecs(&req.paths)?;
        let tail = |mut a: Vec<String>| {
            a.extend(revs.iter().cloned());
            a.push("--".into());
            a.extend(paths.iter().cloned());
            a
        };

        let mut stat_args = base.clone();
        stat_args.extend(argv!("--numstat", "-z"));
        let stat_out = self.ok(tail(stat_args), Call::heavy()).await?;
        let stats = parse::parse_numstat(&stat_out.stdout)?;

        let mut text_args = base;
        text_args.extend(argv!("--patch", format!("--unified={}", req.context_lines)));
        let text_out = self
            .ok(
                tail(text_args),
                Call::heavy().with_max_output(req.max_bytes),
            )
            .await?;
        Ok(DiffResult {
            stats,
            text: String::from_utf8_lossy(&text_out.stdout).into_owned(),
            truncated: text_out.stdout_truncated,
        })
    }

    /// Files that differ from `base`: tracked changes (staged or not) plus
    /// untracked, non-ignored files.
    ///
    /// # Errors
    /// Validation or git failures.
    pub async fn changed_files(&self, base: &ChangeBase) -> GitResult<Vec<ChangedFile>> {
        self.require_worktree()?;
        let base_rev = match base {
            ChangeBase::Commit(c) => {
                validate_revision(c)?;
                self.rev_parse(c).await?
            }
            ChangeBase::Head => match self.head().await? {
                Some(h) => h,
                None => self.empty_tree().await?,
            },
        };
        let out = self
            .ok(
                argv!(
                    "diff",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--submodule=short",
                    "-M",
                    "--name-status",
                    "-z",
                    base_rev,
                    "--"
                ),
                Call::heavy(),
            )
            .await?;
        let mut files = parse::parse_name_status(&out.stdout)?;
        let untracked = self
            .ok(
                argv!("ls-files", "--others", "--exclude-standard", "-z", "--"),
                Call::light(),
            )
            .await?;
        for p in parse::parse_nul_paths(&untracked.stdout) {
            files.push(ChangedFile {
                path: p,
                orig_path: None,
                change: crate::status::ChangeKind::Added,
                untracked: true,
            });
        }
        Ok(files)
    }

    /// Files of the working tree as git sees them: tracked files (the index)
    /// plus untracked files no ignore rule matches (`.gitignore`,
    /// `.git/info/exclude`, the global excludes file), like
    /// `git ls-files --cached --others --exclude-standard`.
    ///
    /// `paths` (repository-relative, or absolute inside the repository;
    /// passed after `--` as literal pathspecs) restricts the listing; empty
    /// means the whole working tree. At most `max_bytes` of git output are
    /// read: a longer listing is cut after the last complete path and
    /// [`FileList::truncated`] is set.
    ///
    /// Tracked files deleted from the working tree are still listed (they are
    /// in the index); an untracked directory that is itself a repository is
    /// listed with a trailing `/`. A conflicted path appears once.
    ///
    /// # Errors
    /// Validation or git failures.
    pub async fn list_files(&self, paths: &[PathBuf], max_bytes: usize) -> GitResult<FileList> {
        self.require_worktree()?;
        let mut args = argv!(
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--"
        );
        args.extend(self.pathspecs(paths)?);
        let out = self
            .ok(args, Call::heavy().with_max_output(max_bytes))
            .await?;
        let mut raw: &[u8] = &out.stdout;
        if out.stdout_truncated {
            // Drop the partial record after the last terminator.
            let end = raw.iter().rposition(|b| *b == 0).map_or(0, |p| p + 1);
            raw = &raw[..end];
        }
        let mut listed = parse::parse_nul_paths(raw);
        // A conflicted path is listed once per stage, adjacently.
        listed.dedup();
        Ok(FileList {
            paths: listed,
            truncated: out.stdout_truncated,
        })
    }

    /// The id of the empty tree in this repository's object format (what an
    /// unborn branch is compared against).
    ///
    /// # Errors
    /// git failures.
    pub async fn empty_tree(&self) -> GitResult<String> {
        let out = self
            .ok(
                argv!("hash-object", "-t", "tree", "--stdin"),
                Call::light().with_stdin(Vec::new()),
            )
            .await?;
        Ok(out.stdout_lossy().trim().to_owned())
    }

    // ---- history -------------------------------------------------------

    /// Commits reachable from `req.rev`, newest first. Empty on an unborn branch.
    ///
    /// # Errors
    /// Validation or git failures.
    pub async fn log(&self, req: &LogRequest) -> GitResult<Vec<CommitInfo>> {
        validate_revision(&req.rev)?;
        if req.rev == "HEAD" && self.head().await?.is_none() {
            return Ok(Vec::new());
        }
        let mut args = argv!("log", "-z", LOG_FORMAT, "--no-color", "--no-show-signature");
        args.push(format!("--max-count={}", req.max_count));
        if req.skip > 0 {
            args.push(format!("--skip={}", req.skip));
        }
        args.push(req.rev.clone());
        args.push("--".into());
        args.extend(self.pathspecs(&req.paths)?);
        let out = self.ok(args, Call::light()).await?;
        parse::parse_log(&out.stdout)
    }

    /// Metadata of one commit.
    ///
    /// # Errors
    /// [`GitError::RevisionNotFound`] and friends.
    pub async fn commit_info(&self, rev: &str) -> GitResult<CommitInfo> {
        let id = self.rev_parse(rev).await?;
        let out = self
            .ok(
                argv!(
                    "log",
                    "-z",
                    LOG_FORMAT,
                    "--no-show-signature",
                    "--max-count=1",
                    id,
                    "--"
                ),
                Call::light(),
            )
            .await?;
        parse::parse_log(&out.stdout)?
            .into_iter()
            .next()
            .ok_or_else(|| GitError::RevisionNotFound(rev.to_owned()))
    }

    /// A commit with its patch against the first parent (like `git show`).
    ///
    /// # Errors
    /// [`GitError::RevisionNotFound`] and friends.
    pub async fn show(&self, rev: &str, max_patch_bytes: usize) -> GitResult<CommitDetail> {
        let info = self.commit_info(rev).await?;
        let common = [
            "show",
            "--format=",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--first-parent",
            "-m",
            "-M",
        ];
        let mut stat_args: Vec<String> = common.iter().map(|s| (*s).to_owned()).collect();
        stat_args.extend(argv!("--numstat", "-z", info.id.as_str(), "--"));
        let stat_out = self.ok(stat_args, Call::heavy()).await?;
        let mut patch_args: Vec<String> = common.iter().map(|s| (*s).to_owned()).collect();
        patch_args.extend(argv!("--patch", info.id.as_str(), "--"));
        let patch_out = self
            .ok(patch_args, Call::heavy().with_max_output(max_patch_bytes))
            .await?;
        Ok(CommitDetail {
            stats: parse::parse_numstat(&stat_out.stdout)?,
            patch: String::from_utf8_lossy(&patch_out.stdout).into_owned(),
            truncated: patch_out.stdout_truncated,
            info,
        })
    }

    // ---- mutation ------------------------------------------------------

    /// Stage paths (`git add -- <paths>`). Paths are literal, never globs.
    ///
    /// # Errors
    /// [`GitError::PathEscape`] for paths outside the repository.
    pub async fn add(&self, paths: &[PathBuf]) -> GitResult<()> {
        self.require_worktree()?;
        if paths.is_empty() {
            return Err(GitError::InvalidPath("no paths to add".into()));
        }
        let mut args = argv!("add", "--");
        args.extend(self.pathspecs(paths)?);
        self.ok(args, Call::heavy()).await?;
        Ok(())
    }

    /// Stage everything (`git add -A`), respecting ignore rules.
    ///
    /// # Errors
    /// git failures.
    pub async fn add_all(&self) -> GitResult<()> {
        self.require_worktree()?;
        self.ok(argv!("add", "-A", "--"), Call::heavy()).await?;
        Ok(())
    }

    /// Whether anything is staged (optionally restricted to `paths`).
    async fn has_staged(&self, paths: &[String]) -> GitResult<bool> {
        let mut args = argv!("diff", "--cached", "--quiet", "--no-ext-diff", "--");
        args.extend(paths.iter().cloned());
        let out = self
            .client
            .exec(&self.info.root, args, Call::heavy())
            .await?;
        match out.code {
            Some(0) => Ok(false),
            Some(1) => Ok(true),
            _ => Err(GitError::command_failed("diff", out.code, &out.stderr)),
        }
    }

    /// Create a commit.
    ///
    /// Refuses with [`GitError::NothingToCommit`] when there is nothing to
    /// commit. Hooks do not run unless [`crate::HookPolicy::Repository`] is
    /// configured; `--no-verify` is passed only if `req.no_verify` is set.
    /// Signing is never attempted.
    ///
    /// # Errors
    /// [`GitError::InvalidCommit`], [`GitError::NothingToCommit`] or git failures.
    pub async fn commit(&self, req: &CommitRequest) -> GitResult<CommitInfo> {
        self.require_worktree()?;
        let message = req.message.trim_end();
        if message.trim().is_empty() {
            return Err(GitError::InvalidCommit("empty commit message".into()));
        }
        if message.contains('\0') || message.len() > 256 * 1024 {
            return Err(GitError::InvalidCommit(
                "commit message is invalid or too large".into(),
            ));
        }
        let mut only: Vec<String> = Vec::new();
        match &req.scope {
            CommitScope::Staged => {}
            CommitScope::All => self.add_all().await?,
            CommitScope::Paths(p) => {
                if p.is_empty() {
                    return Err(GitError::InvalidCommit("no paths given".into()));
                }
                self.add(p).await?;
                only = self.pathspecs(p)?;
            }
        }
        if !self.has_staged(&only).await? {
            return Err(GitError::NothingToCommit);
        }
        let mut args = argv!("commit", "--quiet", "--no-gpg-sign", "-F", "-");
        if req.no_verify {
            args.push("--no-verify".into());
        }
        if !only.is_empty() {
            args.push("--only".into());
            args.push("--".into());
            args.extend(only);
        }
        let mut call = Call::heavy().with_stdin(format!("{message}\n").into_bytes());
        if let Some(a) = &req.author {
            call = call.with_env(a.env(true, false));
        }
        self.ok(args, call).await?;
        self.commit_info("HEAD").await
    }
}
