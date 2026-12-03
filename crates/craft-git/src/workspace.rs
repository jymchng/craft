//! [`WorkspaceManager`]: coordinates workspace creation, cloning, worktrees,
//! cleanup, snapshots and restore (PRD 15.3) and produces
//! [`craft_domain::entities::Workspace`] values.
//!
//! The manager is stateless: durable records of workspaces and snapshots
//! belong to the control plane. What the manager guarantees is that every
//! path it creates is under a configured root, every URL it clones passes the
//! [`UrlPolicy`], and nothing destructive happens without a
//! [`DestructiveOk`] token.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_domain::clock::{Clock, SystemClock};
use craft_domain::entities::{Workspace, WorkspaceKind};
use craft_domain::ids::{ProjectId, SnapshotId};

use crate::client::{Call, GitClient, argv};
use crate::error::{GitError, GitResult};
use crate::refname::{validate_branch_name, validate_segment};
use crate::repo::GitRepo;
use crate::snapshot::{SnapshotOptions, SnapshotRecord};
use crate::types::{DestructiveOk, RepoKind};
use crate::url::{UrlPolicy, repo_stem};
use crate::worktree::{BranchSpec, RemoveMode, WorktreeManager, WorktreeRequest};

/// Roots and policy for a [`WorkspaceManager`].
#[derive(Debug, Clone)]
pub struct WorkspaceManagerConfig {
    /// Directory that receives clones (`<clone_root>/<name>-<id>`).
    pub clone_root: PathBuf,
    /// Directory that receives worktrees (`<root>/<project>/<worktree-id>`).
    pub worktrees_root: PathBuf,
    /// Which clone URLs are acceptable.
    pub url_policy: UrlPolicy,
}

/// How to clone.
#[derive(Debug, Clone)]
pub struct CloneRequest {
    /// Remote URL (validated against the policy; no embedded credentials).
    pub url: String,
    /// Branch to check out (default: remote `HEAD`).
    pub branch: Option<String>,
    /// Shallow clone depth.
    pub depth: Option<u32>,
    /// Hint for the directory name.
    pub name_hint: Option<String>,
}

impl CloneRequest {
    /// Clone `url` with defaults.
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            branch: None,
            depth: None,
            name_hint: None,
        }
    }
}

/// How to clean a workspace up.
#[derive(Debug, Clone, Copy)]
pub enum CleanupMode<'a> {
    /// Remove a worktree only if it has no uncommitted changes.
    Safe,
    /// Discard local changes / delete a managed clone. Destructive.
    Force(&'a DestructiveOk),
}

/// Where to restore a snapshot.
#[derive(Debug, Clone)]
pub enum RestoreTarget<'a> {
    /// Create a new worktree and branch holding the snapshot state. Safe.
    NewWorktree {
        /// Project directory under the worktrees root.
        project: String,
        /// Branch to create (default `craft/restore/<snapshot-id>`).
        branch: Option<String>,
    },
    /// Overwrite the current working tree and index. Destructive; a safety
    /// snapshot of the current state is taken first and returned.
    InPlace(&'a DestructiveOk),
}

/// Result of a restore.
#[derive(Debug, Clone)]
pub enum RestoreOutcome {
    /// A new worktree workspace holding the restored state.
    NewWorktree(Box<Workspace>),
    /// The workspace was restored in place; `safety_snapshot` captured the
    /// state that was overwritten so the operation can be undone.
    InPlace {
        /// Snapshot of the state before restore.
        safety_snapshot: Box<SnapshotRecord>,
    },
}

/// Coordinates workspaces on the local host.
#[derive(Debug, Clone)]
pub struct WorkspaceManager {
    client: GitClient,
    worktrees: WorktreeManager,
    clone_root: PathBuf,
    url_policy: UrlPolicy,
    clock: Arc<dyn Clock>,
}

impl WorkspaceManager {
    /// Create a manager (roots are created if missing), using the system clock.
    ///
    /// # Errors
    /// I/O failures creating the roots.
    pub async fn new(client: GitClient, config: WorkspaceManagerConfig) -> GitResult<Self> {
        Self::with_clock(client, config, Arc::new(SystemClock)).await
    }

    /// Create a manager with an explicit clock.
    ///
    /// # Errors
    /// I/O failures creating the roots.
    pub async fn with_clock(
        client: GitClient,
        config: WorkspaceManagerConfig,
        clock: Arc<dyn Clock>,
    ) -> GitResult<Self> {
        tokio::fs::create_dir_all(&config.clone_root)
            .await
            .map_err(|e| GitError::io(format!("creating {}", config.clone_root.display()), e))?;
        let clone_root = tokio::fs::canonicalize(&config.clone_root)
            .await
            .map_err(|e| GitError::io(format!("resolving {}", config.clone_root.display()), e))?;
        let worktrees = WorktreeManager::new(client.clone(), &config.worktrees_root).await?;
        Ok(Self {
            client,
            worktrees,
            clone_root,
            url_policy: config.url_policy,
            clock,
        })
    }

    /// The worktree manager used for worktree workspaces.
    #[must_use]
    pub fn worktrees(&self) -> &WorktreeManager {
        &self.worktrees
    }

    /// Canonical directory that receives clones.
    #[must_use]
    pub fn clone_root(&self) -> &Path {
        &self.clone_root
    }

    fn new_workspace(
        &self,
        project: ProjectId,
        name: &str,
        kind: WorkspaceKind,
        dir: &Path,
    ) -> GitResult<Workspace> {
        let dir = dir
            .to_str()
            .ok_or_else(|| GitError::InvalidPath("workspace path is not UTF-8".into()))?;
        Workspace::new(project, name, kind, dir, self.clock.now())
            .map_err(|e| GitError::InvalidPath(format!("invalid workspace: {e}")))
    }

    async fn fill_from_repo(&self, ws: &mut Workspace, repo: &GitRepo) -> GitResult<()> {
        ws.repository_root = repo.root().to_str().map(str::to_owned);
        ws.git_branch = repo.current_branch().await?;
        Ok(())
    }

    /// Describe an existing directory as a workspace.
    ///
    /// If the directory is inside a git repository the repository root and
    /// branch are recorded; a linked worktree becomes
    /// [`WorkspaceKind::GitWorktree`]. A directory that is not in a
    /// repository is a plain [`WorkspaceKind::LocalDirectory`].
    ///
    /// # Errors
    /// I/O failures, or git errors other than "not a repository".
    pub async fn from_directory(
        &self,
        project: ProjectId,
        name: &str,
        path: &Path,
    ) -> GitResult<Workspace> {
        let canonical = tokio::fs::canonicalize(path)
            .await
            .map_err(|e| GitError::io(format!("resolving {}", path.display()), e))?;
        if !tokio::fs::metadata(&canonical)
            .await
            .is_ok_and(|m| m.is_dir())
        {
            return Err(GitError::InvalidPath(format!(
                "{} is not a directory",
                canonical.display()
            )));
        }
        match GitRepo::discover(&self.client, &canonical).await {
            Ok(repo) if !repo.info().is_bare() => {
                let linked = repo.info().kind == RepoKind::LinkedWorktree;
                let kind = if linked {
                    WorkspaceKind::GitWorktree
                } else {
                    WorkspaceKind::LocalDirectory
                };
                let mut ws = self.new_workspace(project, name, kind, &canonical)?;
                self.fill_from_repo(&mut ws, &repo).await?;
                if linked {
                    ws.git_worktree_id = canonical
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_owned);
                }
                Ok(ws)
            }
            Ok(_) | Err(GitError::NotARepo { .. }) => {
                self.new_workspace(project, name, WorkspaceKind::LocalDirectory, &canonical)
            }
            Err(e) => Err(e),
        }
    }

    /// Create (if needed) a directory and optionally `git init` it.
    ///
    /// # Errors
    /// I/O or git failures.
    pub async fn init_directory(
        &self,
        project: ProjectId,
        name: &str,
        path: &Path,
        git_init: Option<&str>,
    ) -> GitResult<Workspace> {
        tokio::fs::create_dir_all(path)
            .await
            .map_err(|e| GitError::io(format!("creating {}", path.display()), e))?;
        let canonical = tokio::fs::canonicalize(path)
            .await
            .map_err(|e| GitError::io(format!("resolving {}", path.display()), e))?;
        let mut ws =
            self.new_workspace(project, name, WorkspaceKind::LocalDirectory, &canonical)?;
        if let Some(branch) = git_init {
            let repo = GitRepo::init(&self.client, &canonical, false, Some(branch)).await?;
            self.fill_from_repo(&mut ws, &repo).await?;
        }
        Ok(ws)
    }

    /// Clone a repository into the managed clone root.
    ///
    /// The URL must pass the [`UrlPolicy`]. The clone runs with submodule
    /// recursion off, hooks disabled, `transfer.fsckObjects`, and the
    /// hardened configuration of the [`GitClient`]. On failure the partial
    /// directory is removed.
    ///
    /// # Errors
    /// [`GitError::UnsafeUrl`], [`GitError::InvalidRef`], git or I/O failures.
    pub async fn clone_repository(
        &self,
        project: ProjectId,
        name: &str,
        req: &CloneRequest,
    ) -> GitResult<Workspace> {
        let url = self.url_policy.validate(&req.url)?;
        if let Some(b) = &req.branch {
            validate_branch_name(b)?;
        }
        let stem = repo_stem(req.name_hint.as_deref().unwrap_or(&url.url));
        let dest = self.clone_root.join(format!("{stem}-{}", short_id()));
        validate_segment(
            dest.file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| GitError::InvalidPath("clone name".into()))?,
        )?;
        let dest_str = dest
            .to_str()
            .ok_or_else(|| GitError::InvalidPath("clone path is not UTF-8".into()))?
            .to_owned();

        let mut args = argv!("clone", "--no-recurse-submodules", "--origin", "origin");
        if let Some(b) = &req.branch {
            args.extend(argv!("--branch", b.as_str(), "--single-branch"));
        }
        if let Some(d) = req.depth {
            if d == 0 {
                return Err(GitError::InvalidPath("clone depth must be positive".into()));
            }
            args.push(format!("--depth={d}"));
        }
        args.extend(argv!("--", url.url.as_str(), dest_str.as_str()));
        let call = Call::light().with_config("transfer.fsckObjects", "true");
        if let Err(e) = self.client.exec_ok(&self.clone_root, args, call).await {
            let _ = tokio::fs::remove_dir_all(&dest).await;
            return Err(e);
        }
        let repo = GitRepo::open(&self.client, &dest).await?;
        let mut ws =
            self.new_workspace(project, name, WorkspaceKind::LocalDirectory, repo.root())?;
        self.fill_from_repo(&mut ws, &repo).await?;
        Ok(ws)
    }

    /// Create a branch in the repository containing `path`.
    ///
    /// # Errors
    /// [`GitError::BranchExists`] and friends.
    pub async fn create_branch(
        &self,
        path: &Path,
        name: &str,
        start_point: Option<&str>,
    ) -> GitResult<()> {
        let repo = GitRepo::discover(&self.client, path).await?;
        repo.create_branch(name, start_point).await?;
        Ok(())
    }

    /// Create a worktree (and, for [`BranchSpec::New`], a branch) for the
    /// repository at `repo_path` and describe it as a workspace.
    ///
    /// # Errors
    /// See [`WorktreeManager::create`].
    pub async fn create_worktree_workspace(
        &self,
        project: ProjectId,
        name: &str,
        repo_path: &Path,
        worktree_project: &str,
        branch: BranchSpec,
    ) -> GitResult<Workspace> {
        let repo = GitRepo::discover(&self.client, repo_path).await?;
        let wt = self
            .worktrees
            .create(
                &repo,
                &WorktreeRequest {
                    project: worktree_project.to_owned(),
                    id: None,
                    branch,
                },
            )
            .await?;
        let mut ws = self.new_workspace(project, name, WorkspaceKind::GitWorktree, &wt.path)?;
        ws.repository_root = wt.repository_root.to_str().map(str::to_owned);
        ws.git_branch = Some(wt.branch);
        ws.git_worktree_id = Some(wt.id);
        Ok(ws)
    }

    /// Clean a managed workspace up.
    ///
    /// * Worktrees: removed through the [`WorktreeManager`]. [`CleanupMode::Safe`]
    ///   refuses if the worktree has uncommitted changes. The branch is kept.
    /// * Managed clones: deleting a clone discards its repository, so it
    ///   needs [`CleanupMode::Force`]; the path must be strictly inside the
    ///   clone root.
    /// * Anything else is not managed by craft and is refused.
    ///
    /// # Errors
    /// [`GitError::DirtyWorktree`], [`GitError::NotManaged`], [`GitError::PathEscape`], ...
    pub async fn cleanup(&self, ws: &Workspace, mode: CleanupMode<'_>) -> GitResult<()> {
        let path = PathBuf::from(&ws.working_directory);
        match ws.kind {
            WorkspaceKind::GitWorktree => {
                let root = ws
                    .repository_root
                    .as_deref()
                    .ok_or_else(|| GitError::NotManaged { path: path.clone() })?;
                let repo = GitRepo::open(&self.client, Path::new(root)).await?;
                let mode = match mode {
                    CleanupMode::Safe => RemoveMode::Safe,
                    CleanupMode::Force(t) => RemoveMode::Force(t),
                };
                self.worktrees.remove(&repo, &path, mode).await
            }
            WorkspaceKind::LocalDirectory => {
                let canonical = tokio::fs::canonicalize(&path)
                    .await
                    .map_err(|e| GitError::io(format!("resolving {}", path.display()), e))?;
                if !canonical.starts_with(&self.clone_root) || canonical == self.clone_root {
                    return Err(GitError::NotManaged { path: canonical });
                }
                match mode {
                    CleanupMode::Safe => Err(GitError::Unsupported(
                        "removing a cloned workspace deletes its repository; this requires a DestructiveOk token".into(),
                    )),
                    CleanupMode::Force(token) => {
                        token.log_use("remove managed clone");
                        tokio::fs::remove_dir_all(&canonical)
                            .await
                            .map_err(|e| GitError::io(format!("removing {}", canonical.display()), e))
                    }
                }
            }
            _ => Err(GitError::NotManaged { path }),
        }
    }

    /// Snapshot the workspace's repository state. Does not modify the
    /// working tree, index or any branch. See [`crate::snapshot`].
    ///
    /// # Errors
    /// git or I/O failures.
    pub async fn snapshot(
        &self,
        ws: &Workspace,
        opts: SnapshotOptions,
    ) -> GitResult<SnapshotRecord> {
        let repo = GitRepo::open(&self.client, Path::new(&ws.working_directory)).await?;
        repo.create_snapshot(SnapshotId::new(), opts).await
    }

    /// Restore a snapshot. See [`RestoreTarget`].
    ///
    /// The default and safe target is a **new** worktree on a new branch
    /// based at the snapshot's `HEAD`, with the snapshot's index and working
    /// tree applied (uncommitted). When the snapshot was taken on an unborn
    /// branch, the new branch points at the snapshot commit itself.
    ///
    /// # Errors
    /// [`GitError::SnapshotNotFound`] and git failures.
    pub async fn restore(
        &self,
        ws: &Workspace,
        snapshot: &SnapshotId,
        target: RestoreTarget<'_>,
    ) -> GitResult<RestoreOutcome> {
        let repo = GitRepo::open(&self.client, Path::new(&ws.working_directory)).await?;
        let snap = repo.snapshot(snapshot).await?;
        match target {
            RestoreTarget::NewWorktree { project, branch } => {
                let branch = branch.unwrap_or_else(|| format!("craft/restore/{snapshot}"));
                let start = snap.head.clone().unwrap_or_else(|| snap.commit.clone());
                let wt = self
                    .worktrees
                    .create(
                        &repo,
                        &WorktreeRequest {
                            project,
                            id: None,
                            branch: BranchSpec::New {
                                name: branch,
                                start_point: Some(start),
                            },
                        },
                    )
                    .await?;
                let wt_repo = GitRepo::open(&self.client, &wt.path).await?;
                if snap.head.is_some()
                    && let Err(e) = wt_repo.apply_snapshot_state(&snap).await
                {
                    // Do not leave a half-restored worktree behind.
                    let _ = self
                        .worktrees
                        .remove(
                            &repo,
                            &wt.path,
                            RemoveMode::Force(&DestructiveOk::new("rollback of failed restore")),
                        )
                        .await;
                    return Err(e);
                }
                let mut new_ws = self.new_workspace(
                    ws.project_id,
                    &ws.name,
                    WorkspaceKind::GitWorktree,
                    &wt.path,
                )?;
                new_ws.repository_root = wt.repository_root.to_str().map(str::to_owned);
                new_ws.git_branch = Some(wt.branch);
                new_ws.git_worktree_id = Some(wt.id);
                Ok(RestoreOutcome::NewWorktree(Box::new(new_ws)))
            }
            RestoreTarget::InPlace(token) => {
                if snap.head.is_none() && repo.head().await?.is_some() {
                    return Err(GitError::Unsupported(
                        "cannot restore an unborn-branch snapshot over a repository that has commits".into(),
                    ));
                }
                let safety = repo
                    .create_snapshot(SnapshotId::new(), SnapshotOptions::default())
                    .await?;
                token.log_use("snapshot restore in place");
                if let Some(h) = &snap.head {
                    repo.soft_reset(h).await?;
                }
                repo.apply_snapshot_state(&snap).await?;
                Ok(RestoreOutcome::InPlace {
                    safety_snapshot: Box::new(safety),
                })
            }
        }
    }
}

fn short_id() -> String {
    let simple = uuid::Uuid::now_v7().simple().to_string();
    simple[simple.len() - 10..].to_owned()
}
