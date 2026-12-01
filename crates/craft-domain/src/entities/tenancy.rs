//! Organization, User, Project and Workspace (PRD §5.1-5.4).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::common::{Metadata, validate_label, validate_path};
use crate::errors::{DomainResult, ValidationError};
use crate::ids::{ExecutorId, OrganizationId, ProjectId, UserId, WorkspaceId};

/// An optional organizational boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Organization {
    /// Identity.
    pub id: OrganizationId,
    /// Display name.
    pub name: String,
    /// URL-safe unique slug (`[a-z0-9-]`, 1-64 chars).
    pub slug: String,
    /// Organization-level settings.
    #[serde(default)]
    pub settings: Metadata,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Last modification time.
    pub updated_at: DateTime<Utc>,
}

impl Organization {
    /// Create an organization, validating `name` and `slug`.
    pub fn new(
        name: impl Into<String>,
        slug: impl Into<String>,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        let name = name.into();
        let slug = slug.into();
        validate_label("name", &name, 128)?;
        validate_slug(&slug)?;
        Ok(Self {
            id: OrganizationId::new(),
            name,
            slug,
            settings: Metadata::new(),
            created_at: now,
            updated_at: now,
        })
    }
}

fn validate_slug(slug: &str) -> Result<(), ValidationError> {
    let ok = !slug.is_empty()
        && slug.len() <= 64
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok {
        Ok(())
    } else {
        Err(ValidationError::new(
            "slug",
            "must be 1-64 chars of [a-z0-9-], not starting or ending with '-'",
        ))
    }
}

/// How a user was authenticated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthenticationIdentity {
    /// Identity provider, e.g. `"local"`, `"oidc:example"`.
    pub provider: String,
    /// Subject identifier at that provider.
    pub subject: String,
}

/// An authenticated actor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    /// Identity.
    pub id: UserId,
    /// Display name.
    pub name: String,
    /// Optional contact email (treated as personal data; never logged).
    #[serde(default)]
    pub email: Option<String>,
    /// Authentication identity.
    pub authentication_identity: AuthenticationIdentity,
    /// User preferences.
    #[serde(default)]
    pub preferences: Metadata,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Last modification time.
    pub updated_at: DateTime<Utc>,
}

impl User {
    /// Create a user, validating `name`.
    pub fn new(
        name: impl Into<String>,
        authentication_identity: AuthenticationIdentity,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        let name = name.into();
        validate_label("name", &name, 128)?;
        Ok(Self {
            id: UserId::new(),
            name,
            email: None,
            authentication_identity,
            preferences: Metadata::new(),
            created_at: now,
            updated_at: now,
        })
    }

    /// The implicit owner of a single-user local installation.
    pub fn local_owner(name: impl Into<String>, now: DateTime<Utc>) -> DomainResult<Self> {
        Self::new(
            name,
            AuthenticationIdentity {
                provider: "local".to_owned(),
                subject: "owner".to_owned(),
            },
            now,
        )
    }
}

/// A logical software project; may have many workspaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    /// Identity.
    pub id: ProjectId,
    /// Owning organization, if any.
    #[serde(default)]
    pub organization_id: Option<OrganizationId>,
    /// Display name.
    pub name: String,
    /// Free-text description.
    #[serde(default)]
    pub description: String,
    /// Remote repository URL (must not embed credentials).
    #[serde(default)]
    pub repository_url: Option<String>,
    /// Default branch name.
    #[serde(default)]
    pub default_branch: Option<String>,
    /// Project configuration.
    #[serde(default)]
    pub configuration: Metadata,
    /// Owning user.
    pub owner_id: UserId,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Last modification time.
    pub updated_at: DateTime<Utc>,
}

impl Project {
    /// Create a project, validating `name` and rejecting repository URLs that
    /// embed credentials (`scheme://user:pass@host`).
    pub fn new(
        name: impl Into<String>,
        owner_id: UserId,
        repository_url: Option<String>,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        let name = name.into();
        validate_label("name", &name, 128)?;
        if let Some(url) = &repository_url {
            validate_repository_url(url)?;
        }
        Ok(Self {
            id: ProjectId::new(),
            organization_id: None,
            name,
            description: String::new(),
            repository_url,
            default_branch: None,
            configuration: Metadata::new(),
            owner_id,
            created_at: now,
            updated_at: now,
        })
    }
}

fn validate_repository_url(url: &str) -> Result<(), ValidationError> {
    validate_path("repository_url", url)?;
    if let Some((_, rest)) = url.split_once("://") {
        let authority = rest.split('/').next().unwrap_or_default();
        if let Some((userinfo, _)) = authority.rsplit_once('@')
            && userinfo.contains(':')
        {
            return Err(ValidationError::new(
                "repository_url",
                "must not embed credentials; use a credential reference",
            ));
        }
    }
    Ok(())
}

/// Kind of working environment a workspace represents.
///
/// Do not assume a workspace is local.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceKind {
    /// A plain local directory.
    LocalDirectory,
    /// A Git worktree.
    GitWorktree,
    /// A directory mounted into a container.
    ContainerMount,
    /// A remote filesystem.
    RemoteFs,
    /// A cloud execution workspace.
    Cloud,
}

impl WorkspaceKind {
    /// Whether paths of this kind are interpreted on the daemon's own host.
    #[must_use]
    pub const fn is_host_local(self) -> bool {
        matches!(self, Self::LocalDirectory | Self::GitWorktree)
    }
}

/// Non-secret environment configuration of a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EnvironmentConfiguration {
    /// Non-secret variables to set for processes in this workspace.
    #[serde(default)]
    pub variables: std::collections::BTreeMap<String, String>,
    /// Names of host variables that may be passed through (allow-list).
    #[serde(default)]
    pub passthrough: Vec<String>,
}

/// An actual working environment for sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    /// Identity.
    pub id: WorkspaceId,
    /// Owning project.
    pub project_id: ProjectId,
    /// Display name.
    pub name: String,
    /// Kind of environment.
    pub kind: WorkspaceKind,
    /// Working directory, interpreted by the workspace's executor.
    pub working_directory: String,
    /// Repository root, if the workspace is inside a repository.
    #[serde(default)]
    pub repository_root: Option<String>,
    /// Checked-out branch.
    #[serde(default)]
    pub git_branch: Option<String>,
    /// Identifier of the Git worktree, if any.
    #[serde(default)]
    pub git_worktree_id: Option<String>,
    /// Executor that runs commands in this workspace.
    #[serde(default)]
    pub executor_id: Option<ExecutorId>,
    /// Non-secret environment configuration.
    #[serde(default)]
    pub environment: EnvironmentConfiguration,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Last modification time.
    pub updated_at: DateTime<Utc>,
}

impl Workspace {
    /// Create a workspace, validating name and path. A `GitWorktree` workspace
    /// must have a repository root.
    pub fn new(
        project_id: ProjectId,
        name: impl Into<String>,
        kind: WorkspaceKind,
        working_directory: impl Into<String>,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        let name = name.into();
        let working_directory = working_directory.into();
        validate_label("name", &name, 128)?;
        validate_path("working_directory", &working_directory)?;
        Ok(Self {
            id: WorkspaceId::new(),
            project_id,
            name,
            kind,
            working_directory,
            repository_root: None,
            git_branch: None,
            git_worktree_id: None,
            executor_id: None,
            environment: EnvironmentConfiguration::default(),
            created_at: now,
            updated_at: now,
        })
    }

    /// Check cross-field invariants (e.g. worktree needs a repository root).
    pub fn validate(&self) -> DomainResult<()> {
        validate_path("working_directory", &self.working_directory)?;
        if self.kind == WorkspaceKind::GitWorktree && self.repository_root.is_none() {
            return Err(ValidationError::new(
                "repository_root",
                "a git worktree workspace requires a repository root",
            )
            .into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;

    #[test]
    fn organization_slug_rules() {
        let now = test_epoch();
        assert!(Organization::new("Acme", "acme-1", now).is_ok());
        for bad in ["", "Acme", "-a", "a-", "a b", &"a".repeat(65)] {
            assert!(Organization::new("Acme", bad, now).is_err(), "{bad}");
        }
        assert!(Organization::new("  ", "ok", now).is_err());
    }

    #[test]
    fn local_owner_user() {
        let u = User::local_owner("me", test_epoch()).unwrap();
        assert_eq!(u.authentication_identity.provider, "local");
        assert!(u.email.is_none());
    }

    #[test]
    fn project_rejects_embedded_credentials() {
        let now = test_epoch();
        let owner = UserId::new();
        assert!(Project::new("p", owner, Some("https://github.com/a/b.git".into()), now).is_ok());
        assert!(Project::new("p", owner, Some("git@github.com:a/b.git".into()), now).is_ok());
        assert!(
            Project::new(
                "p",
                owner,
                Some("https://user:tok@github.com/a/b".into()),
                now
            )
            .is_err()
        );
        assert!(Project::new("p", owner, None, now).is_ok());
    }

    #[test]
    fn workspace_validation() {
        let now = test_epoch();
        let pid = ProjectId::new();
        assert!(Workspace::new(pid, "w", WorkspaceKind::LocalDirectory, "", now).is_err());
        let mut w = Workspace::new(pid, "w", WorkspaceKind::GitWorktree, "/tmp/w", now).unwrap();
        assert!(w.validate().is_err());
        w.repository_root = Some("/tmp/repo".into());
        assert!(w.validate().is_ok());
        assert!(!WorkspaceKind::Cloud.is_host_local());
        assert!(WorkspaceKind::GitWorktree.is_host_local());
    }

    #[test]
    fn workspace_kind_wire_names() {
        assert_eq!(
            serde_json::to_string(&WorkspaceKind::ContainerMount).unwrap(),
            "\"container_mount\""
        );
    }
}
