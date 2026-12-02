//! Agent definitions: the [`AgentCatalog`] port and the read use case behind
//! `agent.definitions.list`.
//!
//! Definitions come from three sources (built-in, the user's directories,
//! the workspace's project directories); loading, precedence and trust are
//! the adapter's job (`craft-daemon::agent_definitions`). This module only
//! defines the shape the control plane consumes:
//!
//! * the **listing** for clients (`/agents`, the hub's Tab popup);
//! * **resolution** of a `subagent_type` / `agent_id` at spawn time. The
//!   resolved [`AgentDefinition`] is snapshotted onto the child session
//!   ([`SessionConfig::agent_definition`](craft_domain::entities::SessionConfig)),
//!   so the child keeps the tool set and prompt of its first run even if the
//!   file changes or the daemon restarts (Claude Code A42), and a remote
//!   worker never reads the control plane's filesystem.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use craft_domain::authz::Operation;
use craft_domain::entities::AgentDefinition;
use craft_domain::ids::SessionId;
use serde::Serialize;

use super::context::ServiceContext;
use super::error::ServiceResult;
use super::principal::Principal;

/// Where a definition was loaded from (precedence: project > user > built-in
/// in a trusted workspace).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSource {
    /// Compiled into craft.
    Builtin,
    /// The user's directory (`~/.claude/agents`, `~/.agents/agents`).
    User,
    /// The workspace (`.claude/agents`, `.agents/agents`).
    Project,
}

impl AgentSource {
    /// Wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::User => "user",
            Self::Project => "project",
        }
    }
}

/// One definition as the catalog sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogAgent {
    /// The definition (body = system prompt).
    pub definition: AgentDefinition,
    /// Source.
    pub source: AgentSource,
    /// File it was read from (`None` for built-ins).
    pub path: Option<PathBuf>,
    /// False for a project definition of an untrusted workspace. Untrusted
    /// definitions never shadow a user or built-in one and are clamped to
    /// read-only tools.
    pub trusted: bool,
}

/// A loader problem, safe to show to a client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogDiagnostic {
    /// `error`, `warning` or `note`.
    pub severity: String,
    /// Stable code (`invalid_yaml`, `unknown_tool`, `shadow_refused`, ...).
    pub code: String,
    /// File, when there is one.
    pub path: Option<PathBuf>,
    /// Message.
    pub message: String,
}

/// Every definition visible from one workspace.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentCatalogListing {
    /// The effective definitions (one per name), in name order.
    pub agents: Vec<CatalogAgent>,
    /// Definitions hidden by a higher-precedence one (or refused).
    pub shadowed: Vec<CatalogAgent>,
    /// Loader problems.
    pub diagnostics: Vec<CatalogDiagnostic>,
    /// Whether the workspace's project definitions are trusted.
    pub workspace_trusted: bool,
}

impl AgentCatalogListing {
    /// The definition named `name`: an exact match first, then a unique
    /// ASCII-case-insensitive one (`Explore` finds `explore`).
    #[must_use]
    pub fn resolve(&self, name: &str) -> Option<&CatalogAgent> {
        if let Some(a) = self
            .agents
            .iter()
            .find(|a| a.definition.id.as_str() == name)
        {
            return Some(a);
        }
        let mut it = self
            .agents
            .iter()
            .filter(|a| a.definition.id.as_str().eq_ignore_ascii_case(name));
        match (it.next(), it.next()) {
            (Some(a), None) => Some(a),
            _ => None,
        }
    }

    /// The effective names.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.agents
            .iter()
            .map(|a| a.definition.id.to_string())
            .collect()
    }
}

/// Loads agent definitions (adapter in the composition root).
#[async_trait]
pub trait AgentCatalog: Send + Sync + fmt::Debug {
    /// Every definition visible from `workspace_root` (`None`: built-in and
    /// user definitions only). Never fails: unreadable files become
    /// diagnostics.
    async fn list(&self, workspace_root: Option<&Path>) -> AgentCatalogListing;
}

/// A catalog with no definitions (tests, embedders without a loader).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoAgentCatalog;

#[async_trait]
impl AgentCatalog for NoAgentCatalog {
    async fn list(&self, _workspace_root: Option<&Path>) -> AgentCatalogListing {
        AgentCatalogListing::default()
    }
}

/// Read use case: the definitions visible to a session.
#[derive(Debug, Clone)]
pub struct AgentCatalogService {
    ctx: Arc<ServiceContext>,
}

impl AgentCatalogService {
    /// New service over `ctx` (the catalog is `ctx.agents`).
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self { ctx }
    }

    /// Definitions visible from `session`'s workspace (authorized `get` on
    /// the session), or built-in and user ones when `session` is `None`.
    pub async fn list(
        &self,
        principal: &Principal,
        session: Option<&SessionId>,
    ) -> ServiceResult<AgentCatalogListing> {
        let root = match session {
            Some(id) => {
                let (s, _) = self
                    .ctx
                    .authorize_session(principal, id, Operation::Get)
                    .await?;
                Some(self.workspace_root(&s.value.workspace_id).await?)
            }
            None => None,
        };
        Ok(self.ctx.agents.list(root.as_deref()).await)
    }

    /// The directory a workspace's project definitions are read from.
    pub(crate) async fn workspace_root(
        &self,
        workspace: &craft_domain::ids::WorkspaceId,
    ) -> ServiceResult<PathBuf> {
        workspace_root(&self.ctx, workspace).await
    }
}

/// The directory a workspace's project definitions are read from: the
/// repository root when known, else the working directory.
pub(crate) async fn workspace_root(
    ctx: &ServiceContext,
    workspace: &craft_domain::ids::WorkspaceId,
) -> ServiceResult<PathBuf> {
    let ws = ctx.ports.workspaces.get(workspace).await?;
    Ok(PathBuf::from(
        ws.repository_root
            .clone()
            .unwrap_or_else(|| ws.working_directory.clone()),
    ))
}
