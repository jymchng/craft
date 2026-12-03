//! [`GitWorkspaceOps`]: the application [`WorkspaceOps`] port over
//! `craft_git::WorkspaceManager`.
//!
//! | Source | What happens |
//! |---|---|
//! | `LocalDirectory { path }` | The directory is used **in place**. It must be absolute and exist. Nothing is created, so nothing is ever removed. |
//! | `GitWorktree { repository_root, branch, base_ref }` | A linked worktree is created under the daemon's managed worktree root. The branch is created from `base_ref` (or `HEAD`), or checked out when it already exists. |
//!
//! Cloning is not reachable through this port: `WorkspaceSource` has no clone
//! variant. When it gains one, `WorkspaceManager::clone_repository` already
//! validates URLs against its `UrlPolicy`.
//!
//! Every provisioned directory is also registered with the
//! [`WorkspaceExecutor`], which is what allows tools to touch it.
//!
//! # Removal
//!
//! `remove` only deletes what `provision` created: a managed worktree. Without
//! `discard_changes` a worktree with uncommitted work is refused. A directory
//! used in place is left untouched (only its executor root is dropped).

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::{PortError, PortResult};
use craft_application::services::{WorkspaceOps, WorkspaceProvision, WorkspaceSource};
use craft_domain::entities::{Project, Workspace};
use craft_git::{BranchSpec, CleanupMode, DestructiveOk, GitError, WorkspaceManager};

use super::executors::WorkspaceExecutor;

/// Workspace provisioning through `craft-git`.
#[derive(Debug, Clone)]
pub struct GitWorkspaceOps {
    manager: WorkspaceManager,
    executor: Arc<WorkspaceExecutor>,
}

impl GitWorkspaceOps {
    /// Build the adapter. Provisioned directories become roots of `executor`.
    #[must_use]
    pub fn new(manager: WorkspaceManager, executor: Arc<WorkspaceExecutor>) -> Self {
        Self { manager, executor }
    }

    fn allow(&self, directory: &str) -> PortResult<()> {
        self.executor
            .add_root(Path::new(directory))
            .map_err(|e| PortError::Constraint(format!("workspace directory rejected: {e}")))
    }
}

fn provision_of(workspace: Workspace) -> WorkspaceProvision {
    WorkspaceProvision {
        working_directory: workspace.working_directory,
        repository_root: workspace.repository_root,
        git_branch: workspace.git_branch,
        git_worktree_id: workspace.git_worktree_id,
    }
}

/// Map a git failure onto the port taxonomy. Messages never contain
/// credentials: `craft-git` redacts URLs and never echoes the environment.
fn map_git(error: GitError) -> PortError {
    match error {
        GitError::BranchExists { .. } | GitError::WorktreeExists { .. } => {
            PortError::Constraint(error.to_string())
        }
        GitError::NotARepo { .. }
        | GitError::UnsafeRepository { .. }
        | GitError::DirtyWorktree { .. }
        | GitError::BranchCheckedOut { .. }
        | GitError::InvalidRef { .. }
        | GitError::RevisionNotFound { .. }
        | GitError::PathEscape { .. }
        | GitError::InvalidPath(_)
        | GitError::UnsafeUrl { .. }
        | GitError::NotManaged { .. }
        | GitError::UnknownWorktree { .. } => PortError::Constraint(error.to_string()),
        GitError::Unsupported(m) => PortError::Unsupported(m),
        GitError::GitUnavailable { .. } | GitError::Timeout(_) | GitError::Cancelled => {
            PortError::Unavailable(error.to_string())
        }
        other => PortError::Other(other.to_string()),
    }
}

#[async_trait]
impl WorkspaceOps for GitWorkspaceOps {
    async fn provision(
        &self,
        project: &Project,
        name: &str,
        source: &WorkspaceSource,
    ) -> PortResult<WorkspaceProvision> {
        let workspace = match source {
            WorkspaceSource::LocalDirectory { path } => {
                let path = Path::new(path);
                if !path.is_absolute() {
                    return Err(PortError::Constraint(
                        "a workspace directory must be an absolute path".to_owned(),
                    ));
                }
                self.manager
                    .from_directory(project.id, name, path)
                    .await
                    .map_err(map_git)?
            }
            WorkspaceSource::GitWorktree {
                repository_root,
                branch,
                base_ref,
            } => {
                let repo = Path::new(repository_root);
                if !repo.is_absolute() {
                    return Err(PortError::Constraint(
                        "a repository root must be an absolute path".to_owned(),
                    ));
                }
                let group = project.id.to_string();
                let created = self
                    .manager
                    .create_worktree_workspace(
                        project.id,
                        name,
                        repo,
                        &group,
                        BranchSpec::New {
                            name: branch.clone(),
                            start_point: base_ref.clone(),
                        },
                    )
                    .await;
                match created {
                    Ok(ws) => ws,
                    // The branch exists already: check it out instead.
                    Err(GitError::BranchExists { .. }) => self
                        .manager
                        .create_worktree_workspace(
                            project.id,
                            name,
                            repo,
                            &group,
                            BranchSpec::Existing(branch.clone()),
                        )
                        .await
                        .map_err(map_git)?,
                    Err(e) => return Err(map_git(e)),
                }
            }
        };
        self.allow(&workspace.working_directory)?;
        Ok(provision_of(workspace))
    }

    async fn remove(&self, workspace: &Workspace, discard_changes: bool) -> PortResult<()> {
        let token = DestructiveOk::new("workspace removal with discard_changes requested");
        let mode = if discard_changes {
            CleanupMode::Force(&token)
        } else {
            CleanupMode::Safe
        };
        match self.manager.cleanup(workspace, mode).await {
            // Not created by craft (a directory used in place): nothing to
            // delete, and deleting it would destroy user data.
            Ok(()) | Err(GitError::NotManaged { .. }) => {}
            Err(GitError::Unsupported(_)) if !discard_changes => {
                return Err(PortError::Constraint(
                    "removing this workspace deletes its repository; pass discard_changes"
                        .to_owned(),
                ));
            }
            Err(e) => return Err(map_git(e)),
        }
        self.executor
            .remove_root(Path::new(&workspace.working_directory));
        Ok(())
    }
}
