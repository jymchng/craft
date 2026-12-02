//! [`ApprovalService`] and the [`ApprovalSweeper`]: resolving permission
//! requests exactly once, durably, from any client.
//!
//! # Flow
//!
//! 1. Authorize `session.resolve_approval` (owner / approver; observers and
//!    editors are refused) and consult the pluggable
//!    [`ApprovalPolicyEngine`](super::ApprovalPolicyEngine) (it can only add
//!    restrictions).
//! 2. Dry-run the domain rule on a copy so a rule violation (owner-only,
//!    designated, duplicate vote) is a precise error, then call
//!    [`ApprovalRepo::decide`], the **atomic** decision point: of N concurrent
//!    decisions exactly one is applied, the others fail with
//!    `session_conflict` carrying the recorded decision.
//! 3. Commit one idempotent follow-up batch: the `permission.*` event and, when
//!    nothing else is pending, session (and turn) `waiting_for_approval ->
//!    running`.
//! 4. Wake the runtime ([`RuntimeControl::notify_approval_resolved`]) best
//!    effort: the decision is already durable, so a failure here only delays
//!    the runtime until its own polling / recovery.
//!
//! An approval may carry a [`GrantRequest`] ("allow for this session /
//! workspace / project"). The scope must be one the broker offered
//! ([`ApprovalRequest::offered_scopes`]); otherwise the call is refused before
//! anything is decided. The grant is created through
//! [`ApprovalPolicyEngine::create_grant`](super::ApprovalPolicyEngine::create_grant)
//! after the approval is durable and **before** the runtime is woken, so the
//! next identical tool call already sees it. A refused grant never undoes the
//! approval; [`DecisionResult::grant`] reports what happened. A crash between
//! the decision and the grant loses only the grant (the approval stands).
//!
//! # Crash safety
//!
//! `ApprovalRepo::decide` cannot carry events or a session transition (it is
//! not a [`WriteOp`]), so steps 2 and 3 are separate commits. The follow-up is
//! idempotent (event idempotency key `approval-resolved:<id>`, state writes
//! only when state still needs the change) and
//! [`ApprovalService::reconcile_session`] finishes it for any resolved approval
//! whose event is missing. The recovery service calls it for every active
//! session at startup. An approval is never resolved twice and an expired
//! approval never becomes approved.
//!
//! [`RuntimeControl::notify_approval_resolved`]: super::RuntimeControl::notify_approval_resolved
//! [`WriteOp`]: crate::ports::WriteOp

use std::sync::Arc;
use std::time::Duration;

use craft_domain::authz::Operation;
use craft_domain::entities::{ApprovalRequest, Approver, DecisionKind, DecisionOutcome};
use craft_domain::errors::DomainError;
use craft_domain::events::payloads::{PermissionExpiredPayload, PermissionResolvedPayload};
use craft_domain::events::{EventKind, EventPayload, EventType, NewEvent};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::UserId;
use craft_domain::ids::{ApprovalId, SessionId};
use craft_domain::state::{ApprovalStatus, SessionStatus, TurnStatus};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::context::{CommandCtx, ServiceContext};
use super::error::{ServiceError, ServiceResult};
use super::external::{GrantOutcome, GrantRequest, PolicyVerdict};
use super::principal::Principal;
use super::transitions::move_session;
use crate::ports::{AppendOptions, MAX_PAGE_LIMIT, PortError, Precondition, WriteBatch};

/// Result of a successful [`ApprovalService::decide`].
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionResult {
    /// The approval as stored after the decision.
    pub approval: ApprovalRequest,
    /// Domain outcome (`StillPending` for a partial N-of-M approval).
    pub outcome: DecisionOutcome,
    /// Whether this call moved the session `waiting_for_approval -> running`.
    pub session_resumed: bool,
    /// What became of the requested grant (`None`: none was requested).
    pub grant: Option<GrantOutcome>,
}

/// Approval use cases.
#[derive(Debug, Clone)]
pub struct ApprovalService {
    ctx: Arc<ServiceContext>,
}

impl ApprovalService {
    /// New service over `ctx`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self { ctx }
    }

    /// Pending approvals of a session (any access level may look).
    pub async fn list_pending(
        &self,
        principal: &Principal,
        session: &SessionId,
    ) -> ServiceResult<Vec<ApprovalRequest>> {
        self.ctx
            .authorize_session(principal, session, Operation::Get)
            .await?;
        Ok(self.ctx.ports.approvals.list_pending(session).await?)
    }

    /// One approval, if its session is visible to the caller.
    pub async fn get(
        &self,
        principal: &Principal,
        id: &ApprovalId,
    ) -> ServiceResult<ApprovalRequest> {
        let approval = self.ctx.ports.approvals.get(id).await?;
        self.ctx
            .authorize_session(principal, &approval.session_id, Operation::Get)
            .await
            .map_err(|e| {
                if e.kind() == super::ErrorKind::NotFound {
                    ServiceError::not_found("approval", id)
                } else {
                    e
                }
            })?;
        Ok(approval)
    }

    /// Approve (sugar for [`decide`](Self::decide)).
    pub async fn approve(
        &self,
        principal: &Principal,
        session: &SessionId,
        id: &ApprovalId,
        reason: Option<String>,
    ) -> ServiceResult<DecisionResult> {
        self.decide(principal, session, id, DecisionKind::Approve, reason)
            .await
    }

    /// Reject (sugar for [`decide`](Self::decide)).
    pub async fn reject(
        &self,
        principal: &Principal,
        session: &SessionId,
        id: &ApprovalId,
        reason: Option<String>,
    ) -> ServiceResult<DecisionResult> {
        self.decide(principal, session, id, DecisionKind::Reject, reason)
            .await
    }

    /// Record one decision. See the [module docs](self) for the flow.
    pub async fn decide(
        &self,
        principal: &Principal,
        session_id: &SessionId,
        id: &ApprovalId,
        decision: DecisionKind,
        reason: Option<String>,
    ) -> ServiceResult<DecisionResult> {
        self.decide_with_grant(principal, session_id, id, decision, reason, None)
            .await
    }

    /// Record one decision, optionally remembering an approval as a grant.
    ///
    /// # Errors
    ///
    /// As [`decide`](Self::decide); additionally `validation` (nothing is
    /// decided) when `grant` accompanies a rejection, names a scope the
    /// approval does not offer, or expires in the past.
    pub async fn decide_with_grant(
        &self,
        principal: &Principal,
        session_id: &SessionId,
        id: &ApprovalId,
        decision: DecisionKind,
        reason: Option<String>,
        grant: Option<GrantRequest>,
    ) -> ServiceResult<DecisionResult> {
        let cmd = self.ctx.command(principal, "approval.decide");
        self.ctx
            .traced(&cmd, Some(*session_id), async {
                let (_, access) = self
                    .ctx
                    .authorize_session(principal, session_id, Operation::ResolveApproval)
                    .await?;
                let access_level =
                    access
                        .level_for(Operation::ResolveApproval)
                        .ok_or_else(|| {
                            ServiceError::authorization("session.resolve_approval", "approver")
                        })?;
                let approval = self.ctx.ports.approvals.get(id).await?;
                if approval.session_id != *session_id {
                    return Err(ServiceError::not_found("approval", id));
                }
                if approval.status != ApprovalStatus::Pending {
                    return Err(conflict_for(&approval));
                }
                if let Some(g) = &grant {
                    validate_grant(&approval, decision, g, self.ctx.now())?;
                }
                if let PolicyVerdict::Deny { reason } = self
                    .ctx
                    .collab
                    .approval_policy
                    .check_decision(&approval, decision, principal.user_id)
                    .await?
                {
                    return Err(
                        ServiceError::authorization("session.resolve_approval", "policy")
                            .with_detail("policy_reason", reason),
                    );
                }
                let approver = Approver {
                    user_id: principal.user_id,
                    access_level,
                    client_id: principal.client_id,
                };
                let now = self.ctx.now();
                // Dry run: precise errors for rule violations, no side effect.
                match approval
                    .clone()
                    .decide(approver, decision, reason.clone(), now)
                {
                    Ok(_) => {}
                    Err(DomainError::Conflict(_)) => return Err(conflict_for(&approval)),
                    Err(e) => return Err(e.into()),
                }
                let (stored, outcome) = match self
                    .ctx
                    .ports
                    .approvals
                    .decide(id, approver, decision, reason, now)
                    .await
                {
                    Ok(v) => v,
                    Err(PortError::Constraint(m)) if m.contains("may not perform") => {
                        return Err(ServiceError::authorization(
                            "session.resolve_approval",
                            "approver",
                        ));
                    }
                    Err(PortError::Conflict { .. }) => {
                        // Lost the race: report the winner's decision.
                        let current = self.ctx.ports.approvals.get(id).await?;
                        return Err(conflict_for(&current));
                    }
                    Err(e) => return Err(e.into()),
                };
                match outcome {
                    DecisionOutcome::StillPending { .. } => Ok(DecisionResult {
                        approval: stored,
                        outcome,
                        session_resumed: false,
                        grant: None,
                    }),
                    DecisionOutcome::Expired => {
                        finalize_resolution(&self.ctx, &cmd, &stored).await?;
                        Err(ServiceError::conflict("approval has expired")
                            .with_detail("status", "expired")
                            .with_detail("approval_id", id.to_string()))
                    }
                    DecisionOutcome::Approved | DecisionOutcome::Rejected => {
                        // Grant before waking the runtime: the next identical
                        // call must already see it.
                        let grant = match (&grant, outcome) {
                            (Some(g), DecisionOutcome::Approved) => {
                                Some(self.create_grant(&stored, g, principal.user_id, now).await)
                            }
                            _ => None,
                        };
                        let session_resumed = finalize_resolution(&self.ctx, &cmd, &stored).await?;
                        Ok(DecisionResult {
                            approval: stored,
                            outcome,
                            session_resumed,
                            grant,
                        })
                    }
                }
            })
            .await
    }

    async fn create_grant(
        &self,
        approval: &ApprovalRequest,
        grant: &GrantRequest,
        approver: UserId,
        now: chrono::DateTime<chrono::Utc>,
    ) -> GrantOutcome {
        match self
            .ctx
            .collab
            .approval_policy
            .create_grant(approval, grant, approver, now)
            .await
        {
            Ok(outcome) => outcome,
            Err(e) => {
                tracing::warn!(
                    component = "application",
                    operation = "approval.grant",
                    session_id = %approval.session_id,
                    approval_id = %approval.id,
                    error = %e,
                    "grant could not be stored; the approval stands"
                );
                GrantOutcome::refused(
                    grant.scope,
                    "grant.backend",
                    "the grant could not be stored; the approval stands",
                )
            }
        }
    }

    /// Finish the follow-up (event, session resume, runtime wake-up) of every
    /// resolved approval of `session` whose event is missing. Idempotent.
    /// Operator only. Returns the number of approvals completed.
    pub async fn reconcile(
        &self,
        principal: &Principal,
        session: &SessionId,
    ) -> ServiceResult<u32> {
        principal.require_operator("approval.reconcile")?;
        let cmd = self.ctx.command(principal, "approval.reconcile");
        self.ctx
            .traced(
                &cmd,
                Some(*session),
                reconcile_session(&self.ctx, &cmd, session),
            )
            .await
    }
}

/// Refuse a grant the broker would not create, before anything is decided.
fn validate_grant(
    approval: &ApprovalRequest,
    decision: DecisionKind,
    grant: &GrantRequest,
    now: chrono::DateTime<chrono::Utc>,
) -> ServiceResult<()> {
    if decision != DecisionKind::Approve {
        return Err(ServiceError::validation(
            "scope",
            "only an approval can be remembered as a grant",
        ));
    }
    if !approval.offered_scopes.contains(&grant.scope) {
        let offered: Vec<&str> = approval.offered_scopes.iter().map(|s| s.as_str()).collect();
        return Err(ServiceError::validation(
            "scope",
            format!(
                "scope `{}` is not offered for this approval (offered: once{}{})",
                grant.scope.as_str(),
                if offered.is_empty() { "" } else { ", " },
                offered.join(", ")
            ),
        ));
    }
    if grant.expires_at.is_some_and(|e| e <= now) {
        return Err(ServiceError::validation(
            "expires_at",
            "must be in the future",
        ));
    }
    Ok(())
}

/// Domain-level `session_conflict` describing an already-resolved approval.
fn conflict_for(approval: &ApprovalRequest) -> ServiceError {
    let mut e = ServiceError::conflict(format!("approval already {}", approval.status))
        .with_detail("approval_id", approval.id.to_string())
        .with_detail("status", approval.status.as_str());
    if let Some(d) = approval.decisions.last() {
        e = e.with_detail(
            "existing_decision",
            serde_json::json!({
                "decided_by": d.decided_by.to_string(),
                "decision": match d.decision {
                    DecisionKind::Approve => "approve",
                    DecisionKind::Reject => "reject",
                },
            }),
        );
    }
    e
}

fn resolved_kind(status: ApprovalStatus) -> Option<EventType> {
    match status {
        ApprovalStatus::Approved => Some(EventType::PermissionApproved),
        ApprovalStatus::Rejected => Some(EventType::PermissionRejected),
        ApprovalStatus::Expired => Some(EventType::PermissionExpired),
        ApprovalStatus::Pending | ApprovalStatus::Cancelled => None,
    }
}

fn resolution_event(
    ctx: &ServiceContext,
    cmd: &CommandCtx,
    approval: &ApprovalRequest,
) -> ServiceResult<Option<NewEvent>> {
    let payload = match approval.status {
        ApprovalStatus::Approved => EventPayload::PermissionApproved(PermissionResolvedPayload {
            approval_id: approval.id,
            decisions: approval.decisions.clone(),
            approval: Some(Box::new(approval.clone())),
        }),
        ApprovalStatus::Rejected => EventPayload::PermissionRejected(PermissionResolvedPayload {
            approval_id: approval.id,
            decisions: approval.decisions.clone(),
            approval: Some(Box::new(approval.clone())),
        }),
        ApprovalStatus::Expired => EventPayload::PermissionExpired(PermissionExpiredPayload {
            approval_id: approval.id,
            expired_at: approval.resolved_at.unwrap_or(approval.expires_at),
            approval: Some(Box::new(approval.clone())),
        }),
        ApprovalStatus::Pending | ApprovalStatus::Cancelled => return Ok(None),
    };
    Ok(Some(
        ctx.event(cmd, approval.session_id, payload)?
            .with_turn(approval.turn_id),
    ))
}

/// Idempotent follow-up of a resolved approval: append the `permission.*`
/// event and resume the session/turn when nothing else is pending, all in one
/// batch. Returns whether *this call* resumed the session.
pub(crate) async fn finalize_resolution(
    ctx: &ServiceContext,
    cmd: &CommandCtx,
    approval: &ApprovalRequest,
) -> ServiceResult<bool> {
    let Some(_) = resolved_kind(approval.status) else {
        return Ok(false);
    };
    let key = IdempotencyKey::new(format!("approval-resolved:{}", approval.id))?;
    let resumed = ctx
        .retry_races(|| {
            let key = key.clone();
            async move {
                let session = ctx.ports.sessions.get(&approval.session_id).await?;
                let pending = ctx
                    .ports
                    .approvals
                    .list_pending(&approval.session_id)
                    .await?;
                let mut batch = WriteBatch::new();
                let mut resumed = false;
                if session.value.status == SessionStatus::WaitingForApproval && pending.is_empty() {
                    let mut s = session.value.clone();
                    let mut events = Vec::new();
                    if let Some(ev) = move_session(
                        ctx,
                        cmd,
                        &mut s,
                        SessionStatus::Running,
                        Some("approval resolved"),
                    )? {
                        events.push(ev);
                    }
                    batch = batch.session(s, Precondition::Revision(session.revision));
                    resumed = true;
                    if let Some(ev) = resolution_event(ctx, cmd, approval)? {
                        events.insert(0, ev);
                    }
                    if let Ok(turn) = ctx.ports.turns.get(&approval.turn_id).await
                        && turn.value.status == TurnStatus::WaitingForApproval
                        && !pending.iter().any(|p| p.turn_id == approval.turn_id)
                    {
                        let mut t = turn.value.clone();
                        t.transition(TurnStatus::Running, ctx.now())?;
                        batch = batch.turn(t, Precondition::Revision(turn.revision));
                    }
                    batch = batch.append_events(
                        approval.session_id,
                        events,
                        AppendOptions::idempotent(key),
                    );
                } else {
                    let events: Vec<NewEvent> =
                        resolution_event(ctx, cmd, approval)?.into_iter().collect();
                    batch = batch.append_events(
                        approval.session_id,
                        events,
                        AppendOptions::idempotent(key),
                    );
                }
                ctx.ports.uow.commit(batch).await?;
                Ok::<bool, ServiceError>(resumed)
            }
        })
        .await?;
    if let Err(e) = ctx
        .collab
        .runtime_control
        .notify_approval_resolved(&approval.session_id, approval)
        .await
    {
        tracing::warn!(
            component = "application",
            operation = cmd.operation,
            session_id = %approval.session_id,
            error = %e,
            "runtime wake-up after approval resolution failed; the decision is durable"
        );
    }
    Ok(resumed)
}

/// Complete the follow-up of every resolved approval of `session` that has no
/// `permission.*` event yet. Returns the number completed.
pub(crate) async fn reconcile_session(
    ctx: &ServiceContext,
    cmd: &CommandCtx,
    session: &SessionId,
) -> ServiceResult<u32> {
    let approvals = ctx.ports.approvals.list_by_session(session).await?;
    let mut done = 0;
    for approval in approvals {
        let Some(kind) = resolved_kind(approval.status) else {
            continue;
        };
        let existing = ctx
            .ports
            .events
            .read_by_type(session, &[EventKind::Known(kind)], None, MAX_PAGE_LIMIT)
            .await?;
        let has_event = existing.iter().any(|e| match e.payload() {
            EventPayload::PermissionApproved(p) | EventPayload::PermissionRejected(p) => {
                p.approval_id == approval.id
            }
            EventPayload::PermissionExpired(p) => p.approval_id == approval.id,
            _ => false,
        });
        if !has_event {
            finalize_resolution(ctx, cmd, &approval).await?;
            done += 1;
        }
    }
    Ok(done)
}

/// What one sweep did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SweepReport {
    /// Approvals expired by this sweep.
    pub expired: usize,
    /// Approvals whose follow-up failed (retried by reconciliation).
    pub failed: usize,
}

/// Expires approvals past their deadline. Owns no task by itself; see
/// [`start`](Self::start).
#[derive(Debug, Clone)]
pub struct ApprovalSweeper {
    ctx: Arc<ServiceContext>,
}

impl ApprovalSweeper {
    /// A sweeper over `ctx`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self { ctx }
    }

    /// One pass: expire everything due and emit `permission.expired`.
    ///
    /// An expired approval is a **denial**: it never becomes approved. When it
    /// was the last pending approval of a `waiting_for_approval` session the
    /// session returns to `running` so the runtime can proceed with the
    /// denial (it reads the approval status).
    pub async fn run_once(&self) -> ServiceResult<SweepReport> {
        let cmd = self.ctx.system_command("approval.sweep");
        self.ctx
            .traced(&cmd, None, async {
                let expired = self.ctx.ports.approvals.expire_due(self.ctx.now()).await?;
                let mut report = SweepReport::default();
                for approval in &expired {
                    match finalize_resolution(&self.ctx, &cmd, approval).await {
                        Ok(_) => report.expired += 1,
                        Err(e) => {
                            report.failed += 1;
                            tracing::warn!(
                                component = "application",
                                operation = "approval.sweep",
                                session_id = %approval.session_id,
                                error = %e,
                                "expiry follow-up failed; reconciliation will retry"
                            );
                        }
                    }
                }
                Ok(report)
            })
            .await
    }

    /// Start the periodic sweep task, owned by the returned handle.
    #[must_use]
    pub fn start(ctx: Arc<ServiceContext>) -> SweeperHandle {
        let cancel = CancellationToken::new();
        let mut tasks = JoinSet::new();
        let sweeper = Self::new(ctx.clone());
        let token = cancel.clone();
        let interval = ctx.limits.approvals.sweep_interval;
        tasks.spawn(async move {
            loop {
                tokio::select! {
                    () = token.cancelled() => break,
                    () = tokio::time::sleep(interval) => {
                        if let Err(e) = sweeper.run_once().await {
                            tracing::warn!(
                                component = "application",
                                operation = "approval.sweep",
                                error = %e,
                                "approval sweep failed"
                            );
                        }
                    }
                }
            }
        });
        SweeperHandle { cancel, tasks }
    }
}

/// Owner of the sweeper task. Dropping it cancels and aborts the task.
#[derive(Debug)]
pub struct SweeperHandle {
    cancel: CancellationToken,
    tasks: JoinSet<()>,
}

impl SweeperHandle {
    /// Whether the task is still running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        !self.tasks.is_empty()
    }

    /// Signal shutdown and wait up to `deadline` for the task to finish.
    /// Returns `true` for a graceful stop, `false` when the task had to be
    /// aborted at the deadline.
    pub async fn shutdown(mut self, deadline: Duration) -> bool {
        self.cancel.cancel();
        let drained = tokio::time::timeout(deadline, async {
            while self.tasks.join_next().await.is_some() {}
        })
        .await
        .is_ok();
        if !drained {
            self.tasks.abort_all();
            while self.tasks.join_next().await.is_some() {}
        }
        drained
    }
}

impl Drop for SweeperHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.tasks.abort_all();
    }
}
