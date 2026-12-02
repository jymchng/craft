//! Approvals, permission policies and agent delegations.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::{
    AgentDelegation, ApprovalRequest, Approver, DecisionKind, DecisionOutcome, PermissionPolicy,
    PolicyScope,
};
use craft_domain::ids::{ApprovalId, DelegationId, PolicyId, SessionId};
use craft_domain::state::DelegationStatus;

use super::error::PortResult;

/// Approval requests and their decisions.
///
/// # Guarantees
///
/// * [`decide`](Self::decide) is an atomic compare-and-set on the request:
///   the check "still pending and not past its deadline", the authorization,
///   the duplicate-vote check and the state change happen in one step. Of N
///   concurrent decisions on a single-approver request exactly one is
///   recorded; the others fail with a conflict (`AlreadyInState`).
/// * An expired approval is **never approved**: a decision arriving at or after
///   the deadline resolves the request to `Expired` (the vote is discarded) and
///   returns [`DecisionOutcome::Expired`]. There is no path from `Expired` to
///   `Approved`.
/// * A pending approval survives restarts: it is plain stored state.
#[async_trait]
pub trait ApprovalRepo: Send + Sync {
    /// Store a new `Pending` request.
    async fn create(&self, request: ApprovalRequest) -> PortResult<()>;

    /// Fetch one.
    async fn get(&self, id: &ApprovalId) -> PortResult<ApprovalRequest>;

    /// Atomically record a vote (see the trait documentation). Returns the
    /// stored request after the decision and the domain outcome.
    async fn decide(
        &self,
        id: &ApprovalId,
        approver: Approver,
        decision: DecisionKind,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> PortResult<(ApprovalRequest, DecisionOutcome)>;

    /// Withdraw a pending request (e.g. its turn was cancelled).
    async fn cancel(&self, id: &ApprovalId, now: DateTime<Utc>) -> PortResult<ApprovalRequest>;

    /// Sweep: every pending request whose deadline is `<= now` becomes
    /// `Expired`. Returns the requests that changed. Idempotent and safe to run
    /// from several processes.
    async fn expire_due(&self, now: DateTime<Utc>) -> PortResult<Vec<ApprovalRequest>>;

    /// Pending requests of a session, ordered by `(created_at, id)`.
    async fn list_pending(&self, session: &SessionId) -> PortResult<Vec<ApprovalRequest>>;

    /// All requests of a session (any status), ordered by `(created_at, id)`.
    async fn list_by_session(&self, session: &SessionId) -> PortResult<Vec<ApprovalRequest>>;
}

/// Permission policies (rules, scopes, time limits).
#[async_trait]
pub trait PolicyRepo: Send + Sync {
    /// Create or replace a policy.
    async fn put(&self, policy: PermissionPolicy) -> PortResult<()>;

    /// Fetch one.
    async fn get(&self, id: &PolicyId) -> PortResult<PermissionPolicy>;

    /// Delete. Idempotent.
    async fn delete(&self, id: &PolicyId) -> PortResult<()>;

    /// Policies whose scope is one of `scopes` and that are not expired at
    /// `now`, ordered by `(created_at, id)`. The caller resolves them with
    /// `resolve_policies`.
    async fn list_applicable(
        &self,
        scopes: &[PolicyScope],
        now: DateTime<Utc>,
    ) -> PortResult<Vec<PermissionPolicy>>;
}

/// Delegations to child sessions.
#[async_trait]
pub trait DelegationRepo: Send + Sync {
    /// Store a new delegation.
    async fn create(&self, delegation: AgentDelegation) -> PortResult<()>;

    /// Fetch one.
    async fn get(&self, id: &DelegationId) -> PortResult<AgentDelegation>;

    /// Replace if the stored status equals `expected_status`.
    async fn update(
        &self,
        delegation: AgentDelegation,
        expected_status: DelegationStatus,
    ) -> PortResult<()>;

    /// Delegations whose parent is `parent`, ordered by `(created_at, id)`.
    async fn list_by_parent(&self, parent: &SessionId) -> PortResult<Vec<AgentDelegation>>;

    /// The delegation that created `child`, if any.
    async fn find_by_child(&self, child: &SessionId) -> PortResult<Option<AgentDelegation>>;

    /// Delegations of `parent` that are not terminal.
    async fn list_active_by_parent(&self, parent: &SessionId) -> PortResult<Vec<AgentDelegation>>;

    /// Up to `limit` non-terminal delegations of every parent, ordered by
    /// `(created_at, id)` (the result-reporting recovery scan).
    async fn list_active(&self, limit: u32) -> PortResult<Vec<AgentDelegation>>;
}
