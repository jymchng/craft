//! The Session entity (PRD §5.5, §6, §27.2).
//!
//! A session is the durable logical conversation and work context. It is
//! **not** a runtime and **not** a client connection: it exists without an
//! active runtime and is unaffected by clients attaching or detaching.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::common::{Metadata, validate_label};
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

    /// Clamp `self` so it never exceeds `ceiling` (used for child sessions:
    /// a child cannot be granted more than its parent allows).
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

    /// The lists of a session derived from `parent` (a child or a fork) that
    /// asked for `self`: **attenuation only**, the result never permits a
    /// tool `parent` does not.
    ///
    /// * allow = `parent.allow ∩ self.allow` (an empty list on either side
    ///   means "no restriction from that side", so an empty child list
    ///   inherits the parent's);
    /// * deny = `parent.deny ∪ self.deny`; denied tools leave the allow list
    ///   (deny wins).
    ///
    /// # Errors
    ///
    /// When both sides restrict the tools and nothing is left: an empty
    /// allow list would mean *every* tool, so the request is refused instead
    /// of silently widened.
    pub fn attenuate(&self, parent: &ToolPermissions) -> DomainResult<ToolPermissions> {
        let mut deny: Vec<ToolId> = parent.deny.clone();
        for t in &self.deny {
            if !deny.contains(t) {
                deny.push(t.clone());
            }
        }
        let restricted = !parent.allow.is_empty() || !self.allow.is_empty();
        let mut allow: Vec<ToolId> = match (parent.allow.is_empty(), self.allow.is_empty()) {
            (true, _) => self.allow.clone(),
            (false, true) => parent.allow.clone(),
            (false, false) => self
                .allow
                .iter()
                .filter(|t| parent.allow.contains(t))
                .cloned()
                .collect(),
        };
        let mut seen: Vec<ToolId> = Vec::with_capacity(allow.len());
        allow.retain(|t| {
            let keep = !deny.contains(t) && !seen.contains(t);
            if keep {
                seen.push(t.clone());
            }
            keep
        });
        if restricted && allow.is_empty() {
            return Err(ValidationError::new(
                "tool_permissions",
                "the requested tools do not overlap the tools the parent session allows",
            )
            .into());
        }
        Ok(ToolPermissions { allow, deny })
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

    /// The configuration of a session derived from `base` (a child session or
    /// a fork) that asked for `self`. Preferences (model, provider, effort,
    /// temperature, context, agent profile) set on `self` win; everything
    /// that bounds what the session may **do** is attenuated, never widened:
    ///
    /// * tool lists: [`ToolPermissions::attenuate`] (allow ∩, deny ∪);
    /// * budgets: clamped to `base`'s;
    /// * executor: a `base` pinned to an executor keeps it (a child cannot
    ///   move from a container back to the host); an unpinned `base` lets
    ///   `self` choose.
    ///
    /// # Errors
    ///
    /// Tool lists that leave nothing allowed (see
    /// [`ToolPermissions::attenuate`]).
    pub fn overlay_on(self, base: &SessionConfig) -> DomainResult<SessionConfig> {
        let own_profile = self.agent_profile.is_some();
        Ok(SessionConfig {
            model: self.model.or_else(|| base.model.clone()),
            provider: self.provider.or_else(|| base.provider.clone()),
            reasoning_effort: self.reasoning_effort.or(base.reasoning_effort),
            agent_profile: self.agent_profile.or_else(|| base.agent_profile.clone()),
            temperature: self.temperature.or(base.temperature),
            tool_permissions: self.tool_permissions.attenuate(&base.tool_permissions)?,
            executor: base.executor.or(self.executor),
            budgets: self.budgets.clamp_to(&base.budgets),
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
        })
    }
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
    /// Description.
    #[serde(default)]
    pub description: String,
    /// Execution status (never conflated with archival or attachment).
    pub status: SessionStatus,
    /// Execution mode.
    pub execution_mode: ExecutionMode,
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

    /// Create a child session of `parent`, enforcing delegation limits and
    /// clamping the child's budgets to the parent's.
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
        let mut params = params;
        let child_id = SessionId::new();
        let depth = limits.validate_spawn(
            parent.id,
            parent.depth,
            active_children,
            ancestors,
            child_id,
        )?;
        params.config.budgets = params.config.budgets.clamp_to(&parent.config.budgets);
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
            description: params.description,
            status: SessionStatus::INITIAL,
            execution_mode: params.execution_mode,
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

    /// Replace the configuration after validating it.
    pub fn update_config(&mut self, config: SessionConfig, now: DateTime<Utc>) -> DomainResult<()> {
        config.validate()?;
        self.config = config;
        self.updated_at = now;
        Ok(())
    }

    /// Rename the session.
    pub fn set_title(&mut self, title: impl Into<String>, now: DateTime<Utc>) -> DomainResult<()> {
        let title = title.into();
        validate_label("title", &title, 256)?;
        self.title = title;
        self.updated_at = now;
        Ok(())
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
    fn child_sessions_respect_limits_and_budget_ceiling() {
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
        assert_eq!(child.config.budgets.max_tokens, Some(1_000));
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

    fn tools(names: &[&str]) -> Vec<ToolId> {
        names.iter().map(|n| ToolId::new(*n).unwrap()).collect()
    }

    fn perms(allow: &[&str], deny: &[&str]) -> SessionConfig {
        SessionConfig {
            tool_permissions: ToolPermissions {
                allow: tools(allow),
                deny: tools(deny),
            },
            ..SessionConfig::default()
        }
    }

    #[test]
    fn child_cannot_gain_a_tool_the_parent_does_not_allow() {
        let parent = perms(&["fs_read", "fs_grep"], &[]);
        let child = perms(&["fs_read", "shell_run"], &[]);
        let eff = child.overlay_on(&parent).unwrap();
        let shell = ToolId::new("shell_run").unwrap();
        assert!(!eff.tool_permissions.permits(&shell));
        assert!(eff.tool_permissions.permits(&ToolId::new("fs_read").unwrap()));
        assert!(!eff.tool_permissions.permits(&ToolId::new("fs_grep").unwrap()));
    }

    #[test]
    fn child_cannot_remove_a_parent_deny() {
        let parent = perms(&[], &["shell_run"]);
        let child = perms(&["shell_run", "fs_read"], &[]);
        let eff = child.overlay_on(&parent).unwrap();
        assert!(!eff.tool_permissions.permits(&ToolId::new("shell_run").unwrap()));
        assert!(eff.tool_permissions.permits(&ToolId::new("fs_read").unwrap()));
        assert!(eff.validate().is_ok());
    }

    #[test]
    fn child_with_empty_lists_inherits_the_parent() {
        let parent = perms(&["fs_read"], &["shell_run"]);
        let eff = SessionConfig::default().overlay_on(&parent).unwrap();
        assert_eq!(eff.tool_permissions, parent.tool_permissions);
        // A child narrowing an unrestricted parent keeps its own list.
        let eff = perms(&["fs_read"], &[])
            .overlay_on(&SessionConfig::default())
            .unwrap();
        assert_eq!(eff.tool_permissions.allow, tools(&["fs_read"]));
    }

    #[test]
    fn disjoint_allow_lists_are_refused_rather_than_widened() {
        // An empty intersection must never become "every tool".
        let parent = perms(&["fs_read"], &[]);
        let child = perms(&["shell_run"], &[]);
        assert!(child.overlay_on(&parent).is_err());
    }

    #[test]
    fn child_cannot_move_off_the_parents_executor() {
        let pinned = ExecutorId::new();
        let parent = SessionConfig {
            executor: Some(pinned),
            ..SessionConfig::default()
        };
        let child = SessionConfig {
            executor: Some(ExecutorId::new()),
            ..SessionConfig::default()
        };
        assert_eq!(child.overlay_on(&parent).unwrap().executor, Some(pinned));
    }

    proptest::proptest! {
        #[test]
        fn effective_child_tools_are_a_subset_of_the_parents(
            p_allow in proptest::collection::btree_set(0u8..12, 0..8),
            p_deny in proptest::collection::btree_set(0u8..12, 0..4),
            c_allow in proptest::collection::btree_set(0u8..12, 0..8),
            c_deny in proptest::collection::btree_set(0u8..12, 0..4),
        ) {
            let ids = |s: &std::collections::BTreeSet<u8>| -> Vec<ToolId> {
                s.iter().map(|n| ToolId::new(format!("t{n}")).unwrap()).collect()
            };
            let mut p_allow_v = ids(&p_allow);
            p_allow_v.retain(|t| !ids(&p_deny).contains(t));
            let parent = SessionConfig {
                tool_permissions: ToolPermissions { allow: p_allow_v, deny: ids(&p_deny) },
                ..SessionConfig::default()
            };
            let mut c_allow_v = ids(&c_allow);
            c_allow_v.retain(|t| !ids(&c_deny).contains(t));
            let child = SessionConfig {
                tool_permissions: ToolPermissions { allow: c_allow_v, deny: ids(&c_deny) },
                ..SessionConfig::default()
            };
            if let Ok(eff) = child.overlay_on(&parent) {
                proptest::prop_assert!(eff.validate().is_ok());
                for n in 0u8..12 {
                    let t = ToolId::new(format!("t{n}")).unwrap();
                    if eff.tool_permissions.permits(&t) {
                        proptest::prop_assert!(parent.tool_permissions.permits(&t));
                    }
                }
            }
        }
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
        let eff = over.overlay_on(&base).unwrap();
        assert_eq!(eff.model, base.model);
        assert_eq!(eff.temperature, Some(1.0));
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
