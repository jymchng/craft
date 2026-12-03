//! Agentic memory: durable, revisioned notes written by the model or the user
//! (WP12, `docs/architecture/memory.md`).
//!
//! A [`MemoryEntry`] is its own aggregate. It is **not** a transcript item and
//! **not** an event: it outlives the session that wrote it, is shared by every
//! session that resolves its [`MemoryScope`], and changes through explicit
//! revisions. Every revision is kept ([`MemoryRevision`]); a delete is a
//! tombstone revision, never a hard delete. Every change also gets a global,
//! monotonic `change_seq` in the memory change feed ([`MemoryChange`]), which is
//! the durable cursor for consumers that are not bound to one session.
//!
//! This module holds the data model and its structural invariants only:
//! names are slugs, descriptions are one bounded line, links and claims are
//! normalised so that equal content hashes equally. Size limits, secret
//! rejection and markup neutralisation are policy and live in `craft-memory`
//! (they are configurable; the domain is not).

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::errors::{DomainResult, ValidationError};
use crate::ids::{MemoryId, ProjectId, SessionId, ToolExecutionId, TurnId, UserId, WorkspaceId};
use crate::names::{AgentId, ToolId};

/// Longest [`MemoryName`], in bytes (it is ASCII).
pub const MAX_MEMORY_NAME_LEN: usize = 64;

/// Longest memory description, in characters. The description is the one-line
/// hook shown in the memory index; it must carry the discriminating fact.
pub const MAX_MEMORY_DESCRIPTION_CHARS: usize = 200;

/// Longest single claim value, in bytes.
pub const MAX_CLAIM_VALUE_LEN: usize = 512;

// ---- name ----------------------------------------------------------------------------------

/// The name of a memory entry: a slug `[a-z0-9-]{1,64}` that starts and ends
/// with a letter or digit and has no `--`. Unique among the **active** entries
/// of one scope; a deleted entry's name can be reused.
///
/// Names are the only handle the model has on an entry (`[[name]]` links,
/// `memory view name`), so there are no paths and no path traversal.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MemoryName(String);

impl MemoryName {
    /// Validate and construct.
    pub fn new(value: impl Into<String>) -> Result<Self, ValidationError> {
        let value = value.into();
        validate_memory_name(&value)?;
        Ok(Self(value))
    }

    /// Borrow the slug.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn validate_memory_name(s: &str) -> Result<(), ValidationError> {
    const FIELD: &str = "memory_name";
    if s.is_empty() {
        return Err(ValidationError::new(FIELD, "must not be empty"));
    }
    if s.len() > MAX_MEMORY_NAME_LEN {
        return Err(ValidationError::new(
            FIELD,
            format!("must be at most {MAX_MEMORY_NAME_LEN} characters"),
        ));
    }
    if let Some(bad) = s
        .chars()
        .find(|c| !(c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-'))
    {
        return Err(ValidationError::new(
            FIELD,
            format!("contains disallowed character {bad:?} (use a-z, 0-9 and -)"),
        ));
    }
    if s.starts_with('-') || s.ends_with('-') {
        return Err(ValidationError::new(
            FIELD,
            "must start and end with a letter or digit",
        ));
    }
    if s.contains("--") {
        return Err(ValidationError::new(FIELD, "must not contain `--`"));
    }
    Ok(())
}

impl fmt::Display for MemoryName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for MemoryName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MemoryName({:?})", self.0)
    }
}

impl AsRef<str> for MemoryName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl FromStr for MemoryName {
    type Err = ValidationError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl Serialize for MemoryName {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for MemoryName {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::new(s).map_err(serde::de::Error::custom)
    }
}

// ---- type ----------------------------------------------------------------------------------

/// What a memory is about. The four types of Claude Code's auto memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryType {
    /// The user: role, expertise, preferences.
    User,
    /// Guidance the user gave about how to work ("rule, Why, How to apply").
    Feedback,
    /// The project: decisions, conventions, state not derivable from the repository.
    Project,
    /// Pointers to external resources (dashboards, documents, tickets).
    Reference,
}

impl MemoryType {
    /// Every type, in a fixed order.
    pub const ALL: [Self; 4] = [Self::User, Self::Feedback, Self::Project, Self::Reference];

    /// Wire and storage name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Feedback => "feedback",
            Self::Project => "project",
            Self::Reference => "reference",
        }
    }

    /// Parse the wire name.
    pub fn parse(s: &str) -> Result<Self, ValidationError> {
        Self::ALL
            .into_iter()
            .find(|t| t.as_str() == s)
            .ok_or_else(|| ValidationError::new("memory_type", format!("unknown type {s:?}")))
    }

    /// The scope a new entry of this type goes to when the writer does not
    /// choose one: `user` entries are user-wide, everything else is per project.
    #[must_use]
    pub const fn default_scope_kind(self) -> MemoryScopeKind {
        match self {
            Self::User => MemoryScopeKind::User,
            Self::Feedback | Self::Project | Self::Reference => MemoryScopeKind::Project,
        }
    }
}

impl fmt::Display for MemoryType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// ---- scope ---------------------------------------------------------------------------------

/// The kind of a [`MemoryScope`]. The declaration order is the **precedence**
/// order used by the index (`user`, `project`, `workspace`, `session`, `agent`),
/// so `Ord` sorts by precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScopeKind {
    /// Every project of one user.
    User,
    /// Every workspace, worktree and session of one project.
    Project,
    /// Sessions on one checkout, directory or executor.
    Workspace,
    /// One session and its descendants.
    Session,
    /// Sessions running one agent profile (additive to the others).
    Agent,
}

impl MemoryScopeKind {
    /// Every kind, in precedence order.
    pub const ALL: [Self; 5] = [
        Self::User,
        Self::Project,
        Self::Workspace,
        Self::Session,
        Self::Agent,
    ];

    /// Wire and storage name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
            Self::Workspace => "workspace",
            Self::Session => "session",
            Self::Agent => "agent",
        }
    }

    /// Parse the wire name.
    pub fn parse(s: &str) -> Result<Self, ValidationError> {
        Self::ALL
            .into_iter()
            .find(|k| k.as_str() == s)
            .ok_or_else(|| ValidationError::new("memory_scope", format!("unknown scope {s:?}")))
    }
}

impl fmt::Display for MemoryScopeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Who an `agent`-scoped memory is shared by: the agent profile's memory is
/// either user-wide or per project (Claude Code's `memory: user | project`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum AgentMemoryOwner {
    /// Shared by every project of the user.
    User(UserId),
    /// Shared by every session of the project.
    Project(ProjectId),
}

/// Where a memory lives and who shares it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MemoryScope {
    /// User-wide.
    User {
        /// Owner.
        user_id: UserId,
    },
    /// Project-wide.
    Project {
        /// Owner.
        project_id: ProjectId,
    },
    /// One workspace.
    Workspace {
        /// Owner.
        workspace_id: WorkspaceId,
    },
    /// One session (and its descendants).
    Session {
        /// Owner.
        session_id: SessionId,
    },
    /// One agent profile, user-wide or per project.
    Agent {
        /// Agent profile name.
        agent: AgentId,
        /// Who shares the agent's memory.
        owner: AgentMemoryOwner,
    },
}

impl MemoryScope {
    /// The scope kind.
    #[must_use]
    pub const fn kind(&self) -> MemoryScopeKind {
        match self {
            Self::User { .. } => MemoryScopeKind::User,
            Self::Project { .. } => MemoryScopeKind::Project,
            Self::Workspace { .. } => MemoryScopeKind::Workspace,
            Self::Session { .. } => MemoryScopeKind::Session,
            Self::Agent { .. } => MemoryScopeKind::Agent,
        }
    }

    /// The owner key used by storage and the change feed: the owner's prefixed
    /// id, or `<owner id>/<agent>` for the agent scope. Together with
    /// [`kind`](Self::kind) it identifies the scope; [`from_key`](Self::from_key)
    /// is its inverse.
    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Self::User { user_id } => user_id.to_string(),
            Self::Project { project_id } => project_id.to_string(),
            Self::Workspace { workspace_id } => workspace_id.to_string(),
            Self::Session { session_id } => session_id.to_string(),
            Self::Agent { agent, owner } => {
                let owner = match owner {
                    AgentMemoryOwner::User(u) => u.to_string(),
                    AgentMemoryOwner::Project(p) => p.to_string(),
                };
                format!("{owner}/{agent}")
            }
        }
    }

    /// Rebuild a scope from its kind and [`key`](Self::key).
    pub fn from_key(kind: MemoryScopeKind, key: &str) -> Result<Self, ValidationError> {
        let bad = |what: &str| ValidationError::new("memory_scope", format!("invalid {what} key"));
        Ok(match kind {
            MemoryScopeKind::User => Self::User {
                user_id: key.parse().map_err(|_| bad("user"))?,
            },
            MemoryScopeKind::Project => Self::Project {
                project_id: key.parse().map_err(|_| bad("project"))?,
            },
            MemoryScopeKind::Workspace => Self::Workspace {
                workspace_id: key.parse().map_err(|_| bad("workspace"))?,
            },
            MemoryScopeKind::Session => Self::Session {
                session_id: key.parse().map_err(|_| bad("session"))?,
            },
            MemoryScopeKind::Agent => {
                let (owner, agent) = key.split_once('/').ok_or_else(|| bad("agent"))?;
                let owner = if owner.starts_with(UserId::PREFIX) {
                    AgentMemoryOwner::User(owner.parse().map_err(|_| bad("agent owner"))?)
                } else {
                    AgentMemoryOwner::Project(owner.parse().map_err(|_| bad("agent owner"))?)
                };
                Self::Agent {
                    agent: AgentId::new(agent)?,
                    owner,
                }
            }
        })
    }
}

impl fmt::Display for MemoryScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.kind(), self.key())
    }
}

/// The scopes whose memories apply to one session, resolved by the control
/// plane. Every session of a project resolves the same `user`, `project` and
/// `workspace` scopes (every session is equivalent); `sessions` is the session
/// and its ancestors (a session scope is visible to its descendants), and
/// `agent` is **added** when the session's profile declares agent memory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplicableScopes {
    /// The session's user.
    #[serde(default)]
    pub user: Option<UserId>,
    /// The session's project.
    #[serde(default)]
    pub project: Option<ProjectId>,
    /// The session's workspace.
    #[serde(default)]
    pub workspace: Option<WorkspaceId>,
    /// The session first, then its ancestors up to the root.
    #[serde(default)]
    pub sessions: Vec<SessionId>,
    /// The agent scope of the session's profile, when it declares one.
    #[serde(default)]
    pub agent: Option<(AgentId, AgentMemoryOwner)>,
}

impl ApplicableScopes {
    /// The concrete scopes, in precedence order (user, project, workspace,
    /// sessions, agent).
    #[must_use]
    pub fn scopes(&self) -> Vec<MemoryScope> {
        let mut out = Vec::with_capacity(4 + self.sessions.len());
        if let Some(user_id) = self.user {
            out.push(MemoryScope::User { user_id });
        }
        if let Some(project_id) = self.project {
            out.push(MemoryScope::Project { project_id });
        }
        if let Some(workspace_id) = self.workspace {
            out.push(MemoryScope::Workspace { workspace_id });
        }
        for session_id in &self.sessions {
            out.push(MemoryScope::Session {
                session_id: *session_id,
            });
        }
        if let Some((agent, owner)) = &self.agent {
            out.push(MemoryScope::Agent {
                agent: agent.clone(),
                owner: *owner,
            });
        }
        out
    }

    /// The concrete scope of `kind` a writer gets when it names only the kind
    /// (`session` means the session itself, not an ancestor).
    #[must_use]
    pub fn scope_of(&self, kind: MemoryScopeKind) -> Option<MemoryScope> {
        match kind {
            MemoryScopeKind::User => self.user.map(|user_id| MemoryScope::User { user_id }),
            MemoryScopeKind::Project => self
                .project
                .map(|project_id| MemoryScope::Project { project_id }),
            MemoryScopeKind::Workspace => self
                .workspace
                .map(|workspace_id| MemoryScope::Workspace { workspace_id }),
            MemoryScopeKind::Session => {
                self.sessions
                    .first()
                    .map(|session_id| MemoryScope::Session {
                        session_id: *session_id,
                    })
            }
            MemoryScopeKind::Agent => {
                self.agent
                    .as_ref()
                    .map(|(agent, owner)| MemoryScope::Agent {
                        agent: agent.clone(),
                        owner: *owner,
                    })
            }
        }
    }

    /// Whether `scope` is one of [`scopes`](Self::scopes).
    #[must_use]
    pub fn contains(&self, scope: &MemoryScope) -> bool {
        match scope {
            MemoryScope::User { user_id } => self.user == Some(*user_id),
            MemoryScope::Project { project_id } => self.project == Some(*project_id),
            MemoryScope::Workspace { workspace_id } => self.workspace == Some(*workspace_id),
            MemoryScope::Session { session_id } => self.sessions.contains(session_id),
            MemoryScope::Agent { agent, owner } => self
                .agent
                .as_ref()
                .is_some_and(|(a, o)| a == agent && o == owner),
        }
    }
}

// ---- links and claims ----------------------------------------------------------------------

/// Status of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    /// Indexed, recallable, name reserved in its scope.
    Active,
    /// Tombstone: hidden from the index and search; history kept; name free.
    Deleted,
}

impl MemoryStatus {
    /// Wire and storage name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Deleted => "deleted",
        }
    }

    /// Parse the wire name.
    pub fn parse(s: &str) -> Result<Self, ValidationError> {
        match s {
            "active" => Ok(Self::Active),
            "deleted" => Ok(Self::Deleted),
            _ => Err(ValidationError::new(
                "memory_status",
                format!("unknown status {s:?}"),
            )),
        }
    }
}

/// How one memory relates to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkRelation {
    /// See also (every `[[name]]` in a body).
    Related,
    /// This entry replaces the target.
    Supersedes,
    /// This entry disagrees with the target.
    Contradicts,
}

impl LinkRelation {
    /// Wire and storage name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Related => "related",
            Self::Supersedes => "supersedes",
            Self::Contradicts => "contradicts",
        }
    }

    /// Parse the wire name.
    pub fn parse(s: &str) -> Result<Self, ValidationError> {
        match s {
            "related" => Ok(Self::Related),
            "supersedes" => Ok(Self::Supersedes),
            "contradicts" => Ok(Self::Contradicts),
            _ => Err(ValidationError::new(
                "link_relation",
                format!("unknown relation {s:?}"),
            )),
        }
    }
}

/// Where a link came from: a `[[name]]` in the body (recomputed on every body
/// change) or an explicit `link` command (kept until `unlink`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkSource {
    /// Parsed from the body.
    Body,
    /// Added explicitly.
    Explicit,
}

/// An edge from one memory to a name. The target need not exist yet (a
/// `[[name]]` naming a future memory is fine); it resolves in the reader's
/// applicable scopes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MemoryLink {
    /// Target name.
    pub to: MemoryName,
    /// Relation.
    pub relation: LinkRelation,
    /// Origin of the edge.
    pub source: LinkSource,
}

/// What a claim names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimKind {
    /// A workspace-relative path (`src/lib.rs`).
    Path,
    /// A code identifier or flag (`build_helper`, `--no-verify`).
    Symbol,
}

impl ClaimKind {
    /// Wire and storage name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Symbol => "symbol",
        }
    }

    /// Parse the wire name.
    pub fn parse(s: &str) -> Result<Self, ValidationError> {
        match s {
            "path" => Ok(Self::Path),
            "symbol" => Ok(Self::Symbol),
            _ => Err(ValidationError::new(
                "claim_kind",
                format!("unknown claim kind {s:?}"),
            )),
        }
    }
}

/// A checkable statement extracted from a body: "this path / symbol exists".
/// Claims are verified against the workspace when an entry is recalled; a
/// failed check annotates the entry and never changes it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MemoryClaim {
    /// Kind.
    pub kind: ClaimKind,
    /// The path or symbol, as written.
    pub value: String,
}

impl MemoryClaim {
    /// Validate and construct.
    pub fn new(kind: ClaimKind, value: impl Into<String>) -> DomainResult<Self> {
        let value = value.into();
        if value.is_empty() || value.len() > MAX_CLAIM_VALUE_LEN {
            return Err(ValidationError::new(
                "claim",
                format!("must be 1 to {MAX_CLAIM_VALUE_LEN} bytes"),
            )
            .into());
        }
        if value.chars().any(char::is_control) {
            return Err(
                ValidationError::new("claim", "must not contain control characters").into(),
            );
        }
        Ok(Self { kind, value })
    }
}

/// Result of checking one claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimCheckResult {
    /// The path or symbol was found.
    Found,
    /// It was not found.
    Missing,
    /// The path resolves outside the workspace (never followed).
    OutsideWorkspace,
    /// The check could not run (executor unavailable, read error).
    Unchecked,
}

impl ClaimCheckResult {
    /// Wire and storage name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Found => "found",
            Self::Missing => "missing",
            Self::OutsideWorkspace => "outside_workspace",
            Self::Unchecked => "unchecked",
        }
    }

    /// Parse the wire name.
    pub fn parse(s: &str) -> Result<Self, ValidationError> {
        match s {
            "found" => Ok(Self::Found),
            "missing" => Ok(Self::Missing),
            "outside_workspace" => Ok(Self::OutsideWorkspace),
            "unchecked" => Ok(Self::Unchecked),
            _ => Err(ValidationError::new(
                "claim_check",
                format!("unknown result {s:?}"),
            )),
        }
    }

    /// Whether the result makes the entry suspect.
    #[must_use]
    pub const fn is_failure(self) -> bool {
        matches!(self, Self::Missing | Self::OutsideWorkspace)
    }
}

/// The latest check of one claim of one revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryClaimCheck {
    /// The claim.
    pub claim: MemoryClaim,
    /// Outcome.
    pub result: ClaimCheckResult,
    /// When it was checked.
    pub checked_at: DateTime<Utc>,
}

// ---- origin --------------------------------------------------------------------------------

/// Who wrote a revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryActor {
    /// The model, through the `memory` tool.
    Model,
    /// A person, through a client (`/remember`, `/memory`, CLI).
    User,
    /// `memory.import` of an exported directory.
    Import,
}

impl MemoryActor {
    /// Wire and storage name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::User => "user",
            Self::Import => "import",
        }
    }

    /// Parse the wire name.
    pub fn parse(s: &str) -> Result<Self, ValidationError> {
        match s {
            "model" => Ok(Self::Model),
            "user" => Ok(Self::User),
            "import" => Ok(Self::Import),
            _ => Err(ValidationError::new(
                "memory_actor",
                format!("unknown actor {s:?}"),
            )),
        }
    }
}

/// Provenance of a revision. `tainted_by` names the untrusted-output tools the
/// writing turn had used before the write (`http.fetch`, an MCP tool, ...), so
/// viewers can show that a memory may derive from injected content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryOrigin {
    /// Writer.
    pub actor: MemoryActor,
    /// Session that wrote it.
    #[serde(default)]
    pub session_id: Option<SessionId>,
    /// Turn that wrote it.
    #[serde(default)]
    pub turn_id: Option<TurnId>,
    /// Tool execution that wrote it.
    #[serde(default)]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Untrusted-output tools used by the writing turn (sorted, unique).
    #[serde(default)]
    pub tainted_by: Vec<ToolId>,
}

impl MemoryOrigin {
    /// An origin with only an actor.
    #[must_use]
    pub const fn new(actor: MemoryActor) -> Self {
        Self {
            actor,
            session_id: None,
            turn_id: None,
            tool_execution_id: None,
            tainted_by: Vec::new(),
        }
    }

    /// Set the session.
    #[must_use]
    pub const fn in_session(mut self, session_id: SessionId) -> Self {
        self.session_id = Some(session_id);
        self
    }

    /// Set the turn and tool execution.
    #[must_use]
    pub const fn from_tool(mut self, turn_id: TurnId, tool_execution_id: ToolExecutionId) -> Self {
        self.turn_id = Some(turn_id);
        self.tool_execution_id = Some(tool_execution_id);
        self
    }

    /// Set the taint list (sorted and de-duplicated).
    #[must_use]
    pub fn tainted_by(mut self, mut tools: Vec<ToolId>) -> Self {
        tools.sort();
        tools.dedup();
        self.tainted_by = tools;
        self
    }

    /// Whether the writing turn had read untrusted tool output.
    #[must_use]
    pub fn is_tainted(&self) -> bool {
        !self.tainted_by.is_empty()
    }
}

// ---- content -------------------------------------------------------------------------------

/// The content of one revision: everything the model reads and writes.
///
/// Construct with [`MemoryContent::new`], which validates the description and
/// normalises links and claims (sorted, unique) so that equal content has an
/// equal [`content_sha256`](Self::content_sha256). Policy checks (size limits,
/// secrets, markup) happen before, in `craft-memory`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryContent {
    /// Slug, unique among active entries of the scope.
    pub name: MemoryName,
    /// Type.
    #[serde(rename = "type")]
    pub memory_type: MemoryType,
    /// One-line index hook.
    pub description: String,
    /// Markdown body.
    pub body: String,
    /// Edges (body `[[links]]` and explicit ones).
    #[serde(default)]
    pub links: Vec<MemoryLink>,
    /// Checkable claims extracted from the body.
    #[serde(default)]
    pub claims: Vec<MemoryClaim>,
}

impl MemoryContent {
    /// Validate and normalise.
    pub fn new(
        name: MemoryName,
        memory_type: MemoryType,
        description: impl Into<String>,
        body: impl Into<String>,
        links: Vec<MemoryLink>,
        claims: Vec<MemoryClaim>,
    ) -> DomainResult<Self> {
        let description = description.into();
        validate_description(&description)?;
        Ok(Self {
            name,
            memory_type,
            description,
            body: body.into(),
            links: normalise_links(links),
            claims: normalise_claims(claims),
        })
    }

    /// Re-check the invariants of a value built field by field (decoded rows).
    pub fn validate(&self) -> DomainResult<()> {
        validate_description(&self.description)?;
        if self.links != normalise_links(self.links.clone()) {
            return Err(ValidationError::new("links", "must be sorted and unique").into());
        }
        if self.claims != normalise_claims(self.claims.clone()) {
            return Err(ValidationError::new("claims", "must be sorted and unique").into());
        }
        Ok(())
    }

    /// Lowercase hex SHA-256 of the canonical JSON form. Stable across
    /// processes: field order is fixed and collections are normalised.
    #[must_use]
    pub fn content_sha256(&self) -> String {
        use sha2::{Digest, Sha256};
        // Serialising plain strings, enums and vectors cannot fail.
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        let digest = Sha256::digest(&bytes);
        let mut s = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(s, "{b:02x}");
        }
        s
    }
}

fn validate_description(d: &str) -> Result<(), ValidationError> {
    const FIELD: &str = "description";
    if d.trim().is_empty() {
        return Err(ValidationError::new(FIELD, "must not be empty"));
    }
    if d.chars().count() > MAX_MEMORY_DESCRIPTION_CHARS {
        return Err(ValidationError::new(
            FIELD,
            format!("must be at most {MAX_MEMORY_DESCRIPTION_CHARS} characters"),
        ));
    }
    if d.chars().any(char::is_control) {
        return Err(ValidationError::new(
            FIELD,
            "must be one line without control characters",
        ));
    }
    if d != d.trim() {
        return Err(ValidationError::new(
            FIELD,
            "must not start or end with whitespace",
        ));
    }
    Ok(())
}

/// Sort and de-duplicate links. When the same `(to, relation)` comes from both
/// the body and an explicit command, the explicit edge wins (it survives a body
/// edit).
fn normalise_links(mut links: Vec<MemoryLink>) -> Vec<MemoryLink> {
    // Explicit sorts after Body; keep the last of each (to, relation) run.
    links.sort();
    let mut out: Vec<MemoryLink> = Vec::with_capacity(links.len());
    for link in links {
        match out.last_mut() {
            Some(prev) if prev.to == link.to && prev.relation == link.relation => *prev = link,
            _ => out.push(link),
        }
    }
    out
}

fn normalise_claims(mut claims: Vec<MemoryClaim>) -> Vec<MemoryClaim> {
    claims.sort();
    claims.dedup();
    claims
}

// ---- aggregate -----------------------------------------------------------------------------

/// One memory: the current state of an entry. The history is the list of its
/// [`MemoryRevision`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEntry {
    /// Identity (stable across renames and revisions).
    pub id: MemoryId,
    /// Scope (fixed at creation).
    pub scope: MemoryScope,
    /// Current content.
    #[serde(flatten)]
    pub content: MemoryContent,
    /// Active or tombstone.
    pub status: MemoryStatus,
    /// Current revision, starting at 1; every content or status change adds one.
    pub revision: u32,
    /// Change-feed sequence of the latest change (revision or verification).
    pub change_seq: u64,
    /// When revision 1 was written.
    pub created_at: DateTime<Utc>,
    /// When the current revision was written.
    pub modified_at: DateTime<Utc>,
    /// When a reader last confirmed the content (`memory verify --mark`).
    #[serde(default)]
    pub verified_at: Option<DateTime<Utc>>,
    /// Who wrote the current revision.
    pub origin: MemoryOrigin,
}

impl MemoryEntry {
    /// Revision 1 of a new entry and its history record. Every store builds
    /// entries through this function and [`revise`](Self::revise), so the
    /// stores agree on every derived field.
    #[must_use]
    pub fn first_revision(
        id: MemoryId,
        scope: MemoryScope,
        content: MemoryContent,
        origin: MemoryOrigin,
        at: DateTime<Utc>,
        change_seq: u64,
    ) -> (Self, MemoryRevision) {
        let revision = MemoryRevision {
            memory_id: id,
            revision: 1,
            content_sha256: content.content_sha256(),
            content: content.clone(),
            status: MemoryStatus::Active,
            change: MemoryChangeKind::Created,
            change_seq,
            origin: origin.clone(),
            reason: None,
            recorded_at: at,
        };
        let entry = Self {
            id,
            scope,
            content,
            status: MemoryStatus::Active,
            revision: 1,
            change_seq,
            created_at: at,
            modified_at: at,
            verified_at: None,
            origin,
        };
        (entry, revision)
    }

    /// The next revision (content and/or status change) and its history
    /// record. `verified_at` is cleared: a verification applies to the content
    /// it saw.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn revise(
        &self,
        content: MemoryContent,
        status: MemoryStatus,
        change: MemoryChangeKind,
        origin: MemoryOrigin,
        reason: Option<String>,
        at: DateTime<Utc>,
        change_seq: u64,
    ) -> (Self, MemoryRevision) {
        let next = self.revision.saturating_add(1);
        let revision = MemoryRevision {
            memory_id: self.id,
            revision: next,
            content_sha256: content.content_sha256(),
            content: content.clone(),
            status,
            change,
            change_seq,
            origin: origin.clone(),
            reason,
            recorded_at: at,
        };
        let entry = Self {
            id: self.id,
            scope: self.scope.clone(),
            content,
            status,
            revision: next,
            change_seq,
            created_at: self.created_at,
            modified_at: at,
            verified_at: None,
            origin,
        };
        (entry, revision)
    }

    /// The feed record of the entry's latest change.
    #[must_use]
    pub fn change_record(&self, kind: MemoryChangeKind, at: DateTime<Utc>) -> MemoryChange {
        MemoryChange {
            seq: self.change_seq,
            memory_id: self.id,
            revision: self.revision,
            kind,
            scope: self.scope.clone(),
            name: self.content.name.clone(),
            at,
        }
    }

    /// Whether the entry is indexed and recallable.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.status == MemoryStatus::Active
    }

    /// The entry as of `revision` (used to rebuild a past index).
    #[must_use]
    pub fn at_revision(&self, revision: &MemoryRevision, created_at: DateTime<Utc>) -> Self {
        Self {
            id: self.id,
            scope: self.scope.clone(),
            content: revision.content.clone(),
            status: revision.status,
            revision: revision.revision,
            change_seq: revision.change_seq,
            created_at,
            modified_at: revision.recorded_at,
            verified_at: None,
            origin: revision.origin.clone(),
        }
    }
}

/// One immutable revision of an entry. Revisions are append-only; a delete is
/// a revision with status [`MemoryStatus::Deleted`] and the previous content; a
/// restore is a new revision copying an older one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRevision {
    /// Entry.
    pub memory_id: MemoryId,
    /// Revision number (1-based, gapless per entry).
    pub revision: u32,
    /// Content at this revision.
    pub content: MemoryContent,
    /// Status at this revision.
    pub status: MemoryStatus,
    /// What kind of change produced it.
    pub change: MemoryChangeKind,
    /// [`MemoryContent::content_sha256`].
    pub content_sha256: String,
    /// Change-feed sequence assigned to it.
    pub change_seq: u64,
    /// Writer.
    pub origin: MemoryOrigin,
    /// Why (delete reason, restore source); never secret-bearing.
    #[serde(default)]
    pub reason: Option<String>,
    /// When it was written.
    pub recorded_at: DateTime<Utc>,
}

/// The kind of a change-feed entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryChangeKind {
    /// Revision 1.
    Created,
    /// Content change.
    Updated,
    /// Tombstone revision.
    Deleted,
    /// Revision copying an older one (also un-deletes).
    Restored,
    /// `verified_at` set; no new revision.
    Verified,
}

impl MemoryChangeKind {
    /// Wire and storage name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Updated => "updated",
            Self::Deleted => "deleted",
            Self::Restored => "restored",
            Self::Verified => "verified",
        }
    }

    /// Parse the wire name.
    pub fn parse(s: &str) -> Result<Self, ValidationError> {
        match s {
            "created" => Ok(Self::Created),
            "updated" => Ok(Self::Updated),
            "deleted" => Ok(Self::Deleted),
            "restored" => Ok(Self::Restored),
            "verified" => Ok(Self::Verified),
            _ => Err(ValidationError::new(
                "memory_change",
                format!("unknown change kind {s:?}"),
            )),
        }
    }
}

/// One entry of the global memory change feed. Never carries a body: consumers
/// fetch the entry (or the revision) when they need content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryChange {
    /// Global, strictly increasing sequence (gaps only where the feed was pruned).
    pub seq: u64,
    /// Entry.
    pub memory_id: MemoryId,
    /// Revision after the change.
    pub revision: u32,
    /// Kind.
    pub kind: MemoryChangeKind,
    /// Scope of the entry.
    pub scope: MemoryScope,
    /// Name of the entry after the change.
    pub name: MemoryName,
    /// When.
    pub at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn name(s: &str) -> MemoryName {
        MemoryName::new(s).unwrap()
    }

    #[test]
    fn memory_names_are_slugs() {
        for ok in ["a", "build-cmd", "x1", "a-b-c", &"a".repeat(64)] {
            assert!(MemoryName::new(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-a",
            "a-",
            "a--b",
            "A",
            "a_b",
            "a b",
            "../x",
            "a/b",
            "é",
            &"a".repeat(65),
        ] {
            assert!(MemoryName::new(bad).is_err(), "{bad:?}");
        }
        assert!(serde_json::from_str::<MemoryName>("\"Bad\"").is_err());
        assert_eq!(serde_json::to_string(&name("ok")).unwrap(), "\"ok\"");
    }

    #[test]
    fn scope_keys_round_trip() {
        let user = UserId::new();
        let project = ProjectId::new();
        let scopes = [
            MemoryScope::User { user_id: user },
            MemoryScope::Project {
                project_id: project,
            },
            MemoryScope::Workspace {
                workspace_id: WorkspaceId::new(),
            },
            MemoryScope::Session {
                session_id: SessionId::new(),
            },
            MemoryScope::Agent {
                agent: AgentId::new("review/strict").unwrap(),
                owner: AgentMemoryOwner::Project(project),
            },
            MemoryScope::Agent {
                agent: AgentId::new("reviewer").unwrap(),
                owner: AgentMemoryOwner::User(user),
            },
        ];
        for s in scopes {
            let back = MemoryScope::from_key(s.kind(), &s.key()).unwrap();
            assert_eq!(back, s);
            let json = serde_json::to_string(&s).unwrap();
            assert_eq!(serde_json::from_str::<MemoryScope>(&json).unwrap(), s);
        }
        assert!(MemoryScope::from_key(MemoryScopeKind::User, "prj_x").is_err());
        assert!(MemoryScope::from_key(MemoryScopeKind::Agent, "nope").is_err());
        assert!(MemoryScopeKind::User < MemoryScopeKind::Agent);
    }

    #[test]
    fn applicable_scopes_are_in_precedence_order_and_agent_is_additive() {
        let a = ApplicableScopes {
            user: Some(UserId::new()),
            project: Some(ProjectId::new()),
            workspace: Some(WorkspaceId::new()),
            sessions: vec![SessionId::new(), SessionId::new()],
            agent: None,
        };
        let kinds: Vec<_> = a.scopes().iter().map(MemoryScope::kind).collect();
        assert_eq!(
            kinds,
            [
                MemoryScopeKind::User,
                MemoryScopeKind::Project,
                MemoryScopeKind::Workspace,
                MemoryScopeKind::Session,
                MemoryScopeKind::Session
            ]
        );
        let mut with_agent = a.clone();
        with_agent.agent = Some((
            AgentId::new("reviewer").unwrap(),
            AgentMemoryOwner::Project(a.project.unwrap()),
        ));
        let more = with_agent.scopes();
        assert_eq!(&more[..a.scopes().len()], a.scopes().as_slice());
        assert_eq!(more.last().unwrap().kind(), MemoryScopeKind::Agent);
        assert!(with_agent.contains(more.last().unwrap()));
        assert!(!a.contains(more.last().unwrap()));
        assert_eq!(
            a.scope_of(MemoryScopeKind::Session),
            Some(MemoryScope::Session {
                session_id: a.sessions[0]
            })
        );
        assert_eq!(a.scope_of(MemoryScopeKind::Agent), None);
    }

    #[test]
    fn content_normalises_links_and_claims_and_hashes_stably() {
        let link = |to: &str, source| MemoryLink {
            to: name(to),
            relation: LinkRelation::Related,
            source,
        };
        let a = MemoryContent::new(
            name("n"),
            MemoryType::Project,
            "hook",
            "body",
            vec![
                link("b", LinkSource::Body),
                link("a", LinkSource::Body),
                link("b", LinkSource::Explicit),
            ],
            vec![
                MemoryClaim::new(ClaimKind::Path, "src/x.rs").unwrap(),
                MemoryClaim::new(ClaimKind::Path, "src/x.rs").unwrap(),
            ],
        )
        .unwrap();
        assert_eq!(a.links.len(), 2);
        assert_eq!(a.links[1].source, LinkSource::Explicit);
        assert_eq!(a.claims.len(), 1);
        a.validate().unwrap();
        let b = MemoryContent::new(
            name("n"),
            MemoryType::Project,
            "hook",
            "body",
            vec![link("b", LinkSource::Explicit), link("a", LinkSource::Body)],
            vec![MemoryClaim::new(ClaimKind::Path, "src/x.rs").unwrap()],
        )
        .unwrap();
        assert_eq!(a.content_sha256(), b.content_sha256());
        assert_eq!(a.content_sha256().len(), 64);
    }

    #[test]
    fn descriptions_are_one_bounded_line() {
        let mk = |d: &str| MemoryContent::new(name("n"), MemoryType::User, d, "", vec![], vec![]);
        assert!(mk("fine").is_ok());
        assert!(mk("").is_err());
        assert!(mk("  ").is_err());
        assert!(mk("two\nlines").is_err());
        assert!(mk(" padded").is_err());
        assert!(mk(&"x".repeat(MAX_MEMORY_DESCRIPTION_CHARS)).is_ok());
        assert!(mk(&"x".repeat(MAX_MEMORY_DESCRIPTION_CHARS + 1)).is_err());
    }

    #[test]
    fn wire_names_round_trip() {
        for t in MemoryType::ALL {
            assert_eq!(MemoryType::parse(t.as_str()).unwrap(), t);
        }
        for k in MemoryScopeKind::ALL {
            assert_eq!(MemoryScopeKind::parse(k.as_str()).unwrap(), k);
        }
        assert_eq!(MemoryType::User.default_scope_kind(), MemoryScopeKind::User);
        assert_eq!(
            MemoryType::Reference.default_scope_kind(),
            MemoryScopeKind::Project
        );
        for c in [
            MemoryChangeKind::Created,
            MemoryChangeKind::Updated,
            MemoryChangeKind::Deleted,
            MemoryChangeKind::Restored,
            MemoryChangeKind::Verified,
        ] {
            assert_eq!(MemoryChangeKind::parse(c.as_str()).unwrap(), c);
            assert_eq!(
                serde_json::to_value(c).unwrap(),
                serde_json::Value::String(c.as_str().to_owned())
            );
        }
        assert!(MemoryClaim::new(ClaimKind::Symbol, "").is_err());
        assert!(MemoryClaim::new(ClaimKind::Symbol, "a\u{7}").is_err());
    }
}
