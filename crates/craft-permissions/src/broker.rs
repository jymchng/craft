//! The permission broker: the single choke point every tool must pass.
//!
//! # Flow
//!
//! ```text
//! tool ──authorize(req, ctx)──▶ broker ──rules_for──▶ PolicyStore
//!                                  │ evaluate (pure engine)
//!                                  ├─ Allow ─▶ audit ─▶ Granted{permit}
//!                                  ├─ Deny  ─▶ audit ─▶ Denied
//!                                  └─ Ask   ─▶ ApprovalSink.create ─▶ Pending{approval_id}
//!
//! client ─resolve(id, approver, verdict)─▶ broker ─decide_atomic─▶ ApprovalSink
//! runtime ─wait_for_resolution(id)─▶ Resolved{ Granted{permit} | Denied }
//! ```
//!
//! The broker owns **no authoritative state**: policies come from a
//! [`PolicyStore`], approvals live in an [`ApprovalSink`], the audit trail goes
//! to an [`AuditSink`]. Dropping the broker (or restarting the process) loses
//! nothing; a pending approval is found again through
//! [`ApprovalSink::find_by_tool_execution`] when the runtime re-issues the
//! request after recovery.
//!
//! Every failure path fails **closed**: a policy-store, approval-store or
//! (for grants) audit failure is an `Err`, never a `Granted`.

use std::sync::Arc;
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use craft_domain::clock::Clock;
use craft_domain::entities::{
    ApprovalRequest, Approver, DecisionKind, DecisionOutcome, NewApprovalRequest, PermissionMode,
    PolicyEffect,
};
use craft_domain::ids::{ApprovalId, PolicyId};
use craft_domain::state::ApprovalStatus;
use craft_observability::Redactor;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::audit::{AuditKind, AuditRecord, AuditSink};
use crate::engine::{Decision, Evaluation, PolicyEngine, ReasonKind};
use crate::error::PermissionError;
use crate::grant::{GrantError, GrantLimits, GrantSpec, grant_rules_for_approval, offered_scopes};
use crate::permit::{ExecutionPermit, PermitSource, request_fingerprint};
use crate::request::{AuthContext, PermissionRequest, Target};
use crate::sink::{
    ApprovalRecord, ApprovalSink, ApprovalSubject, DecisionApplied, DecisionRequest,
};
use crate::store::PolicyStore;

/// Why an action was not authorized.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DenialCause {
    /// A deny policy (or a deny default) matched.
    Policy,
    /// An approver rejected the request.
    ApprovalRejected(ApprovalId),
    /// The approval deadline passed without a decision.
    ApprovalExpired(ApprovalId),
    /// The approval was cancelled.
    ApprovalCancelled(ApprovalId),
    /// The session's permission mode forbids the action (`plan` mode is
    /// read-only).
    PermissionMode(PermissionMode),
}

/// Result of [`PermissionBroker::authorize`].
///
/// `Granted` is the **only** way to obtain an [`ExecutionPermit`].
#[derive(Debug)]
#[non_exhaustive]
pub enum Authorization {
    /// Run the action; present the permit to the tool executor.
    Granted {
        /// Why it was allowed.
        evaluation: Evaluation,
        /// Proof of authorization.
        permit: ExecutionPermit,
    },
    /// Do not run the action.
    Denied {
        /// Why it was denied.
        evaluation: Evaluation,
        /// What caused the denial.
        cause: DenialCause,
    },
    /// A human must decide first; wait with
    /// [`PermissionBroker::wait_for_resolution`].
    Pending {
        /// Identifier of the created (or re-used) approval.
        approval_id: ApprovalId,
        /// The approval request clients are shown.
        request: ApprovalRequest,
    },
}

/// What an approver decides, with an optional "remember this" grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalVerdict {
    /// Approve or reject.
    pub kind: DecisionKind,
    /// Free-text reason (redacted before storage).
    pub reason: Option<String>,
    /// Remember an approval as a policy. Ignored for rejections and for
    /// multi-approver rules.
    pub grant: Option<GrantSpec>,
}

impl ApprovalVerdict {
    /// Approve once.
    #[must_use]
    pub fn approve() -> Self {
        Self {
            kind: DecisionKind::Approve,
            reason: None,
            grant: None,
        }
    }

    /// Reject, with a reason.
    #[must_use]
    pub fn reject(reason: impl Into<String>) -> Self {
        Self {
            kind: DecisionKind::Reject,
            reason: Some(reason.into()),
            grant: None,
        }
    }

    /// Attach a grant.
    #[must_use]
    pub fn with_grant(mut self, grant: GrantSpec) -> Self {
        self.grant = Some(grant);
        self
    }
}

/// Result of [`PermissionBroker::resolve`].
#[derive(Debug)]
pub struct Resolution {
    /// Outcome of the approval after this call.
    pub outcome: DecisionOutcome,
    /// The approval after this call.
    pub record: ApprovalRecord,
    /// Nothing was written: an idempotent repeat, or the approval had
    /// already expired.
    pub replayed: bool,
    /// Policies created by the requested grant.
    pub granted_policy_ids: Vec<PolicyId>,
    /// Why a requested grant was not created (the decision still stands).
    pub grant_error: Option<GrantError>,
}

/// A resolved approval, ready for the runtime to resume from.
#[derive(Debug)]
pub struct Resolved {
    /// Final state of the approval.
    pub record: ApprovalRecord,
    /// Final status (`Approved`, `Rejected`, `Expired`, `Cancelled`).
    pub status: ApprovalStatus,
    authorization: Authorization,
}

impl Resolved {
    /// The authorization the runtime resumes with: `Granted` (with a permit)
    /// only for an approved request, `Denied` otherwise.
    #[must_use]
    pub fn authorization(&self) -> &Authorization {
        &self.authorization
    }

    /// Consume into the authorization.
    #[must_use]
    pub fn into_authorization(self) -> Authorization {
        self.authorization
    }
}

/// Broker tuning.
#[derive(Debug, Clone)]
pub struct BrokerConfig {
    /// Effect when no policy matches. Product default: `Ask`.
    pub default_policy: PolicyEffect,
    /// How long a permit stays valid after it is issued.
    pub permit_ttl: Duration,
    /// Upper bound between re-reads of the approval while waiting. Wake-ups
    /// from this process are immediate; this bounds the latency of decisions
    /// made elsewhere (another daemon, a restart) and of expiry.
    pub poll_interval: StdDuration,
    /// Limits for grants created from approvals.
    pub grant_limits: GrantLimits,
    /// Operator switch for [`PermissionMode::Bypass`]. Off by default: a
    /// session whose stored mode is `bypass` is then evaluated as `default`.
    pub allow_bypass_mode: bool,
}

impl Default for BrokerConfig {
    fn default() -> Self {
        Self {
            default_policy: PolicyEffect::Ask,
            permit_ttl: Duration::minutes(5),
            poll_interval: StdDuration::from_millis(500),
            grant_limits: GrantLimits::default(),
            allow_bypass_mode: false,
        }
    }
}

/// The permission broker. Cheap to share behind an `Arc`.
#[derive(Debug)]
pub struct PermissionBroker {
    sink: Arc<dyn ApprovalSink>,
    policies: Arc<dyn PolicyStore>,
    audit: Arc<dyn AuditSink>,
    clock: Arc<dyn Clock>,
    redactor: Arc<Redactor>,
    config: BrokerConfig,
    /// Bumped on every state change made through this broker. Waiters treat
    /// it as a hint only; the sink is the source of truth.
    changed: watch::Sender<u64>,
}

const MAX_DESCRIPTION_CHARS: usize = 400;
const MAX_PAYLOAD_CHARS: usize = 1800;

fn clip(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

impl PermissionBroker {
    /// Build a broker over the given collaborators.
    #[must_use]
    pub fn new(
        sink: Arc<dyn ApprovalSink>,
        policies: Arc<dyn PolicyStore>,
        audit: Arc<dyn AuditSink>,
        clock: Arc<dyn Clock>,
        redactor: Arc<Redactor>,
        config: BrokerConfig,
    ) -> Self {
        let (changed, _) = watch::channel(0);
        Self {
            sink,
            policies,
            audit,
            clock,
            redactor,
            config,
            changed,
        }
    }

    fn notify(&self) {
        self.changed.send_modify(|v| *v = v.wrapping_add(1));
    }

    fn redact(&self, s: &str) -> String {
        self.redactor.redact_str(s).into_owned()
    }

    // ----- audit helpers

    async fn audit_required(&self, rec: AuditRecord) -> Result<(), PermissionError> {
        self.audit.record(rec).await.map_err(PermissionError::from)
    }

    async fn audit_best_effort(&self, rec: AuditRecord) {
        if let Err(e) = self.audit.record(rec).await {
            tracing::warn!(error = %e, "failed to write permission audit record");
        }
    }

    fn eval_audit(
        &self,
        kind: AuditKind,
        req: &PermissionRequest,
        ctx: &AuthContext,
        eval: &Evaluation,
        approval_id: Option<ApprovalId>,
    ) -> AuditRecord {
        AuditRecord {
            at: eval.evaluated_at,
            kind,
            session_id: req.scope.session_id,
            turn_id: Some(ctx.turn_id),
            tool_execution_id: ctx.tool_execution_id,
            agent: Some(ctx.requesting_agent.clone()),
            actor: ctx.actor,
            category: req.category,
            tool_id: req.tool_id.clone(),
            target: eval.target_summary.clone(),
            decision: Some(eval.decision),
            matched_policy_ids: eval.matched_policy_ids.clone(),
            risk_level: eval.risk_level,
            approval_id,
            approver: None,
            approval_status: None,
            explanation: self.redact(&eval.explain()),
        }
    }

    fn record_audit(
        &self,
        kind: AuditKind,
        record: &ApprovalRecord,
        at: DateTime<Utc>,
        approver: Option<craft_domain::ids::UserId>,
        explanation: String,
    ) -> AuditRecord {
        AuditRecord {
            at,
            kind,
            session_id: record.request.session_id,
            turn_id: Some(record.request.turn_id),
            tool_execution_id: record.request.tool_execution_id,
            agent: Some(record.request.requesting_agent.clone()),
            actor: None,
            category: record.subject.category,
            tool_id: record.subject.tool_id.clone(),
            target: record.subject.target_summary.clone(),
            decision: None,
            matched_policy_ids: Vec::new(),
            risk_level: record.request.risk_level,
            approval_id: Some(record.request.id),
            approver,
            approval_status: Some(record.request.status),
            explanation: self.redact(&explanation),
        }
    }

    // ----- authorize

    /// Authorize one action. See the module documentation for the flow.
    ///
    /// Idempotent for retried tool executions: when `ctx.tool_execution_id`
    /// is set and a matching approval already exists (same scopes, same
    /// request fingerprint), that approval is re-used instead of creating a
    /// duplicate. This is how a runtime that restarted while an approval was
    /// pending (AC-009) or after it was approved (AC-010) resumes.
    ///
    /// # Errors
    ///
    /// Any backend failure. The caller must treat every `Err` as a denial.
    pub async fn authorize(
        &self,
        req: PermissionRequest,
        ctx: &AuthContext,
    ) -> Result<Authorization, PermissionError> {
        let now = self.clock.now();
        let rules = self.policies.rules_for(&req.scope).await?;
        // The mode is durable session state read from the control plane,
        // never something the caller supplies; a failed read fails closed.
        let mode = self.policies.permission_mode(&req.scope).await?;
        // Pre-approvals only ever turn a default `Ask` into `Allow`; failing
        // to read them leaves the action asking (the safe direction).
        let pre_approvals = match self.policies.pre_approvals(&req.scope, ctx.turn_id).await {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(error = %e, "cannot read the turn's pre-approvals; none apply");
                Vec::new()
            }
        };
        let engine = PolicyEngine::new(self.config.default_policy, self.redactor.clone())
            .with_rules(rules)
            .with_pre_approvals(pre_approvals)
            .with_mode(mode, self.config.allow_bypass_mode);
        let eval = engine.evaluate(&req, now);

        match eval.decision {
            Decision::Allow => {
                self.audit_required(self.eval_audit(AuditKind::Evaluation, &req, ctx, &eval, None))
                    .await?;
                let mut valid_until = now + self.config.permit_ttl;
                if let Some(e) = eval.expires_at {
                    valid_until = valid_until.min(e);
                }
                let source = if eval.matched_policy_ids.is_empty() {
                    PermitSource::DefaultPolicy
                } else {
                    PermitSource::Policy(eval.matched_policy_ids.clone())
                };
                let permit = ExecutionPermit::issue(&req, source, now, valid_until);
                Ok(Authorization::Granted {
                    evaluation: eval,
                    permit,
                })
            }
            Decision::Deny => {
                self.audit_best_effort(self.eval_audit(
                    AuditKind::Evaluation,
                    &req,
                    ctx,
                    &eval,
                    None,
                ))
                .await;
                let cause = if eval.reason_kind == ReasonKind::PermissionMode {
                    DenialCause::PermissionMode(engine.effective_mode())
                } else {
                    DenialCause::Policy
                };
                Ok(Authorization::Denied {
                    evaluation: eval,
                    cause,
                })
            }
            Decision::Ask => self.ask(&req, ctx, eval, now).await,
        }
    }

    async fn ask(
        &self,
        req: &PermissionRequest,
        ctx: &AuthContext,
        eval: Evaluation,
        now: DateTime<Utc>,
    ) -> Result<Authorization, PermissionError> {
        let fingerprint = request_fingerprint(req);

        if let Some(te) = ctx.tool_execution_id
            && let Some(existing) = self.sink.find_by_tool_execution(te).await?
            && existing.subject.fingerprint == fingerprint
            && existing.subject.scope == req.scope
        {
            let mut existing = existing;
            if existing.request.status == ApprovalStatus::Pending
                && existing.request.is_past_deadline(now)
            {
                self.expire_due(now).await?;
                if let Some(fresh) = self.sink.get(existing.request.id).await? {
                    existing = fresh;
                }
            }
            match existing.request.status {
                ApprovalStatus::Pending => {
                    self.audit_best_effort(self.eval_audit(
                        AuditKind::ApprovalReused,
                        req,
                        ctx,
                        &eval,
                        Some(existing.request.id),
                    ))
                    .await;
                    return Ok(Authorization::Pending {
                        approval_id: existing.request.id,
                        request: existing.request,
                    });
                }
                ApprovalStatus::Approved => {
                    self.audit_required(self.eval_audit(
                        AuditKind::ApprovalReused,
                        req,
                        ctx,
                        &eval,
                        Some(existing.request.id),
                    ))
                    .await?;
                    return Ok(self.authorization_for(existing, now));
                }
                ApprovalStatus::Rejected => {
                    return Ok(self.authorization_for(existing, now));
                }
                // An expired or cancelled approval never carries over: a new
                // request must be created.
                ApprovalStatus::Expired | ApprovalStatus::Cancelled => {}
            }
        }

        let raw = req.target.raw();
        let target_summary = eval.target_summary.clone();
        let description = req.description.clone().unwrap_or_else(|| {
            if target_summary.is_empty() {
                format!("{:?} requested", req.category)
            } else {
                format!("{:?}: {target_summary}", req.category)
            }
        });
        let description: String = clip(&self.redact(&description), MAX_DESCRIPTION_CHARS)
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let description = if description.trim().is_empty() {
            format!("{:?} requested", req.category)
        } else {
            description
        };
        let payload = clip(
            &self.redact(&format!("{target_summary} | {}", eval.reason)),
            MAX_PAYLOAD_CHARS,
        );
        let mut request = ApprovalRequest::new(
            NewApprovalRequest {
                session_id: req.scope.session_id,
                turn_id: ctx.turn_id,
                runtime_id: ctx.runtime_id,
                tool_execution_id: ctx.tool_execution_id,
                requesting_agent: ctx.requesting_agent.clone(),
                action_description: description,
                risk_level: eval.risk_level,
                requested_permissions: vec![req.category],
                request_payload_summary: payload,
                rule: ctx.approval_rule.clone(),
                expires_at: now + ctx.approval_ttl,
            },
            now,
        )?;
        let grantable_target = match &req.target {
            Target::None => Some(Target::None),
            t if self.redactor.redact_str(raw) == raw => Some(t.clone()),
            _ => None,
        };
        let subject = ApprovalSubject {
            scope: req.scope.clone(),
            category: req.category,
            tool_id: req.tool_id.clone(),
            target_kind: req.target.kind(),
            target_summary,
            fingerprint,
            risk_level: eval.risk_level,
            workspace_root: req.workspace_root.clone(),
            grantable_target,
        };
        // Offer exactly the grant scopes `resolve` would accept, so a client
        // never shows an option that the broker then refuses.
        request.offered_scopes = offered_scopes(&subject, &request.rule, &self.config.grant_limits);
        let record = ApprovalRecord {
            request: request.clone(),
            subject,
            fencing: ctx.fencing,
        };
        self.sink.create(record).await?;
        self.audit_best_effort(self.eval_audit(
            AuditKind::ApprovalRequested,
            req,
            ctx,
            &eval,
            Some(request.id),
        ))
        .await;
        self.notify();
        Ok(Authorization::Pending {
            approval_id: request.id,
            request,
        })
    }

    /// Turn a resolved approval into the authorization the runtime resumes
    /// with. Only `Approved` yields a permit.
    fn authorization_for(&self, record: ApprovalRecord, now: DateTime<Utc>) -> Authorization {
        let id = record.request.id;
        let subject = &record.subject;
        let approved = record.request.status == ApprovalStatus::Approved;
        let (decision, kind, reason, cause) = match record.request.status {
            ApprovalStatus::Approved => (
                Decision::Allow,
                ReasonKind::ApprovalGranted,
                format!("approved via approval {id}"),
                None,
            ),
            ApprovalStatus::Rejected => (
                Decision::Deny,
                ReasonKind::ApprovalDenied,
                format!("rejected via approval {id}"),
                Some(DenialCause::ApprovalRejected(id)),
            ),
            ApprovalStatus::Expired => (
                Decision::Deny,
                ReasonKind::ApprovalDenied,
                format!("approval {id} expired without a decision"),
                Some(DenialCause::ApprovalExpired(id)),
            ),
            // Pending cannot reach here (callers only pass resolved records);
            // treat anything else as cancelled, i.e. denied.
            _ => (
                Decision::Deny,
                ReasonKind::ApprovalDenied,
                format!("approval {id} was cancelled"),
                Some(DenialCause::ApprovalCancelled(id)),
            ),
        };
        let evaluation = Evaluation {
            decision,
            matched_policy_ids: Vec::new(),
            reason_kind: kind,
            reason,
            risk_level: subject.risk_level,
            expires_at: None,
            category: subject.category,
            tool_id: subject.tool_id.clone(),
            target_summary: subject.target_summary.clone(),
            hazards: Vec::new(),
            parts: Vec::new(),
            evaluated_at: now,
            pre_approved_by: Vec::new(),
        };
        if approved {
            let permit = ExecutionPermit::issue_for_fingerprint(
                subject.scope.session_id,
                subject.category,
                subject.tool_id.clone(),
                subject.fingerprint.clone(),
                PermitSource::Approval(id),
                now,
                now + self.config.permit_ttl,
            );
            Authorization::Granted { evaluation, permit }
        } else {
            Authorization::Denied {
                evaluation,
                cause: cause.unwrap_or(DenialCause::ApprovalCancelled(id)),
            }
        }
    }

    // ----- resolve

    /// Apply an approver's decision.
    ///
    /// * The approver's access level must allow `ResolveApproval`, and the
    ///   approval's rule (any / owner-only / designated / N-of-M) must accept
    ///   them.
    /// * Exactly one of several concurrent decisions is applied; the others
    ///   fail with [`PermissionError::Conflict`]. Repeating your own decision
    ///   is idempotent (`replayed`).
    /// * At or after `expires_at` the result is `Expired`, never `Approved`.
    ///
    /// # Errors
    ///
    /// Unauthorized approvers, conflicts, unknown approvals and backend
    /// failures.
    pub async fn resolve(
        &self,
        approval_id: ApprovalId,
        approver: Approver,
        verdict: ApprovalVerdict,
        now: DateTime<Utc>,
    ) -> Result<Resolution, PermissionError> {
        let reason = verdict.reason.as_deref().map(|r| self.redact(r));
        let request = DecisionRequest {
            approver,
            kind: verdict.kind,
            reason,
            now,
        };
        let applied = match self
            .sink
            .decide_atomic(approval_id, request, ApprovalStatus::Pending)
            .await
        {
            Ok(a) => a,
            Err(e) => {
                let err: PermissionError = e.into();
                self.audit_refused(approval_id, &approver, &err, now).await;
                return Err(err);
            }
        };
        let DecisionApplied {
            outcome,
            record,
            replayed,
        } = applied;
        self.audit_best_effort(self.record_audit(
            AuditKind::ApprovalDecided,
            &record,
            now,
            Some(approver.user_id),
            format!(
                "decision {:?} by approver; outcome {outcome:?}{}",
                verdict.kind,
                if replayed { " (replayed)" } else { "" }
            ),
        ))
        .await;
        if !replayed {
            self.notify();
        }

        let mut granted_policy_ids = Vec::new();
        let mut grant_error = None;
        if let Some(spec) = &verdict.grant
            && !replayed
            && outcome == DecisionOutcome::Approved
        {
            match self.create_grant(&record, spec, approver, now).await {
                Ok(ids) => granted_policy_ids = ids,
                Err(e) => {
                    self.audit_best_effort(self.record_audit(
                        AuditKind::GrantRefused,
                        &record,
                        now,
                        Some(approver.user_id),
                        format!("grant refused: {e}"),
                    ))
                    .await;
                    grant_error = Some(e);
                }
            }
        }
        Ok(Resolution {
            outcome,
            record,
            replayed,
            granted_policy_ids,
            grant_error,
        })
    }

    async fn audit_refused(
        &self,
        id: ApprovalId,
        approver: &Approver,
        err: &PermissionError,
        now: DateTime<Utc>,
    ) {
        match self.sink.get(id).await {
            Ok(Some(record)) => {
                self.audit_best_effort(self.record_audit(
                    AuditKind::ApprovalDecisionRefused,
                    &record,
                    now,
                    Some(approver.user_id),
                    format!("decision refused: {err}"),
                ))
                .await;
            }
            _ => tracing::warn!(approval_id = %id, error = %err, "approval decision refused"),
        }
    }

    async fn create_grant(
        &self,
        record: &ApprovalRecord,
        spec: &GrantSpec,
        approver: Approver,
        now: DateTime<Utc>,
    ) -> Result<Vec<PolicyId>, GrantError> {
        let rules = grant_rules_for_approval(
            record,
            spec,
            approver.user_id,
            now,
            &self.config.grant_limits,
        )?;
        let ids: Vec<PolicyId> = rules.iter().map(|r| r.policy.id).collect();
        self.policies
            .add_rules(rules)
            .await
            .map_err(|e| GrantError::NotGrantable(e.to_string()))?;
        let mut rec = self.record_audit(
            AuditKind::GrantCreated,
            record,
            now,
            Some(approver.user_id),
            format!(
                "created {} grant polic(ies) for {:?}",
                ids.len(),
                spec.scope
            ),
        );
        rec.matched_policy_ids = ids.clone();
        self.audit_best_effort(rec).await;
        Ok(ids)
    }

    // ----- waiting, expiry, cancellation

    /// Wait until the approval is resolved (or expires) and return what the
    /// runtime resumes from.
    ///
    /// The durable sink is the source of truth. Wake-ups from this process
    /// come through a single bounded `watch` channel; decisions made
    /// elsewhere and deadlines are noticed within
    /// [`BrokerConfig::poll_interval`]. When the deadline passes the broker
    /// expires the approval itself, so a waiter never hangs on an abandoned
    /// request.
    ///
    /// # Errors
    ///
    /// [`PermissionError::WaitCancelled`] if `cancel` fires first (the
    /// approval stays pending), or a backend failure.
    pub async fn wait_for_resolution(
        &self,
        approval_id: ApprovalId,
        cancel: &CancellationToken,
    ) -> Result<Resolved, PermissionError> {
        let mut rx = self.changed.subscribe();
        loop {
            let record = self
                .sink
                .get(approval_id)
                .await?
                .ok_or_else(|| PermissionError::NotFound(approval_id.to_string()))?;
            let now = self.clock.now();
            if record.request.status != ApprovalStatus::Pending {
                let status = record.request.status;
                let authorization = self.authorization_for(record.clone(), now);
                return Ok(Resolved {
                    record,
                    status,
                    authorization,
                });
            }
            if record.request.is_past_deadline(now) {
                self.expire_due(now).await?;
                continue;
            }
            let remaining = (record.request.expires_at - now)
                .to_std()
                .unwrap_or(StdDuration::ZERO);
            let nap = remaining
                .min(self.config.poll_interval)
                .max(StdDuration::from_millis(1));
            tokio::select! {
                () = cancel.cancelled() => return Err(PermissionError::WaitCancelled),
                _ = rx.changed() => {}
                () = tokio::time::sleep(nap) => {}
            }
        }
    }

    /// Expire every pending approval due at `now` (idempotent sweep; the
    /// control plane also runs it on startup and periodically).
    ///
    /// # Errors
    ///
    /// Backend failure.
    pub async fn expire_due(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<ApprovalRecord>, PermissionError> {
        let expired = self.sink.expire_due(now).await?;
        for record in &expired {
            self.audit_best_effort(self.record_audit(
                AuditKind::ApprovalExpired,
                record,
                now,
                None,
                "approval expired without a decision".to_owned(),
            ))
            .await;
        }
        if !expired.is_empty() {
            self.notify();
        }
        Ok(expired)
    }

    /// Cancel a pending approval (e.g. the turn was cancelled). Returns the
    /// updated record, or `None` if it was no longer pending.
    ///
    /// # Errors
    ///
    /// Unknown approval or backend failure.
    pub async fn cancel(
        &self,
        approval_id: ApprovalId,
        now: DateTime<Utc>,
    ) -> Result<Option<ApprovalRecord>, PermissionError> {
        let cancelled = self.sink.cancel(approval_id, now).await?;
        if let Some(record) = &cancelled {
            self.audit_best_effort(self.record_audit(
                AuditKind::ApprovalCancelled,
                record,
                now,
                None,
                "approval cancelled".to_owned(),
            ))
            .await;
            self.notify();
        }
        Ok(cancelled)
    }
}
