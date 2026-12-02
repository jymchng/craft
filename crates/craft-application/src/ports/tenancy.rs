//! Repositories for the tenancy hierarchy: organizations, users, projects and
//! workspaces. Deliberately minimal: craft is local-first and these records
//! change rarely.

use async_trait::async_trait;
use craft_domain::entities::{Organization, Project, User, Workspace};
use craft_domain::ids::{OrganizationId, ProjectId, UserId, WorkspaceId};

use super::error::PortResult;
use super::page::{Page, PageRequest};

/// Organizations (optional grouping of projects).
#[async_trait]
pub trait OrganizationRepo: Send + Sync {
    /// Create or replace.
    async fn put(&self, organization: Organization) -> PortResult<()>;
    /// Fetch by id.
    async fn get(&self, id: &OrganizationId) -> PortResult<Organization>;
    /// Fetch by unique slug.
    async fn find_by_slug(&self, slug: &str) -> PortResult<Option<Organization>>;
    /// List ordered by `(created_at, id)`.
    async fn list(&self, page: &PageRequest) -> PortResult<Page<Organization>>;
}

/// Users.
#[async_trait]
pub trait UserRepo: Send + Sync {
    /// Create or replace.
    async fn put(&self, user: User) -> PortResult<()>;
    /// Fetch by id.
    async fn get(&self, id: &UserId) -> PortResult<User>;
    /// Find the user bound to an authentication identity
    /// (`provider` + `subject`).
    async fn find_by_identity(&self, provider: &str, subject: &str) -> PortResult<Option<User>>;
}

/// Projects.
#[async_trait]
pub trait ProjectRepo: Send + Sync {
    /// Create; [`PortError::AlreadyExists`](super::PortError::AlreadyExists) if present.
    async fn create(&self, project: Project) -> PortResult<()>;
    /// Replace an existing project.
    async fn update(&self, project: Project) -> PortResult<()>;
    /// Fetch by id.
    async fn get(&self, id: &ProjectId) -> PortResult<Project>;
    /// Projects owned by `owner`, ordered by `(created_at, id)`.
    async fn list_by_owner(&self, owner: &UserId, page: &PageRequest) -> PortResult<Page<Project>>;
    /// Delete. Fails with [`PortError::Constraint`](super::PortError::Constraint)
    /// while workspaces or sessions still reference the project.
    async fn delete(&self, id: &ProjectId) -> PortResult<()>;
}

/// Workspaces.
#[async_trait]
pub trait WorkspaceRepo: Send + Sync {
    /// Create; the project must exist.
    async fn create(&self, workspace: Workspace) -> PortResult<()>;
    /// Replace an existing workspace.
    async fn update(&self, workspace: Workspace) -> PortResult<()>;
    /// Fetch by id.
    async fn get(&self, id: &WorkspaceId) -> PortResult<Workspace>;
    /// Workspaces of a project, ordered by `(created_at, id)`.
    async fn list_by_project(
        &self,
        project: &ProjectId,
        page: &PageRequest,
    ) -> PortResult<Page<Workspace>>;
    /// Delete. Fails with [`PortError::Constraint`](super::PortError::Constraint)
    /// while sessions still reference the workspace.
    async fn delete(&self, id: &WorkspaceId) -> PortResult<()>;
}
