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
use craft_domain::entities::{ApprovalRequest, DecisionKind, Project, Workspace, WorkspaceKind};
use craft_domain::ids::{RuntimeId, SessionId, TurnId};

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

/// Extra, pluggable veto over approval decisions (e.g. "high-risk requests
/// need an owner on a trusted client"). The built-in rule types (any,
/// owner-only, designated, N-of-M) are always enforced atomically by the
/// repository; this port can only **add** restrictions.
#[async_trait]
pub trait ApprovalPolicyEngine: Send + Sync {
    /// Check a decision before it is attempted.
    async fn check_decision(
        &self,
        request: &ApprovalRequest,
        decision: DecisionKind,
        approver_user: craft_domain::ids::UserId,
    ) -> PortResult<PolicyVerdict>;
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
