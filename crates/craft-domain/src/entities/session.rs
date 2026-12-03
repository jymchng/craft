//! The Session entity (PRD §5.5, §6, §27.2).
//!
//! A session is the durable logical conversation and work context. It is
//! **not** a runtime and **not** a client connection: it exists without an
//! active runtime and is unaffected by clients attaching or detaching.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::common::{Metadata, validate_label};
use super::permission::PermissionMode;
use super::provider::ReasoningEffort;
use crate::errors::{ConflictError, DomainResult, ValidationError};
use crate::hierarchy::{DelegationLimits, SessionDepth};
use crate::ids::{ExecutorId, ProjectId, RuntimeId, SessionId, TurnId, UserId, WorkspaceId};
use crate::names::{AgentId, ModelId, ProviderId, ToolId};
use crate::sequence::{Sequence, SequenceCounter};
use crate::state::{SessionStatus, StateMachine};

/// How a session is scheduled relative to attached clients.
///
/// Foreground and background are *execution policies*, not session types or
/// statuses, and may change at any time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    /// Expected to be watched by an attached client.
    #[default]
    Foreground,
    /// Keeps running without an attached foreground interaction.
    Background,
    /// Started by a schedule.
    Scheduled,
}

/// Token, cost and duration budgets. `None` means unlimited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Budgets {
    /// Maximum total tokens.
    #[serde(default)]
    pub max_tokens: Option<u64>,
    /// Maximum cost in micro-US-dollars (1 USD = 1_000_000).
    #[serde(default)]
    pub max_cost_micro_usd: Option<u64>,
    /// Maximum wall-clock execution time in seconds.
    #[serde(default)]
    pub max_duration_secs: Option<u64>,
}

impl Budgets {
    /// Whether any limit is set.
    #[must_use]
    pub const fn is_limited(&self) -> bool {
        self.max_tokens.is_some()
            || self.max_cost_micro_usd.is_some()
            || self.max_duration_secs.is_some()
    }

    /// Whether `tokens` / `cost_micro_usd` / `elapsed_secs` exceed any limit.
    #[must_use]
    pub fn is_exceeded(&self, tokens: u64, cost_micro_usd: u64, elapsed_secs: u64) -> bool {
        self.max_tokens.is_some_and(|m| tokens > m)
            || self.max_cost_micro_usd.is_some_and(|m| cost_micro_usd > m)
            || self.max_duration_secs.is_some_and(|m| elapsed_secs > m)
    }

    /// Clamp `self` so it never exceeds `ceiling`. Used only inside one
    /// session (an agent profile's budgets against the session's own); a
    /// child session's budgets are never clamped to its parent's.
    #[must_use]
    pub fn clamp_to(self, ceiling: &Budgets) -> Budgets {
        fn min_opt(a: Option<u64>, b: Option<u64>) -> Option<u64> {
            match (a, b) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, None) => a,
                (None, b) => b,
            }
        }
        Budgets {
            max_tokens: min_opt(self.max_tokens, ceiling.max_tokens),
            max_cost_micro_usd: min_opt(self.max_cost_micro_usd, ceiling.max_cost_micro_usd),
            max_duration_secs: min_opt(self.max_duration_secs, ceiling.max_duration_secs),
        }
    }
}

/// What to do when the context window fills up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionStrategy {
    /// Fail the turn instead of dropping context.
    None,
    /// Summarize older context.
    #[default]
    Summarize,
    /// Drop the oldest context.
    Truncate,
}

/// Context management settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ContextSettings {
    /// Cap on tokens sent as context; defaults to the model's window.
    #[serde(default)]
    pub max_context_tokens: Option<u32>,
    /// Compaction strategy.
    #[serde(default)]
    pub compaction: CompactionStrategy,
}

/// Per-session allow/deny lists of tools. Deny wins over allow.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ToolPermissions {
    /// If non-empty, only these tools may be used.
    #[serde(default)]
    pub allow: Vec<ToolId>,
    /// These tools may never be used.
    #[serde(default)]
    pub deny: Vec<ToolId>,
}

impl ToolPermissions {
    /// Whether `tool` is usable under these lists.
    #[must_use]
    pub fn permits(&self, tool: &ToolId) -> bool {
        !self.deny.contains(tool) && (self.allow.is_empty() || self.allow.contains(tool))
    }
}

/// Per-session configuration overrides. Every field is optional; unset fields
/// fall back to project/global defaults.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionConfig {
    /// Model override.
    #[serde(default)]
    pub model: Option<ModelId>,
    /// Provider override.
    #[serde(default)]
    pub provider: Option<ProviderId>,
    /// Reasoning effort override.
    #[serde(default)]
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Agent profile.
    #[serde(default)]
    pub agent_profile: Option<AgentId>,
    /// The configuration profile (ADR 0031) whose values were applied to this
    /// session, as a label: the values themselves are materialised in the
    /// fields above and in the session's permission mode. Not to be confused
    /// with [`agent_profile`](Self::agent_profile). Records written before
    /// the field existed have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_profile: Option<String>,
    /// Sampling temperature (0.0..=2.0), where supported.
    #[serde(default)]
    pub temperature: Option<f32>,
    /// Tool allow/deny lists.
    #[serde(default)]
    pub tool_permissions: ToolPermissions,
    /// Execution backend.
    #[serde(default)]
    pub executor: Option<ExecutorId>,
    /// Budgets.
    #[serde(default)]
    pub budgets: Budgets,
    /// Context management.
    #[serde(default)]
    pub context: ContextSettings,
    /// Snapshot of the agent definition a delegated child runs (prompt, tool
    /// lists, model, limits), taken when the child is spawned. The runtime
    /// prefers it over its own registry, so a child keeps the definition of
    /// its first run across file edits and restarts, and remote workers
    /// never read the control plane's agent files. Set by the control plane
    /// only; not part of the wire configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_definition: Option<Box<super::agent::AgentDefinition>>,
}

impl SessionConfig {
    /// Validate value ranges.
    pub fn validate(&self) -> DomainResult<()> {
        if let Some(t) = self.temperature
            && !(t.is_finite() && (0.0..=2.0).contains(&t))
        {
            return Err(ValidationError::new("temperature", "must be within 0.0..=2.0").into());
        }
        if let Some(name) = &self.config_profile
            && !is_valid_config_profile_name(name)
        {
            return Err(ValidationError::new(
                "config_profile",
                "must be 1 to 64 letters, digits, `_` or `-`",
            )
            .into());
        }
        let b = &self.budgets;
        if b.max_tokens == Some(0)
            || b.max_cost_micro_usd == Some(0)
            || b.max_duration_secs == Some(0)
        {
            return Err(ValidationError::new("budgets", "limits must be > 0 when set").into());
        }
        if self.context.max_context_tokens == Some(0) {
            return Err(ValidationError::new("context.max_context_tokens", "must be > 0").into());
        }
        if let Some(tool) = self
            .tool_permissions
            .allow
            .iter()
            .find(|t| self.tool_permissions.deny.contains(t))
        {
            return Err(ValidationError::new(
                "tool_permissions",
                format!("tool `{tool}` is both allowed and denied"),
            )
            .into());
        }
        Ok(())
    }

    /// Fill unset fields from `base` (fields set on `self` win). A child
    /// session or fork is equivalent to its parent: it inherits what it does
    /// not set itself and is not narrowed against `base`; budgets included.
    #[must_use]
    pub fn overlay_on(self, base: &SessionConfig) -> SessionConfig {
        let own_profile = self.agent_profile.is_some();
        SessionConfig {
            model: self.model.or_else(|| base.model.clone()),
            provider: self.provider.or_else(|| base.provider.clone()),
            reasoning_effort: self.reasoning_effort.or(base.reasoning_effort),
            agent_profile: self.agent_profile.or_else(|| base.agent_profile.clone()),
            config_profile: self.config_profile.or_else(|| base.config_profile.clone()),
            temperature: self.temperature.or(base.temperature),
            tool_permissions: if self.tool_permissions == ToolPermissions::default() {
                base.tool_permissions.clone()
            } else {
                self.tool_permissions
            },
            executor: self.executor.or(base.executor),
            budgets: Budgets {
                max_tokens: self.budgets.max_tokens.or(base.budgets.max_tokens),
                max_cost_micro_usd: self
                    .budgets
                    .max_cost_micro_usd
                    .or(base.budgets.max_cost_micro_usd),
                max_duration_secs: self
                    .budgets
                    .max_duration_secs
                    .or(base.budgets.max_duration_secs),
            },
            context: if self.context == ContextSettings::default() {
                base.context
            } else {
                self.context
            },
            // A new agent profile never inherits another agent's definition.
            agent_definition: if own_profile {
                self.agent_definition
            } else {
                self.agent_definition
                    .or_else(|| base.agent_definition.clone())
            },
        }
    }
}

/// Longest configuration profile name.
pub const MAX_CONFIG_PROFILE_NAME_LEN: usize = 64;

/// Whether `name` is a valid configuration profile name
/// (`[A-Za-z0-9_-]{1,64}`, ADR 0031).
#[must_use]
pub fn is_valid_config_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_CONFIG_PROFILE_NAME_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Whether any client is currently attached. Orthogonal to execution status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentState {
    /// No client is attached.
    Detached,
    /// At least one client is attached.
    Attached,
}

/// Presentation helper combining the *separate* execution and attachment axes
/// (PRD §27.2): a session can be running and attached, or running and detached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStatusView {
    /// Execution status.
    pub status: SessionStatus,
    /// Execution mode.
    pub execution_mode: ExecutionMode,
    /// Attachment state.
    pub attachment: AttachmentState,
    /// Whether the session is archived.
    pub archived: bool,
}

impl SessionStatusView {
    /// Whether UIs should show a "background" badge: the session is active but
    /// has no attached client or is explicitly in background mode.
    #[must_use]
    pub fn shows_background_badge(&self) -> bool {
        self.status.is_active()
            && (self.attachment == AttachmentState::Detached
                || self.execution_mode == ExecutionMode::Background)
    }
}

/// Where a session's title came from.
///
/// A title a person chose is never replaced by the daemon. Records written
/// before this field existed deserialize as [`TitleSource::User`], so an
/// upgrade can never make an existing title eligible for replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleSource {
    /// Set by a person (at creation or through `session.update`), or unknown.
    #[default]
    User,
    /// The creator gave no title; the session carries the placeholder.
    Placeholder,
    /// Suggested by the daemon from the first user message.
    Suggested,
}

impl TitleSource {
    /// Stable wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Placeholder => "placeholder",
            Self::Suggested => "suggested",
        }
    }
}

/// Parameters for creating a session.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewSession {
    /// Title; defaults to `"Untitled session"`.
    pub title: Option<String>,
    /// Description.
    pub description: String,
    /// Execution mode.
    pub execution_mode: ExecutionMode,
    /// Configuration overrides.
    pub config: SessionConfig,
    /// Free-form tags.
    pub tags: Vec<String>,
}

/// The primary durable resource.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    /// Identity.
    pub id: SessionId,
    /// Owning project.
    pub project_id: ProjectId,
    /// Workspace the session works in.
    pub workspace_id: WorkspaceId,
    /// Parent session when this is a delegated child.
    #[serde(default)]
    pub parent_session_id: Option<SessionId>,
    /// Depth in the delegation tree (root = 0).
    #[serde(default)]
    pub depth: SessionDepth,
    /// Owning user.
    pub owner_id: UserId,
    /// Human-readable title.
    pub title: String,
    /// Where `title` came from (user, placeholder or daemon suggestion).
    #[serde(default)]
    pub title_source: TitleSource,
    /// Description.
    #[serde(default)]
    pub description: String,
    /// Execution status (never conflated with archival or attachment).
    pub status: SessionStatus,
    /// Execution mode.
    pub execution_mode: ExecutionMode,
    /// Permission mode the daemon enforces on every tool permission
    /// evaluation of this session. Sessions stored before the field existed
    /// read as [`PermissionMode::Default`].
    #[serde(default)]
    pub permission_mode: PermissionMode,
    /// Configuration overrides.
    #[serde(default)]
    pub config: SessionConfig,
    /// Free-form tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Free-form metadata.
    #[serde(default)]
    pub metadata: Metadata,
    /// Turn currently executing (at most one by default).
    #[serde(default)]
    pub current_turn_id: Option<TurnId>,
    /// Runtime currently assigned.
    #[serde(default)]
    pub current_runtime_id: Option<RuntimeId>,
    /// Highest event sequence persisted for this session.
    #[serde(default)]
    pub last_event_sequence: Option<Sequence>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Last modification time.
    pub updated_at: DateTime<Utc>,
    /// When the session last settled into `Completed`, `Failed` or
    /// `Cancelled`; cleared when work is queued again.
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    /// Set when archived. Archival is **not** a status.
    #[serde(default)]
    pub archived_at: Option<DateTime<Utc>>,
    /// Pending one-shot `notify_when_idle` subscriptions **on** this session
    /// (WP11). Fired and removed by the settlement reactor when the session
    /// next goes idle; bounded by the messaging configuration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub idle_watches: Vec<super::message::IdleWatch>,
}

impl Session {
    /// Create a root session in `Created` status.
    pub fn new_root(
        project_id: ProjectId,
        workspace_id: WorkspaceId,
        owner_id: UserId,
        params: NewSession,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        Self::build(
            project_id,
            workspace_id,
            owner_id,
            None,
            SessionDepth::ROOT,
            params,
            now,
        )
    }

    /// Create a child session of `parent`, enforcing delegation limits. The
    /// child's configuration (budgets included) is taken as given.
    ///
    /// * `ancestors` -- the parent's ancestors (excluding the parent).
    /// * `active_children` -- non-terminal children the parent already has.
    pub fn new_child(
        parent: &Session,
        workspace_id: WorkspaceId,
        params: NewSession,
        ancestors: &[SessionId],
        active_children: u32,
        limits: &DelegationLimits,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        let child_id = SessionId::new();
        let depth = limits.validate_spawn(
            parent.id,
            parent.depth,
            active_children,
            ancestors,
            child_id,
        )?;
        let mut s = Self::build(
            parent.project_id,
            workspace_id,
            parent.owner_id,
            Some(parent.id),
            depth,
            params,
            now,
        )?;
        s.id = child_id;
        Ok(s)
    }

    fn build(
        project_id: ProjectId,
        workspace_id: WorkspaceId,
        owner_id: UserId,
        parent_session_id: Option<SessionId>,
        depth: SessionDepth,
        params: NewSession,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        let title_source = if params.title.is_some() {
            TitleSource::User
        } else {
            TitleSource::Placeholder
        };
        let title = params
            .title
            .unwrap_or_else(|| "Untitled session".to_owned());
        validate_label("title", &title, 256)?;
        params.config.validate()?;
        for tag in &params.tags {
            validate_label("tag", tag, 64)?;
        }
        Ok(Self {
            id: SessionId::new(),
            project_id,
            workspace_id,
            parent_session_id,
            depth,
            owner_id,
            title,
            title_source,
            description: params.description,
            status: SessionStatus::INITIAL,
            execution_mode: params.execution_mode,
            permission_mode: PermissionMode::Default,
            config: params.config,
            tags: params.tags,
            metadata: Metadata::new(),
            current_turn_id: None,
            current_runtime_id: None,
            last_event_sequence: None,
            created_at: now,
            updated_at: now,
            completed_at: None,
            archived_at: None,
            idle_watches: Vec::new(),
        })
    }

    /// Apply a status transition, stamping timestamps.
    ///
    /// `completed_at` is set on entering `Completed`, `Failed` or `Cancelled`
    /// and cleared when the session is queued again.
    pub fn transition(&mut self, to: SessionStatus, now: DateTime<Utc>) -> DomainResult<()> {
        let next = self.status.transition(to)?;
        self.status = next;
        match next {
            SessionStatus::Completed | SessionStatus::Failed | SessionStatus::Cancelled => {
                self.completed_at = Some(now);
            }
            SessionStatus::Queued => self.completed_at = None,
            _ => {}
        }
        self.updated_at = now;
        Ok(())
    }

    /// Archive the session (remove from active listings, keep history).
    ///
    /// Active sessions cannot be archived; already-archived sessions report a
    /// conflict so callers can treat the operation idempotently.
    pub fn archive(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        if self.archived_at.is_some() {
            return Err(ConflictError::AlreadyInState {
                entity: "session",
                state: "archived",
            }
            .into());
        }
        if self.status.is_active() {
            return Err(ConflictError::InvalidState {
                entity: "session",
                state: self.status.to_string(),
            }
            .into());
        }
        self.archived_at = Some(now);
        self.updated_at = now;
        Ok(())
    }

    /// Clear the archived flag.
    pub fn unarchive(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        if self.archived_at.is_none() {
            return Err(ConflictError::AlreadyInState {
                entity: "session",
                state: "unarchived",
            }
            .into());
        }
        self.archived_at = None;
        self.updated_at = now;
        Ok(())
    }

    /// Whether the session is archived.
    #[must_use]
    pub const fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }

    /// Change the execution mode. Returns whether it changed.
    pub fn set_execution_mode(&mut self, mode: ExecutionMode, now: DateTime<Utc>) -> bool {
        if self.execution_mode == mode {
            return false;
        }
        self.execution_mode = mode;
        self.updated_at = now;
        true
    }

    /// Change the permission mode. Returns `false` (and changes nothing)
    /// when the mode is already `mode`.
    pub fn set_permission_mode(&mut self, mode: PermissionMode, now: DateTime<Utc>) -> bool {
        if self.permission_mode == mode {
            return false;
        }
        self.permission_mode = mode;
        self.updated_at = now;
        true
    }

    /// Replace the configuration after validating it.
    pub fn update_config(&mut self, config: SessionConfig, now: DateTime<Utc>) -> DomainResult<()> {
        config.validate()?;
        self.config = config;
        self.updated_at = now;
        Ok(())
    }

    /// Rename the session. This is a person's choice: the title is never
    /// replaced by a daemon suggestion afterwards.
    pub fn set_title(&mut self, title: impl Into<String>, now: DateTime<Utc>) -> DomainResult<()> {
        let title = title.into();
        validate_label("title", &title, 256)?;
        self.title = title;
        self.title_source = TitleSource::User;
        self.updated_at = now;
        Ok(())
    }

    /// Apply a daemon-suggested title. Only a session that still carries its
    /// placeholder title accepts one: returns `Ok(false)` and changes nothing
    /// when the title was set by a person or was already suggested.
    pub fn apply_suggested_title(
        &mut self,
        title: impl Into<String>,
        now: DateTime<Utc>,
    ) -> DomainResult<bool> {
        if self.title_source != TitleSource::Placeholder {
            return Ok(false);
        }
        let title = title.into();
        validate_label("title", &title, 256)?;
        self.title = title;
        self.title_source = TitleSource::Suggested;
        self.updated_at = now;
        Ok(true)
    }

    /// Mark `turn` as the single active turn. Fails if another turn is active.
    pub fn begin_turn(&mut self, turn: TurnId, now: DateTime<Utc>) -> DomainResult<()> {
        if self.current_turn_id.is_some() {
            return Err(ConflictError::InvalidState {
                entity: "session",
                state: "a turn is already active".to_owned(),
            }
            .into());
        }
        self.current_turn_id = Some(turn);
        self.updated_at = now;
        Ok(())
    }

    /// Release the active turn slot if `turn` holds it. Returns whether it did.
    pub fn end_turn(&mut self, turn: TurnId, now: DateTime<Utc>) -> bool {
        if self.current_turn_id == Some(turn) {
            self.current_turn_id = None;
            self.updated_at = now;
            true
        } else {
            false
        }
    }

    /// Set (or clear) the runtime assigned to the session.
    pub fn assign_runtime(&mut self, runtime: Option<RuntimeId>, now: DateTime<Utc>) {
        self.current_runtime_id = runtime;
        self.updated_at = now;
    }

    /// Record the persistence of event `seq`; must be exactly the next one.
    pub fn record_event(&mut self, seq: Sequence) -> DomainResult<()> {
        let mut counter = SequenceCounter::resume_from(self.last_event_sequence);
        counter.observe(seq)?;
        self.last_event_sequence = counter.last();
        Ok(())
    }

    /// Whether this session is a child of another.
    #[must_use]
    pub const fn is_child(&self) -> bool {
        self.parent_session_id.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;
    use crate::errors::DomainError;
    use chrono::Duration;

    fn root() -> Session {
        Session::new_root(
            ProjectId::new(),
            WorkspaceId::new(),
            UserId::new(),
            NewSession::default(),
            test_epoch(),
        )
        .unwrap()
    }

    #[test]
    fn new_session_starts_created() {
        let s = root();
        assert_eq!(s.status, SessionStatus::Created);
        assert_eq!(s.title, "Untitled session");
        assert_eq!(s.depth, SessionDepth::ROOT);
        assert!(!s.is_archived());
        assert!(s.parent_session_id.is_none());
    }

    #[test]
    fn transitions_stamp_completed_at() {
        let mut s = root();
        let t = test_epoch();
        s.transition(SessionStatus::Queued, t).unwrap();
        s.transition(SessionStatus::Running, t).unwrap();
        let done = t + Duration::minutes(3);
        s.transition(SessionStatus::Completed, done).unwrap();
        assert_eq!(s.completed_at, Some(done));
        s.transition(SessionStatus::Queued, done + Duration::minutes(1))
            .unwrap();
        assert_eq!(s.completed_at, None);
    }

    #[test]
    fn invalid_transition_leaves_session_untouched() {
        let mut s = root();
        let before = s.clone();
        let err = s
            .transition(SessionStatus::Completed, test_epoch() + Duration::hours(1))
            .unwrap_err();
        assert!(matches!(err, DomainError::Transition(_)));
        assert_eq!(s, before);
    }

    #[test]
    fn archive_is_a_flag_not_a_status() {
        let mut s = root();
        let t = test_epoch();
        s.transition(SessionStatus::Queued, t).unwrap();
        assert!(s.archive(t).is_err(), "active sessions cannot be archived");
        s.transition(SessionStatus::Cancelled, t).unwrap();
        s.archive(t).unwrap();
        assert!(s.is_archived());
        assert_eq!(s.status, SessionStatus::Cancelled);
        assert!(matches!(
            s.archive(t).unwrap_err(),
            DomainError::Conflict(ConflictError::AlreadyInState { .. })
        ));
        s.unarchive(t).unwrap();
        assert!(s.unarchive(t).is_err());
    }

    #[test]
    fn execution_mode_change_is_independent_of_status() {
        let mut s = root();
        s.transition(SessionStatus::Queued, test_epoch()).unwrap();
        s.transition(SessionStatus::Running, test_epoch()).unwrap();
        assert!(s.set_execution_mode(ExecutionMode::Background, test_epoch()));
        assert!(!s.set_execution_mode(ExecutionMode::Background, test_epoch()));
        assert_eq!(s.status, SessionStatus::Running);
    }

    #[test]
    fn only_one_active_turn() {
        let mut s = root();
        let t1 = TurnId::new();
        let t2 = TurnId::new();
        s.begin_turn(t1, test_epoch()).unwrap();
        assert!(s.begin_turn(t2, test_epoch()).is_err());
        assert!(!s.end_turn(t2, test_epoch()));
        assert!(s.end_turn(t1, test_epoch()));
        s.begin_turn(t2, test_epoch()).unwrap();
    }

    #[test]
    fn event_sequence_must_be_contiguous() {
        let mut s = root();
        s.record_event(Sequence::FIRST).unwrap();
        assert!(s.record_event(Sequence::new(3).unwrap()).is_err());
        assert!(s.record_event(Sequence::FIRST).is_err());
        s.record_event(Sequence::new(2).unwrap()).unwrap();
        assert_eq!(s.last_event_sequence, Some(Sequence::new(2).unwrap()));
    }

    #[test]
    fn child_sessions_respect_limits_and_keep_their_own_budget() {
        let mut parent = root();
        parent.config.budgets.max_tokens = Some(1_000);
        let params = NewSession {
            config: SessionConfig {
                budgets: Budgets {
                    max_tokens: Some(5_000),
                    ..Budgets::default()
                },
                ..SessionConfig::default()
            },
            ..NewSession::default()
        };
        let limits = DelegationLimits {
            max_depth: 1,
            max_children: 1,
            max_live_descendants: 20,
        };
        let child = Session::new_child(
            &parent,
            parent.workspace_id,
            params.clone(),
            &[],
            0,
            &limits,
            test_epoch(),
        )
        .unwrap();
        assert_eq!(child.parent_session_id, Some(parent.id));
        assert_eq!(child.depth.get(), 1);
        // A child is an equivalent session: it keeps the budget it asked for,
        // even above its parent's.
        assert_eq!(child.config.budgets.max_tokens, Some(5_000));
        assert!(child.is_child());
        // Grandchild exceeds max depth.
        assert!(
            Session::new_child(
                &child,
                child.workspace_id,
                params.clone(),
                &[parent.id],
                0,
                &limits,
                test_epoch()
            )
            .is_err()
        );
        // Fan-out exceeded.
        assert!(
            Session::new_child(
                &parent,
                parent.workspace_id,
                params,
                &[],
                1,
                &limits,
                test_epoch()
            )
            .is_err()
        );
    }

    #[test]
    fn config_validation() {
        let mut c = SessionConfig::default();
        assert!(c.validate().is_ok());
        c.temperature = Some(2.5);
        assert!(c.validate().is_err());
        c.temperature = Some(f32::NAN);
        assert!(c.validate().is_err());
        c.temperature = Some(0.7);
        assert!(c.validate().is_ok());
        c.budgets.max_tokens = Some(0);
        assert!(c.validate().is_err());
        c.budgets.max_tokens = None;
        let t = ToolId::new("shell.exec").unwrap();
        c.tool_permissions.allow.push(t.clone());
        c.tool_permissions.deny.push(t);
        assert!(c.validate().is_err());
    }

    #[test]
    fn tool_permissions_deny_wins() {
        let a = ToolId::new("a").unwrap();
        let b = ToolId::new("b").unwrap();
        let tp = ToolPermissions {
            allow: vec![a.clone()],
            deny: vec![],
        };
        assert!(tp.permits(&a));
        assert!(!tp.permits(&b));
        assert!(ToolPermissions::default().permits(&b));
        let tp = ToolPermissions {
            allow: vec![],
            deny: vec![b.clone()],
        };
        assert!(!tp.permits(&b));
    }

    #[test]
    fn overlay_prefers_self() {
        let base = SessionConfig {
            model: Some(ModelId::new("base-model").unwrap()),
            temperature: Some(0.2),
            ..SessionConfig::default()
        };
        let over = SessionConfig {
            temperature: Some(1.0),
            ..SessionConfig::default()
        };
        let eff = over.overlay_on(&base);
        assert_eq!(eff.model, base.model);
        assert_eq!(eff.temperature, Some(1.0));
    }

    #[test]
    fn overlay_inherits_unset_fields_and_never_narrows() {
        let base = SessionConfig {
            budgets: Budgets {
                max_tokens: Some(100),
                max_cost_micro_usd: Some(7),
                max_duration_secs: None,
            },
            tool_permissions: ToolPermissions {
                allow: vec![ToolId::new("fs_read").unwrap()],
                deny: vec![ToolId::new("shell_run").unwrap()],
            },
            ..SessionConfig::default()
        };
        let over = SessionConfig {
            budgets: Budgets {
                max_tokens: Some(10_000),
                ..Budgets::default()
            },
            tool_permissions: ToolPermissions {
                allow: vec![ToolId::new("shell_run").unwrap()],
                deny: vec![],
            },
            ..SessionConfig::default()
        };
        let eff = over.clone().overlay_on(&base);
        assert_eq!(eff.budgets.max_tokens, Some(10_000));
        assert_eq!(eff.budgets.max_cost_micro_usd, Some(7));
        assert_eq!(eff.tool_permissions, over.tool_permissions);
        let inherited = SessionConfig::default().overlay_on(&base);
        assert_eq!(inherited.budgets, base.budgets);
        assert_eq!(inherited.tool_permissions, base.tool_permissions);
    }

    #[test]
    fn the_configuration_profile_is_inherited_unless_set() {
        let base = SessionConfig {
            config_profile: Some("work".into()),
            model: Some(ModelId::new("work-model").unwrap()),
            ..SessionConfig::default()
        };
        let inherited = SessionConfig::default().overlay_on(&base);
        assert_eq!(inherited.config_profile.as_deref(), Some("work"));
        assert_eq!(inherited.model, base.model);
        let own = SessionConfig {
            config_profile: Some("fast".into()),
            ..SessionConfig::default()
        }
        .overlay_on(&base);
        assert_eq!(own.config_profile.as_deref(), Some("fast"));
    }

    #[test]
    fn configuration_profile_names_are_validated() {
        for ok in ["work", "local-models_2", &"x".repeat(64)] {
            let c = SessionConfig {
                config_profile: Some(ok.to_owned()),
                ..SessionConfig::default()
            };
            assert!(c.validate().is_ok(), "{ok}");
        }
        for bad in ["", "a b", "../x", "é", &"x".repeat(65)] {
            let c = SessionConfig {
                config_profile: Some(bad.to_owned()),
                ..SessionConfig::default()
            };
            assert!(c.validate().is_err(), "{bad}");
        }
    }

    #[test]
    fn records_without_a_configuration_profile_still_load() {
        let c: SessionConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(c.config_profile, None);
        let json = serde_json::to_value(&SessionConfig::default()).unwrap();
        assert!(json.get("config_profile").is_none());
    }

    #[test]
    fn budgets_exceeded() {
        let b = Budgets {
            max_tokens: Some(10),
            max_cost_micro_usd: None,
            max_duration_secs: Some(60),
        };
        assert!(b.is_limited());
        assert!(!b.is_exceeded(10, u64::MAX, 60));
        assert!(b.is_exceeded(11, 0, 0));
        assert!(b.is_exceeded(0, 0, 61));
        assert!(!Budgets::default().is_limited());
    }

    #[test]
    fn status_view_axes_are_independent() {
        let v = SessionStatusView {
            status: SessionStatus::Running,
            execution_mode: ExecutionMode::Foreground,
            attachment: AttachmentState::Detached,
            archived: false,
        };
        assert!(v.shows_background_badge());
        let v2 = SessionStatusView {
            attachment: AttachmentState::Attached,
            ..v
        };
        assert!(!v2.shows_background_badge());
        let v3 = SessionStatusView {
            status: SessionStatus::Completed,
            attachment: AttachmentState::Detached,
            ..v
        };
        assert!(!v3.shows_background_badge());
    }

    #[test]
    fn serde_roundtrip() {
        let s = root();
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Session>(&j).unwrap(), s);
    }

    #[test]
    fn rejects_bad_title_and_tags() {
        let mut p = NewSession {
            title: Some("  ".into()),
            ..NewSession::default()
        };
        assert!(
            Session::new_root(
                ProjectId::new(),
                WorkspaceId::new(),
                UserId::new(),
                p.clone(),
                test_epoch()
            )
            .is_err()
        );
        p.title = None;
        p.tags = vec!["ok".into(), "bad\ntag".into()];
        assert!(
            Session::new_root(
                ProjectId::new(),
                WorkspaceId::new(),
                UserId::new(),
                p,
                test_epoch()
            )
            .is_err()
        );
    }
}
