//! Ports the services *call out to*, implemented by other crates later.
//!
//! | Port | Implemented by | Purpose |
//! |---|---|---|
//! | [`WorkspaceOps`] | an adapter over `craft-git` | create / remove the on-disk workspace behind a [`Workspace`] record |
//! | [`RuntimeControl`] | the runtime supervisor | stop / steer / wake the *execution plane*; the services never touch processes |
//! | [`TurnScheduler`] | the scheduler | hand a queued turn to the execution plane |
//! | [`ApprovalPolicyEngine`] | `craft-permissions` | extra veto on an approval decision |
//!
//! All of them are *commands to the execution plane*: the durable state change
//! has already been committed by the service when they are called, so a failure
//! here never loses a decision. Callers treat them as best effort and rely on
//! recovery / re-delivery for liveness (see
//! `docs/architecture/application-services.md`).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::{
    ApprovalRequest, CategoryFilter, DecisionKind, GrantScope, PolicyEffect, PolicyScope, Project,
    Session, TargetFilter, Workspace, WorkspaceKind,
};
use craft_domain::ids::{PolicyId, RuntimeId, SessionId, TurnId};

use crate::ports::PortResult;

// ---- WorkspaceOps ----------------------------------------------------------

/// How a workspace's files come into existence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceSource {
    /// An existing directory used in place.
    LocalDirectory {
        /// Absolute directory.
        path: String,
    },
    /// A new Git worktree of an existing repository.
    GitWorktree {
        /// Repository root.
        repository_root: String,
        /// Branch to create or check out.
        branch: String,
        /// Ref to branch from, when creating.
        base_ref: Option<String>,
    },
}

impl WorkspaceSource {
    /// The workspace kind this source produces.
    #[must_use]
    pub const fn kind(&self) -> WorkspaceKind {
        match self {
            Self::LocalDirectory { .. } => WorkspaceKind::LocalDirectory,
            Self::GitWorktree { .. } => WorkspaceKind::GitWorktree,
        }
    }
}

/// What the adapter reports after provisioning a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceProvision {
    /// Directory the agent works in.
    pub working_directory: String,
    /// Repository root, when Git-backed.
    pub repository_root: Option<String>,
    /// Checked-out branch.
    pub git_branch: Option<String>,
    /// Identifier of the Git worktree, when one was created.
    pub git_worktree_id: Option<String>,
}

/// File-system / Git side of workspaces. The service owns the durable
/// [`Workspace`] record; this port owns the directory.
#[async_trait]
pub trait WorkspaceOps: Send + Sync {
    /// Prepare the files for a new workspace named `name`.
    async fn provision(
        &self,
        project: &Project,
        name: &str,
        source: &WorkspaceSource,
    ) -> PortResult<WorkspaceProvision>;

    /// Remove what [`provision`](Self::provision) created. `discard_changes`
    /// must be explicit: an adapter refuses to drop uncommitted work otherwise.
    async fn remove(&self, workspace: &Workspace, discard_changes: bool) -> PortResult<()>;
}

// ---- RuntimeControl --------------------------------------------------------

/// Result of a control command to the execution plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlAck {
    /// The command reached a live runtime.
    Delivered,
    /// No live runtime owns the session: nothing to stop. The service
    /// finalizes durable state itself.
    NoRuntime,
}

/// Input steering an active turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteerInput {
    /// The user's text.
    pub text: String,
}

/// Commands from the control plane to the execution plane (the supervisor).
///
/// Every method must be **idempotent**: stopping something already stopped is
/// `Ok(NoRuntime)`.
#[async_trait]
pub trait RuntimeControl: Send + Sync {
    /// Stop the current turn of `session` (PRD 01 §6.2 *interrupt*).
    async fn interrupt_turn(
        &self,
        session: &SessionId,
        turn: &TurnId,
        reason: Option<&str>,
    ) -> PortResult<ControlAck>;

    /// Cancel queued and active work of `session` (*cancel*).
    async fn cancel_work(
        &self,
        session: &SessionId,
        reason: Option<&str>,
    ) -> PortResult<ControlAck>;

    /// Stop the runtime of `session` (*terminate*); history and session
    /// identity remain.
    async fn terminate_runtime(
        &self,
        session: &SessionId,
        runtime: &RuntimeId,
        reason: Option<&str>,
    ) -> PortResult<ControlAck>;

    /// Deliver steering input to the active turn.
    async fn deliver_input(
        &self,
        session: &SessionId,
        turn: &TurnId,
        input: &SteerInput,
    ) -> PortResult<ControlAck>;

    /// Wake a runtime blocked on `approval`, which has just been resolved
    /// (durably) by a client.
    async fn notify_approval_resolved(
        &self,
        session: &SessionId,
        approval: &ApprovalRequest,
    ) -> PortResult<()>;
}

// ---- TurnScheduler ----------------------------------------------------------

/// Hands queued turns to the execution plane.
#[async_trait]
pub trait TurnScheduler: Send + Sync {
    /// A turn of `session` is `Queued` and ready to run. At-least-once: the
    /// scheduler must tolerate duplicates (the lease acquisition is the real
    /// gate).
    async fn enqueue(&self, session: &SessionId, turn: &TurnId) -> PortResult<()>;

    /// The queued turn was cancelled before it ran. Default: nothing to do.
    async fn withdraw(&self, _session: &SessionId, _turn: &TurnId) -> PortResult<()> {
        Ok(())
    }
}

// ---- ApprovalPolicyEngine ---------------------------------------------------

/// Outcome of an [`ApprovalPolicyEngine`] check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyVerdict {
    /// Domain rules decide.
    Allow,
    /// Refuse this decision (the approval stays pending).
    Deny {
        /// Sanitized reason.
        reason: String,
    },
}

/// An approver's request to remember an approval as a policy
/// ("allow for this session / workspace / project").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantRequest {
    /// How widely the grant applies.
    pub scope: GrantScope,
    /// Optional end of the grant (must be in the future).
    pub expires_at: Option<DateTime<Utc>>,
}

/// What became of a [`GrantRequest`]. A refused grant never undoes the
/// approval it was attached to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantOutcome {
    /// The requested scope.
    pub scope: GrantScope,
    /// Whether policies were created.
    pub created: bool,
    /// Identifiers of the created policies.
    pub policy_ids: Vec<PolicyId>,
    /// Stable code of the refusal (`grant.<reason>`), when refused.
    pub refused_code: Option<String>,
    /// Sanitized reason of the refusal, when refused.
    pub refused_reason: Option<String>,
}

impl GrantOutcome {
    /// A created grant.
    #[must_use]
    pub const fn created(scope: GrantScope, policy_ids: Vec<PolicyId>) -> Self {
        Self {
            scope,
            created: true,
            policy_ids,
            refused_code: None,
            refused_reason: None,
        }
    }

    /// A refused grant.
    #[must_use]
    pub fn refused(scope: GrantScope, code: &str, reason: impl Into<String>) -> Self {
        Self {
            scope,
            created: false,
            policy_ids: Vec::new(),
            refused_code: Some(code.to_owned()),
            refused_reason: Some(reason.into()),
        }
    }
}

/// Where an effective policy rule comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PolicySource {
    /// `[[permissions.rules]]` in the daemon configuration.
    Config,
    /// A grant created from an approval, scoped to a workspace or project.
    Grant,
    /// A grant created from an approval, scoped to one session.
    Session,
    /// A turn-scoped pre-approval from an activated skill's `allowed-tools`
    /// (in effect while the session's current turn runs).
    Skill,
}

/// One rule in effect for a session, as shown by a `/permissions` view.
/// Carries no secrets: patterns are the approver-visible grant patterns or
/// configured tool names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectivePolicy {
    /// Policy id.
    pub id: PolicyId,
    /// Where it applies.
    pub scope: PolicyScope,
    /// Category filter.
    pub category: CategoryFilter,
    /// Tool or exact-command filter.
    pub target: TargetFilter,
    /// Target pattern (command, path, host or tool glob), if any.
    pub pattern: Option<String>,
    /// Effect.
    pub effect: PolicyEffect,
    /// Origin.
    pub source: PolicySource,
    /// Expiry.
    pub expires_at: Option<DateTime<Utc>>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Sanitized reason (e.g. `granted via approval apr_...`).
    pub reason: Option<String>,
    /// The skill behind a [`PolicySource::Skill`] pre-approval.
    pub skill: Option<String>,
}

/// Extra, pluggable veto over approval decisions (e.g. "high-risk requests
/// need an owner on a trusted client"). The built-in rule types (any,
/// owner-only, designated, N-of-M) are always enforced atomically by the
/// repository; this port can only **add** restrictions.
///
/// The same port is the control plane's door to the permission policy
/// store: creating "allow for ..." grants after an approval, listing the
/// rules in effect, and the operator's bypass-mode switch. The defaults
/// describe a deployment without a policy store: no grants, no listed rules,
/// no bypass.
#[async_trait]
pub trait ApprovalPolicyEngine: Send + Sync {
    /// Check a decision before it is attempted.
    async fn check_decision(
        &self,
        request: &ApprovalRequest,
        decision: DecisionKind,
        approver_user: craft_domain::ids::UserId,
    ) -> PortResult<PolicyVerdict>;

    /// Create the grant `grant` for the **approved** `approval`, decided by
    /// `approver` at `now`. A refusal is an `Ok` outcome; `Err` only for
    /// backend failures.
    async fn create_grant(
        &self,
        _approval: &ApprovalRequest,
        grant: &GrantRequest,
        _approver: craft_domain::ids::UserId,
        _now: DateTime<Utc>,
    ) -> PortResult<GrantOutcome> {
        Ok(GrantOutcome::refused(
            grant.scope,
            "grant.unsupported",
            "this deployment has no policy store for grants",
        ))
    }

    /// The rules in effect for `session` (configured rules and grants of its
    /// project, workspace and session, expired ones included so a view can
    /// show them as expired).
    async fn list_policies(&self, _session: &Session) -> PortResult<Vec<EffectivePolicy>> {
        Ok(Vec::new())
    }

    /// Whether the operator enabled [`PermissionMode::Bypass`].
    ///
    /// [`PermissionMode::Bypass`]: craft_domain::entities::PermissionMode::Bypass
    fn bypass_mode_enabled(&self) -> bool {
        false
    }
}

/// The default engine: the domain rules alone decide.
#[derive(Debug, Clone, Copy, Default)]
pub struct DomainRulesOnly;

#[async_trait]
impl ApprovalPolicyEngine for DomainRulesOnly {
    async fn check_decision(
        &self,
        _request: &ApprovalRequest,
        _decision: DecisionKind,
        _approver_user: craft_domain::ids::UserId,
    ) -> PortResult<PolicyVerdict> {
        Ok(PolicyVerdict::Allow)
    }
}
