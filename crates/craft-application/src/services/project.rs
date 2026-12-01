//! [`ProjectService`] and [`WorkspaceService`]: the tenancy records sessions
//! hang off.
//!
//! Authorization is by **project access**: the project owner and operators
//! hold `Owner`; [`Grant::Project`](super::Grant::Project) grants carry any
//! [`AccessLevel`]. Reading needs any level, creating workspaces / updating
//! needs `Owner` or `Editor`, deleting needs `Owner`. A caller without any
//! level sees `not_found`.
//!
//! The workspace *directory* is owned by the [`WorkspaceOps`] adapter; this
//! service owns only the durable [`Workspace`] record and keeps the two in
//! step: provision first, then record; on a failed record write the
//! provisioning is compensated.

use std::sync::Arc;

use craft_domain::authz::AccessLevel;
use craft_domain::entities::{EnvironmentConfiguration, Project, Workspace};
use craft_domain::ids::{ExecutorId, ProjectId, WorkspaceId};

use super::context::ServiceContext;
use super::error::{ServiceError, ServiceResult};
use super::external::WorkspaceSource;
use super::principal::Principal;
use crate::ports::{ArchivedFilter, Page, PageRequest, SessionFilter, SessionQuery};

/// What a caller needs from a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectNeed {
    /// See it.
    Read,
    /// Change it or add workspaces.
    Write,
    /// Delete it.
    Admin,
}

impl ProjectNeed {
    const fn allows(self, level: AccessLevel) -> bool {
        match self {
            Self::Read => true,
            Self::Write => matches!(level, AccessLevel::Owner | AccessLevel::Editor),
            Self::Admin => matches!(level, AccessLevel::Owner),
        }
    }
}

/// Load a project and authorize `need` (shared by project/workspace/session
/// services).
pub(crate) async fn authorize_project(
    ctx: &ServiceContext,
    principal: &Principal,
    id: &ProjectId,
    need: ProjectNeed,
    operation: &str,
) -> ServiceResult<Project> {
    let project = ctx.ports.projects.get(id).await?;
    let levels = principal.project_levels(project.id, project.owner_id);
    if levels.is_empty() {
        return Err(ServiceError::not_found("project", id));
    }
    if !levels.iter().any(|l| need.allows(*l)) {
        return Err(ServiceError::authorization(operation, "owner"));
    }
    Ok(project)
}

/// Fields for creating a project.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CreateProject {
    /// Display name (1-128 chars).
    pub name: String,
    /// Free-form description.
    pub description: String,
    /// Repository URL (credentials in the URL are rejected).
    pub repository_url: Option<String>,
    /// Default branch.
    pub default_branch: Option<String>,
}

/// Fields to change on a project; `None` leaves a field untouched.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProjectPatch {
    /// New name.
    pub name: Option<String>,
    /// New description.
    pub description: Option<String>,
    /// New repository URL.
    pub repository_url: Option<String>,
    /// New default branch.
    pub default_branch: Option<String>,
}

/// Project use cases.
#[derive(Debug, Clone)]
pub struct ProjectService {
    ctx: Arc<ServiceContext>,
}

impl ProjectService {
    /// New service over `ctx`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self { ctx }
    }

    /// Create a project owned by the caller.
    pub async fn create(
        &self,
        principal: &Principal,
        req: CreateProject,
    ) -> ServiceResult<Project> {
        let cmd = self.ctx.command(principal, "project.create");
        self.ctx
            .traced(&cmd, None, async {
                let mut project = Project::new(
                    req.name,
                    principal.user_id,
                    req.repository_url,
                    self.ctx.now(),
                )?;
                project.description = req.description;
                project.default_branch = req.default_branch;
                self.ctx.ports.projects.create(project.clone()).await?;
                Ok(project)
            })
            .await
    }

    /// Fetch a project the caller can see.
    pub async fn get(&self, principal: &Principal, id: &ProjectId) -> ServiceResult<Project> {
        authorize_project(&self.ctx, principal, id, ProjectNeed::Read, "project.get").await
    }

    /// Projects owned by the caller.
    pub async fn list(
        &self,
        principal: &Principal,
        page: &PageRequest,
    ) -> ServiceResult<Page<Project>> {
        Ok(self
            .ctx
            .ports
            .projects
            .list_by_owner(&principal.user_id, page)
            .await?)
    }

    /// Update mutable fields.
    pub async fn update(
        &self,
        principal: &Principal,
        id: &ProjectId,
        patch: ProjectPatch,
    ) -> ServiceResult<Project> {
        let cmd = self.ctx.command(principal, "project.update");
        self.ctx
            .traced(&cmd, None, async {
                let mut project = authorize_project(
                    &self.ctx,
                    principal,
                    id,
                    ProjectNeed::Write,
                    "project.update",
                )
                .await?;
                if let Some(name) = patch.name {
                    // Reuse the domain validation of `Project::new`.
                    Project::new(&name, project.owner_id, None, self.ctx.now())?;
                    project.name = name;
                }
                if let Some(url) = patch.repository_url {
                    Project::new(
                        &project.name,
                        project.owner_id,
                        Some(url.clone()),
                        self.ctx.now(),
                    )?;
                    project.repository_url = Some(url);
                }
                if let Some(d) = patch.description {
                    project.description = d;
                }
                if let Some(b) = patch.default_branch {
                    project.default_branch = Some(b);
                }
                project.updated_at = self.ctx.now();
                self.ctx.ports.projects.update(project.clone()).await?;
                Ok(project)
            })
            .await
    }

    /// Delete a project. Refused while workspaces or sessions exist (history
    /// is never dropped as a side effect).
    pub async fn delete(&self, principal: &Principal, id: &ProjectId) -> ServiceResult<()> {
        let cmd = self.ctx.command(principal, "project.delete");
        self.ctx
            .traced(&cmd, None, async {
                authorize_project(
                    &self.ctx,
                    principal,
                    id,
                    ProjectNeed::Admin,
                    "project.delete",
                )
                .await?;
                let workspaces = self
                    .ctx
                    .ports
                    .workspaces
                    .list_by_project(id, &PageRequest::first(1))
                    .await?;
                if !workspaces.items.is_empty() {
                    return Err(ServiceError::conflict("project still has workspaces"));
                }
                let sessions = self
                    .ctx
                    .ports
                    .sessions
                    .list(&SessionQuery {
                        filter: SessionFilter {
                            project_id: Some(*id),
                            archived: ArchivedFilter::Include,
                            ..SessionFilter::default()
                        },
                        page: PageRequest::first(1),
                        ..SessionQuery::default()
                    })
                    .await?;
                if !sessions.items.is_empty() {
                    return Err(ServiceError::conflict("project still has sessions"));
                }
                self.ctx.ports.projects.delete(id).await?;
                Ok(())
            })
            .await
    }
}

/// Fields for creating a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateWorkspace {
    /// Display name.
    pub name: String,
    /// Where the files come from.
    pub source: WorkspaceSource,
    /// Preferred executor.
    pub executor_id: Option<ExecutorId>,
    /// Environment configuration.
    pub environment: EnvironmentConfiguration,
}

/// Workspace use cases.
#[derive(Debug, Clone)]
pub struct WorkspaceService {
    ctx: Arc<ServiceContext>,
}

impl WorkspaceService {
    /// New service over `ctx`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self { ctx }
    }

    /// Provision a workspace and record it.
    pub async fn create(
        &self,
        principal: &Principal,
        project_id: &ProjectId,
        req: CreateWorkspace,
    ) -> ServiceResult<Workspace> {
        let cmd = self.ctx.command(principal, "workspace.create");
        self.ctx
            .traced(&cmd, None, async {
                let project = authorize_project(
                    &self.ctx,
                    principal,
                    project_id,
                    ProjectNeed::Write,
                    "workspace.create",
                )
                .await?;
                // Validate the record shape before touching the disk.
                Workspace::new(
                    project.id,
                    &req.name,
                    req.source.kind(),
                    "/placeholder",
                    self.ctx.now(),
                )?;
                let provision = self
                    .ctx
                    .collab
                    .workspace_ops
                    .provision(&project, &req.name, &req.source)
                    .await?;
                let mut ws = Workspace::new(
                    project.id,
                    &req.name,
                    req.source.kind(),
                    provision.working_directory,
                    self.ctx.now(),
                )?;
                ws.repository_root = provision.repository_root;
                ws.git_branch = provision.git_branch;
                ws.git_worktree_id = provision.git_worktree_id;
                ws.executor_id = req.executor_id;
                ws.environment = req.environment;
                ws.validate()?;
                if let Err(e) = self.ctx.ports.workspaces.create(ws.clone()).await {
                    // Compensate: do not leave an unrecorded directory behind.
                    if let Err(cleanup) = self.ctx.collab.workspace_ops.remove(&ws, false).await {
                        tracing::warn!(
                            component = "application",
                            operation = "workspace.create",
                            error = %cleanup,
                            "compensating workspace removal failed"
                        );
                    }
                    return Err(e.into());
                }
                Ok(ws)
            })
            .await
    }

    /// Fetch a workspace of a project the caller can see.
    pub async fn get(&self, principal: &Principal, id: &WorkspaceId) -> ServiceResult<Workspace> {
        let ws = self.ctx.ports.workspaces.get(id).await?;
        authorize_project(
            &self.ctx,
            principal,
            &ws.project_id,
            ProjectNeed::Read,
            "workspace.get",
        )
        .await
        .map_err(|e| {
            if e.kind() == super::ErrorKind::NotFound {
                ServiceError::not_found("workspace", id)
            } else {
                e
            }
        })?;
        Ok(ws)
    }

    /// Workspaces of a project.
    pub async fn list(
        &self,
        principal: &Principal,
        project_id: &ProjectId,
        page: &PageRequest,
    ) -> ServiceResult<Page<Workspace>> {
        authorize_project(
            &self.ctx,
            principal,
            project_id,
            ProjectNeed::Read,
            "workspace.list",
        )
        .await?;
        Ok(self
            .ctx
            .ports
            .workspaces
            .list_by_project(project_id, page)
            .await?)
    }

    /// Remove the workspace directory and its record. Refused while sessions
    /// reference it. `discard_changes` must be explicit.
    pub async fn remove(
        &self,
        principal: &Principal,
        id: &WorkspaceId,
        discard_changes: bool,
    ) -> ServiceResult<()> {
        let cmd = self.ctx.command(principal, "workspace.remove");
        self.ctx
            .traced(&cmd, None, async {
                let ws = self.ctx.ports.workspaces.get(id).await?;
                authorize_project(
                    &self.ctx,
                    principal,
                    &ws.project_id,
                    ProjectNeed::Write,
                    "workspace.remove",
                )
                .await?;
                let users = self
                    .ctx
                    .ports
                    .sessions
                    .list(&SessionQuery {
                        filter: SessionFilter {
                            workspace_id: Some(*id),
                            archived: ArchivedFilter::Include,
                            ..SessionFilter::default()
                        },
                        page: PageRequest::first(1),
                        ..SessionQuery::default()
                    })
                    .await?;
                if !users.items.is_empty() {
                    return Err(ServiceError::conflict("workspace is used by sessions"));
                }
                self.ctx
                    .collab
                    .workspace_ops
                    .remove(&ws, discard_changes)
                    .await?;
                self.ctx.ports.workspaces.delete(id).await?;
                Ok(())
            })
            .await
    }
}
