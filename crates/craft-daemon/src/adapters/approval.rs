//! The durable side of the permission broker: [`DurableApprovalSink`],
//! [`StoredPolicyStore`] and [`LogAuditSink`] (ADR 0014).
//!
//! # One approval, end to end
//!
//! The broker (`craft-permissions`) and the application services
//! (`craft-application`) each define an approval abstraction. The daemon wires
//! them onto **one durable record**: the domain `ApprovalRequest` row behind
//! `ApprovalRepo`.
//!
//! ```text
//! tool call -> PermissionBroker::authorize -> Ask
//!     -> DurableApprovalSink::create            (this module)
//!          1. subject side-record (fingerprint, scope) in the ConfigStore
//!          2. ONE batch: approval row + turn/session `waiting_for_approval`
//!             + `permission.requested`, fenced by the worker's lease
//! client (any) -> permission.approve -> ApprovalService::decide
//!     -> ApprovalRepo::decide (the single atomic decision point)
//!     -> `permission.approved|rejected|expired` + session `running`
//!     -> RuntimeControl::notify_approval_resolved -> turn resumes
//! resumed turn -> ToolHost::resume -> PermissionBroker::wait_for_resolution
//!     -> DurableApprovalSink::get -> the SAME row -> permit or denial
//! ```
//!
//! Decisions made through the protocol are therefore exactly what the broker
//! reads; there is no second store to reconcile.
//!
//! [`PolicyAdmin`] is the application's door to the same policy store: it
//! creates "allow for ..." grants after `permission.approve` (with the
//! broker's own rules, from the stored subject), lists the rules in effect and
//! carries the operator's bypass-mode switch. [`StoredPolicyStore`] also
//! answers the broker's question for the session's durable permission mode. `decide_atomic` (used when a
//! decision is taken through the broker API instead of the protocol) goes
//! through the same `ApprovalRepo::decide` and then lets `ApprovalService`
//! complete the follow-up, so both entry points converge.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_application::ports::{
    AppendOptions, ConfigScope, ConfigStore, PortError, PortResult, Precondition, SessionRepo,
    WriteBatch,
};
use craft_application::services::{
    ApprovalPolicyEngine, ApprovalService, EffectivePolicy, GrantOutcome, GrantRequest,
    PolicySource, PolicyVerdict, Principal, ServiceContext,
};
use craft_config::{PermissionPolicy as ConfiguredEffect, PermissionsConfig};
use craft_domain::entities::{
    ApprovalRequest, CategoryFilter, DecisionKind, PermissionCategory, PermissionMode,
    PermissionPolicy, PolicyEffect, PolicyScope, Session, TargetFilter,
};
use craft_domain::errors::ConflictError;
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{PermissionRequestedPayload, SessionStatusChangedPayload};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{ApprovalId, PolicyId, SessionId, ToolExecutionId, TurnId, UserId};
use craft_domain::names::ToolId;
use craft_domain::state::{ApprovalStatus, SessionStatus, TurnStatus};
use craft_permissions::{
    ApprovalRecord, ApprovalSink, ApprovalSubject, AuditError, AuditRecord, AuditSink,
    DecisionApplied, DecisionRequest, GrantLimits, GrantSpec, GrantTarget, PolicyRule, PolicyStore,
    PreApproval, RequestScope, SinkError, StoreError, apply_decision, grant_rules_for_approval,
};

/// Key prefix of approval subjects in the `ConfigStore`.
const SUBJECT_PREFIX: &str = "approval-subject.";
/// Key prefix of persisted grant rules in the `ConfigStore`.
const RULE_PREFIX: &str = "permission-rule.";

fn backend(error: &PortError) -> SinkError {
    SinkError::Backend(error.to_string())
}

// ---- DurableApprovalSink -----------------------------------------------------

/// `craft_permissions::ApprovalSink` over the application repositories.
#[derive(Clone)]
pub struct DurableApprovalSink {
    ctx: Arc<ServiceContext>,
    approvals: ApprovalService,
    subjects: Arc<dyn ConfigStore>,
}

impl std::fmt::Debug for DurableApprovalSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DurableApprovalSink")
            .finish_non_exhaustive()
    }
}

impl DurableApprovalSink {
    /// Build the sink over the daemon's service context. `subjects` stores
    /// the broker's per-approval subject next to the approval row.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>, subjects: Arc<dyn ConfigStore>) -> Self {
        Self {
            approvals: ApprovalService::new(Arc::clone(&ctx)),
            ctx,
            subjects,
        }
    }

    fn subject_key(id: ApprovalId) -> String {
        subject_key(id)
    }

    async fn put_subject(
        &self,
        session: SessionId,
        id: ApprovalId,
        subject: &ApprovalSubject,
    ) -> Result<(), SinkError> {
        let value = serde_json::to_value(subject)
            .map_err(|e| SinkError::Backend(format!("cannot encode approval subject: {e}")))?;
        let scope = ConfigScope::Session(session);
        let key = Self::subject_key(id);
        match self.subjects.put(&scope, &key, value, None).await {
            // Written by an earlier attempt of the same request.
            Ok(_) | Err(PortError::Conflict { .. } | PortError::AlreadyExists { .. }) => Ok(()),
            Err(e) => Err(backend(&e)),
        }
    }

    async fn subject_of(
        &self,
        request: &ApprovalRequest,
    ) -> Result<Option<ApprovalSubject>, SinkError> {
        load_subject(self.subjects.as_ref(), request).await
    }

    async fn record_of(
        &self,
        request: ApprovalRequest,
    ) -> Result<Option<ApprovalRecord>, SinkError> {
        Ok(self
            .subject_of(&request)
            .await?
            .map(|subject| ApprovalRecord {
                request,
                subject,
                fencing: None,
            }))
    }

    async fn required_record(&self, request: ApprovalRequest) -> Result<ApprovalRecord, SinkError> {
        let id = request.id;
        self.record_of(request)
            .await?
            .ok_or_else(|| SinkError::Backend(format!("approval {id} has no stored subject")))
    }

    /// The park batch: approval row, `waiting_for_approval` on the turn and
    /// the session, and `permission.requested`, in one commit.
    async fn commit_request(&self, record: &ApprovalRecord) -> Result<(), PortError> {
        let approval = &record.request;
        let ports = &self.ctx.ports;
        let cmd = self.ctx.system_command("approval.request");
        let now = self.ctx.now();

        let turn = ports.turns.get(&approval.turn_id).await?;
        if turn.value.session_id != approval.session_id {
            return Err(PortError::Constraint(
                "approval names a turn of another session".to_owned(),
            ));
        }
        let session = ports.sessions.get(&approval.session_id).await?;
        let stamp = |payload: EventPayload| {
            self.ctx
                .event(&cmd, approval.session_id, payload)
                .map(|e| e.with_turn(approval.turn_id))
                .map_err(|e| PortError::Constraint(e.to_string()))
        };

        let mut events = vec![stamp(EventPayload::PermissionRequested(
            PermissionRequestedPayload {
                approval_id: approval.id,
                tool_execution_id: approval.tool_execution_id,
                requesting_agent: approval.requesting_agent.clone(),
                action_description: approval.action_description.clone(),
                risk_level: approval.risk_level,
                requested_permissions: approval.requested_permissions.clone(),
                request_payload_summary: approval.request_payload_summary.clone(),
                rule: approval.rule.clone(),
                expires_at: approval.expires_at,
                approval: Some(Box::new(approval.clone())),
            },
        ))?];

        let mut batch = WriteBatch::new().approval(approval.clone(), None);
        if turn.value.status == TurnStatus::Running {
            let mut t = turn.value.clone();
            t.transition(TurnStatus::WaitingForApproval, now)
                .map_err(PortError::from)?;
            batch = batch.turn(t, Precondition::Revision(turn.revision));
        }
        let mut s = session.value.clone();
        if s.status == SessionStatus::Running {
            let from = s.status;
            s.transition(SessionStatus::WaitingForApproval, now)
                .map_err(PortError::from)?;
            events.push(stamp(EventPayload::SessionStatusChanged(
                SessionStatusChangedPayload {
                    from,
                    to: SessionStatus::WaitingForApproval,
                    reason: Some("approval requested".to_owned()),
                },
            ))?);
        }
        let mut options = record
            .fencing
            .map(AppendOptions::fenced)
            .unwrap_or_default();
        options.idempotency_key = Some(
            IdempotencyKey::new(format!("approval-requested:{}", approval.id))
                .map_err(|e| PortError::Constraint(e.to_string()))?,
        );
        batch = batch
            .session(s, Precondition::Revision(session.revision))
            .append_events(approval.session_id, events, options);
        ports.uow.commit(batch).await.map(|_| ())
    }

    /// Complete the follow-up (event, session resume, runtime wake-up) of
    /// resolved approvals of `session`. Best effort: the decision is durable,
    /// and startup recovery and the sweeper repeat this.
    async fn follow_up(&self, session: &SessionId) {
        if let Err(e) = self
            .approvals
            .reconcile(&Principal::system(), session)
            .await
        {
            tracing::warn!(
                component = "daemon",
                session_id = %session,
                error = %e,
                "approval follow-up failed; recovery will retry"
            );
        }
    }
}

#[async_trait]
impl ApprovalSink for DurableApprovalSink {
    async fn create(&self, record: ApprovalRecord) -> Result<(), SinkError> {
        let id = record.request.id;
        if record.request.status != ApprovalStatus::Pending {
            return Err(SinkError::Backend(
                "a new approval must be pending".to_owned(),
            ));
        }
        match self.ctx.ports.approvals.get(&id).await {
            // A retried create after a lost reply: already durable.
            Ok(_) => return Ok(()),
            Err(PortError::NotFound { .. }) => {}
            Err(e) => return Err(backend(&e)),
        }
        // Subject first: an orphaned subject is harmless, while an approval
        // without one could not be matched to its tool call after a restart.
        self.put_subject(record.request.session_id, id, &record.subject)
            .await?;
        let max = self.ctx.limits.max_conflict_retries.max(1);
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self.commit_request(&record).await {
                Ok(()) => return Ok(()),
                // Lost an optimistic race on the turn or session row (never a
                // fenced refusal: those name the fencing token).
                Err(e @ PortError::Conflict { entity, .. })
                    if attempt < max && entity != craft_runtime::worker::FENCED_ENTITY =>
                {
                    tracing::debug!(component = "daemon", error = %e, "approval park raced; retrying");
                    tokio::task::yield_now().await;
                }
                Err(e) => return Err(backend(&e)),
            }
        }
    }

    async fn get(&self, id: ApprovalId) -> Result<Option<ApprovalRecord>, SinkError> {
        match self.ctx.ports.approvals.get(&id).await {
            Ok(request) => self.required_record(request).await.map(Some),
            Err(PortError::NotFound { .. }) => Ok(None),
            Err(e) => Err(backend(&e)),
        }
    }

    async fn find_by_tool_execution(
        &self,
        id: ToolExecutionId,
    ) -> Result<Option<ApprovalRecord>, SinkError> {
        let tool = match self.ctx.ports.tool_executions.get(&id).await {
            Ok(t) => t,
            Err(PortError::NotFound { .. }) => return Ok(None),
            Err(e) => return Err(backend(&e)),
        };
        let latest = self
            .ctx
            .ports
            .approvals
            .list_by_session(&tool.session_id)
            .await
            .map_err(|e| backend(&e))?
            .into_iter()
            .filter(|a| a.tool_execution_id == Some(id))
            .max_by_key(|a| (a.created_at, a.id));
        match latest {
            Some(request) => self.record_of(request).await,
            None => Ok(None),
        }
    }

    async fn decide_atomic(
        &self,
        id: ApprovalId,
        decision: DecisionRequest,
        expected_status: ApprovalStatus,
    ) -> Result<DecisionApplied, SinkError> {
        let stored = match self.ctx.ports.approvals.get(&id).await {
            Ok(r) => r,
            Err(PortError::NotFound { .. }) => return Err(SinkError::NotFound(id)),
            Err(e) => return Err(backend(&e)),
        };
        // Reference semantics on a copy: authorization, idempotent repeats,
        // duplicate votes and precise conflicts, without touching the store.
        let mut dry = stored.clone();
        let (outcome, replayed) = apply_decision(&mut dry, &decision, expected_status)?;
        if replayed {
            return Ok(DecisionApplied {
                outcome,
                record: self.required_record(stored).await?,
                replayed: true,
            });
        }
        // The atomic compare-and-set: exactly one concurrent decision wins.
        let (after, outcome) = match self
            .ctx
            .ports
            .approvals
            .decide(
                &id,
                decision.approver,
                decision.kind,
                decision.reason.clone(),
                decision.now,
            )
            .await
        {
            Ok(v) => v,
            Err(PortError::Conflict { .. }) => {
                return Err(SinkError::Domain(
                    ConflictError::AlreadyInState {
                        entity: "approval",
                        state: "resolved",
                    }
                    .into(),
                ));
            }
            Err(PortError::NotFound { .. }) => return Err(SinkError::NotFound(id)),
            Err(e) => return Err(backend(&e)),
        };
        if after.status != ApprovalStatus::Pending {
            self.follow_up(&after.session_id).await;
        }
        Ok(DecisionApplied {
            outcome,
            record: self.required_record(after).await?,
            replayed: false,
        })
    }

    async fn expire_due(&self, now: DateTime<Utc>) -> Result<Vec<ApprovalRecord>, SinkError> {
        let expired = self
            .ctx
            .ports
            .approvals
            .expire_due(now)
            .await
            .map_err(|e| backend(&e))?;
        let mut sessions: Vec<SessionId> = expired.iter().map(|a| a.session_id).collect();
        sessions.sort();
        sessions.dedup();
        for session in &sessions {
            self.follow_up(session).await;
        }
        let mut records = Vec::with_capacity(expired.len());
        for request in expired {
            if let Some(record) = self.record_of(request).await? {
                records.push(record);
            }
        }
        Ok(records)
    }

    async fn cancel(
        &self,
        id: ApprovalId,
        now: DateTime<Utc>,
    ) -> Result<Option<ApprovalRecord>, SinkError> {
        let stored = match self.ctx.ports.approvals.get(&id).await {
            Ok(r) => r,
            Err(PortError::NotFound { .. }) => return Err(SinkError::NotFound(id)),
            Err(e) => return Err(backend(&e)),
        };
        if stored.status != ApprovalStatus::Pending {
            return Ok(None);
        }
        match self.ctx.ports.approvals.cancel(&id, now).await {
            Ok(after) => self.record_of(after).await,
            // Resolved concurrently: nothing was cancelled.
            Err(PortError::Conflict { .. }) => Ok(None),
            Err(e) => Err(backend(&e)),
        }
    }
}

fn subject_key(id: ApprovalId) -> String {
    format!("{SUBJECT_PREFIX}{id}")
}

/// The broker's subject of `request`, stored next to the approval row.
async fn load_subject(
    subjects: &dyn ConfigStore,
    request: &ApprovalRequest,
) -> Result<Option<ApprovalSubject>, SinkError> {
    let scope = ConfigScope::Session(request.session_id);
    let doc = subjects
        .get(&scope, &subject_key(request.id))
        .await
        .map_err(|e| backend(&e))?;
    doc.map(|d| {
        serde_json::from_value(d.value)
            .map_err(|e| SinkError::Backend(format!("approval subject is corrupt: {e}")))
    })
    .transpose()
}

// ---- StoredPolicyStore -------------------------------------------------------

/// The turn-scoped pre-approvals of a session's turn (an activated skill's
/// `allowed-tools`), owned by the control plane. Implemented over the turn,
/// session and workspace records and the skill registry by
/// [`SkillPreApprovals`](crate::adapters::SkillPreApprovals).
#[async_trait]
pub trait TurnPreApprovals: Send + Sync + std::fmt::Debug {
    /// The pre-approvals of `turn` in `session`: empty when the turn is not
    /// executing (it has ended) or belongs to another session.
    async fn for_turn(&self, session: SessionId, turn: TurnId) -> Result<Vec<PreApproval>, String>;

    /// The pre-approvals of the turn currently executing in `session`, if
    /// any (for the policy listing).
    async fn for_active_turn(&self, session: SessionId) -> Result<Vec<PreApproval>, String>;
}

/// Policy rules: the configured ones (`[[permissions.rules]]`, rebuilt at each
/// start) plus the grants approvers add at run time, which are persisted.
/// With [`with_sessions`](Self::with_sessions) it also answers the session's
/// durable permission mode (read from the session row on every evaluation),
/// and with [`with_pre_approvals`](Self::with_pre_approvals) the turn-scoped
/// pre-approvals of activated skills.
#[derive(Clone)]
pub struct StoredPolicyStore {
    configured: Arc<Vec<PolicyRule>>,
    grants: Arc<dyn ConfigStore>,
    sessions: Option<Arc<dyn SessionRepo>>,
    pre_approvals: Option<Arc<dyn TurnPreApprovals>>,
}

impl std::fmt::Debug for StoredPolicyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredPolicyStore")
            .field("configured", &self.configured.len())
            .finish_non_exhaustive()
    }
}

impl StoredPolicyStore {
    /// `configured` rules always apply; grants are read from and written to
    /// `grants`.
    #[must_use]
    pub fn new(configured: Vec<PolicyRule>, grants: Arc<dyn ConfigStore>) -> Self {
        Self {
            configured: Arc::new(configured),
            grants,
            sessions: None,
            pre_approvals: None,
        }
    }

    /// Answer [`PolicyStore::pre_approvals`] from `source`. Without it no
    /// turn has pre-approvals.
    #[must_use]
    pub fn with_pre_approvals(mut self, source: Arc<dyn TurnPreApprovals>) -> Self {
        self.pre_approvals = Some(source);
        self
    }

    /// The pre-approval source, if any.
    #[must_use]
    pub fn pre_approval_source(&self) -> Option<&Arc<dyn TurnPreApprovals>> {
        self.pre_approvals.as_ref()
    }

    /// Read permission modes from `sessions`. Without it every session is
    /// evaluated in [`PermissionMode::Default`].
    #[must_use]
    pub fn with_sessions(mut self, sessions: Arc<dyn SessionRepo>) -> Self {
        self.sessions = Some(sessions);
        self
    }

    /// The rules that came from the configuration.
    #[must_use]
    pub fn configured(&self) -> &[PolicyRule] {
        &self.configured
    }
}

fn applies(policy: &PermissionPolicy, scope: &RequestScope) -> bool {
    match policy.scope {
        PolicyScope::Global => true,
        PolicyScope::Project(p) => p == scope.project_id,
        PolicyScope::Workspace(w) => w == scope.workspace_id,
        PolicyScope::Session(s) => s == scope.session_id,
    }
}

/// Where a rule of `scope` is stored. The project of a workspace rule is not
/// knowable from the rule alone, so workspace rules are kept installation-wide
/// and filtered on read.
const fn config_scope(scope: &PolicyScope) -> ConfigScope {
    match scope {
        PolicyScope::Global | PolicyScope::Workspace(_) => ConfigScope::Global,
        PolicyScope::Project(p) => ConfigScope::Project(*p),
        PolicyScope::Session(s) => ConfigScope::Session(*s),
    }
}

#[async_trait]
impl PolicyStore for StoredPolicyStore {
    async fn rules_for(&self, scope: &RequestScope) -> Result<Vec<PolicyRule>, StoreError> {
        let mut rules: Vec<PolicyRule> = self
            .configured
            .iter()
            .filter(|r| applies(&r.policy, scope))
            .cloned()
            .collect();
        for store_scope in [
            ConfigScope::Global,
            ConfigScope::Project(scope.project_id),
            ConfigScope::Session(scope.session_id),
        ] {
            let docs = self
                .grants
                .list(&store_scope)
                .await
                .map_err(|e| StoreError(e.to_string()))?;
            for (key, doc) in docs {
                if !key.starts_with(RULE_PREFIX) {
                    continue;
                }
                // A rule that cannot be read must not silently widen or
                // narrow policy: fail closed.
                let rule: PolicyRule = serde_json::from_value(doc.value)
                    .map_err(|e| StoreError(format!("stored rule `{key}` is corrupt: {e}")))?;
                if applies(&rule.policy, scope) {
                    rules.push(rule);
                }
            }
        }
        Ok(rules)
    }

    async fn add_rules(&self, rules: Vec<PolicyRule>) -> Result<(), StoreError> {
        for rule in rules {
            let key = format!("{RULE_PREFIX}{}", rule.policy.id);
            let value = serde_json::to_value(&rule).map_err(|e| StoreError(e.to_string()))?;
            match self
                .grants
                .put(&config_scope(&rule.policy.scope), &key, value, None)
                .await
            {
                Ok(_) | Err(PortError::Conflict { .. } | PortError::AlreadyExists { .. }) => {}
                Err(e) => return Err(StoreError(e.to_string())),
            }
        }
        Ok(())
    }

    async fn permission_mode(&self, scope: &RequestScope) -> Result<PermissionMode, StoreError> {
        let Some(sessions) = &self.sessions else {
            return Ok(PermissionMode::Default);
        };
        // Fail closed: an unreadable session denies the evaluation.
        sessions
            .get(&scope.session_id)
            .await
            .map(|s| s.value.permission_mode)
            .map_err(|e| StoreError(format!("cannot read the session's permission mode: {e}")))
    }

    async fn pre_approvals(
        &self,
        scope: &RequestScope,
        turn: TurnId,
    ) -> Result<Vec<PreApproval>, StoreError> {
        match &self.pre_approvals {
            None => Ok(Vec::new()),
            Some(source) => source
                .for_turn(scope.session_id, turn)
                .await
                .map_err(StoreError),
        }
    }
}

// ---- PolicyAdmin -------------------------------------------------------------

/// The daemon's [`ApprovalPolicyEngine`]: no extra veto, grants created with
/// the broker's rules into the [`StoredPolicyStore`], the policy listing and
/// the operator's bypass switch.
#[derive(Clone)]
pub struct PolicyAdmin {
    policies: StoredPolicyStore,
    subjects: Arc<dyn ConfigStore>,
    limits: GrantLimits,
    allow_bypass_mode: bool,
}

impl std::fmt::Debug for PolicyAdmin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PolicyAdmin")
            .field("limits", &self.limits)
            .field("allow_bypass_mode", &self.allow_bypass_mode)
            .finish_non_exhaustive()
    }
}

impl PolicyAdmin {
    /// Grants go into `policies` under `limits` (use the broker's limits);
    /// subjects are read from `subjects` (where [`DurableApprovalSink`]
    /// writes them).
    #[must_use]
    pub fn new(
        policies: StoredPolicyStore,
        subjects: Arc<dyn ConfigStore>,
        limits: GrantLimits,
        allow_bypass_mode: bool,
    ) -> Self {
        Self {
            policies,
            subjects,
            limits,
            allow_bypass_mode,
        }
    }

    fn source_of(&self, rule: &PolicyRule) -> PolicySource {
        if self
            .policies
            .configured()
            .iter()
            .any(|c| c.policy.id == rule.policy.id)
        {
            PolicySource::Config
        } else if matches!(rule.policy.scope, PolicyScope::Session(_)) {
            PolicySource::Session
        } else {
            PolicySource::Grant
        }
    }
}

fn port_error(e: impl std::fmt::Display) -> PortError {
    PortError::Other(e.to_string())
}

#[async_trait]
impl ApprovalPolicyEngine for PolicyAdmin {
    async fn check_decision(
        &self,
        _request: &ApprovalRequest,
        _decision: DecisionKind,
        _approver_user: UserId,
    ) -> PortResult<PolicyVerdict> {
        Ok(PolicyVerdict::Allow)
    }

    async fn create_grant(
        &self,
        approval: &ApprovalRequest,
        grant: &GrantRequest,
        approver: UserId,
        now: DateTime<Utc>,
    ) -> PortResult<GrantOutcome> {
        let ttl_seconds = match grant.expires_at {
            None => None,
            Some(e) => match (e - now).num_seconds() {
                s if s > 0 => Some(s),
                _ => {
                    return Ok(GrantOutcome::refused(
                        grant.scope,
                        "grant.invalid_ttl",
                        "the grant would already have expired",
                    ));
                }
            },
        };
        let subject = load_subject(self.subjects.as_ref(), approval)
            .await
            .map_err(port_error)?;
        let Some(subject) = subject else {
            return Ok(GrantOutcome::refused(
                grant.scope,
                "grant.not_grantable",
                "the approved action was not recorded by the permission broker",
            ));
        };
        let record = ApprovalRecord {
            request: approval.clone(),
            subject,
            fencing: None,
        };
        let spec = GrantSpec {
            scope: grant.scope,
            target: GrantTarget::Exact,
            ttl_seconds,
        };
        match grant_rules_for_approval(&record, &spec, approver, now, &self.limits) {
            Ok(rules) => {
                let ids = rules.iter().map(|r| r.policy.id).collect::<Vec<_>>();
                self.policies.add_rules(rules).await.map_err(port_error)?;
                tracing::info!(
                    component = "audit",
                    kind = "grant_created",
                    session_id = %approval.session_id,
                    approval_id = %approval.id,
                    approver = %approver,
                    scope = grant.scope.as_str(),
                    policies = ids.len(),
                    "permission audit"
                );
                Ok(GrantOutcome::created(grant.scope, ids))
            }
            Err(e) => {
                tracing::info!(
                    component = "audit",
                    kind = "grant_refused",
                    session_id = %approval.session_id,
                    approval_id = %approval.id,
                    approver = %approver,
                    scope = grant.scope.as_str(),
                    code = e.code(),
                    "permission audit"
                );
                Ok(GrantOutcome::refused(grant.scope, e.code(), e.to_string()))
            }
        }
    }

    async fn list_policies(&self, session: &Session) -> PortResult<Vec<EffectivePolicy>> {
        let scope = RequestScope {
            session_id: session.id,
            project_id: session.project_id,
            workspace_id: session.workspace_id,
            agent: None,
        };
        let rules = self.policies.rules_for(&scope).await.map_err(port_error)?;
        let pre_approvals = match self.policies.pre_approval_source() {
            None => Vec::new(),
            Some(source) => source
                .for_active_turn(session.id)
                .await
                .map_err(PortError::Other)?,
        };
        let skill_rules = pre_approvals.iter().map(|p| EffectivePolicy {
            id: p.rule.policy.id,
            scope: p.rule.policy.scope,
            category: p.rule.policy.category,
            target: p.rule.policy.target.clone(),
            pattern: p.rule.pattern.as_ref().map(|x| x.source().to_owned()),
            effect: p.rule.policy.effect,
            source: PolicySource::Skill,
            expires_at: None,
            created_at: p.rule.policy.created_at,
            reason: p.rule.policy.reason.clone(),
            skill: p.source.skill_name().map(str::to_owned),
        });
        Ok(rules
            .iter()
            .map(|r| EffectivePolicy {
                id: r.policy.id,
                scope: r.policy.scope,
                category: r.policy.category,
                target: r.policy.target.clone(),
                pattern: r.pattern.as_ref().map(|p| p.source().to_owned()),
                effect: r.policy.effect,
                source: self.source_of(r),
                expires_at: r.policy.expires_at,
                created_at: r.policy.created_at,
                reason: r.policy.reason.clone(),
                skill: None,
            })
            .chain(skill_rules)
            .collect())
    }

    fn bypass_mode_enabled(&self) -> bool {
        self.allow_bypass_mode
    }
}

/// The broker's default effect for `[permissions] default_policy`.
#[must_use]
pub const fn default_effect(config: &PermissionsConfig) -> PolicyEffect {
    effect_of(config.default_policy)
}

const fn effect_of(effect: ConfiguredEffect) -> PolicyEffect {
    match effect {
        ConfiguredEffect::Ask => PolicyEffect::Ask,
        ConfiguredEffect::Allow => PolicyEffect::Allow,
        ConfiguredEffect::Deny => PolicyEffect::Deny,
    }
}

/// Turn `[[permissions.rules]]` into installation-wide policy rules.
///
/// # Errors
///
/// A rule names an unknown category or an invalid tool name, or sets neither
/// filter. The message names the offending rule.
pub fn configured_rules(
    config: &PermissionsConfig,
    created_by: UserId,
    now: DateTime<Utc>,
) -> Result<Vec<PolicyRule>, String> {
    config
        .rules
        .iter()
        .enumerate()
        .map(|(i, rule)| {
            let at = format!("permissions.rules[{i}]");
            let category = match &rule.category {
                None => CategoryFilter::Any,
                Some(name) => CategoryFilter::Only(
                    serde_json::from_value::<PermissionCategory>(serde_json::Value::String(
                        name.clone(),
                    ))
                    .map_err(|_| format!("{at}.category: unknown category `{name}`"))?,
                ),
            };
            let target = match rule.tool.as_deref().map(str::trim) {
                None => TargetFilter::Any,
                Some(name) => {
                    TargetFilter::Tool(ToolId::new(name).map_err(|e| format!("{at}.tool: {e}"))?)
                }
            };
            if matches!(
                (&category, &target),
                (CategoryFilter::Any, TargetFilter::Any)
            ) {
                return Err(format!("{at}: a rule needs `category` or `tool`"));
            }
            Ok(PolicyRule {
                policy: PermissionPolicy {
                    id: PolicyId::new(),
                    scope: PolicyScope::Global,
                    category,
                    target,
                    effect: effect_of(rule.effect),
                    expires_at: None,
                    reason: Some(format!("configured ({at})")),
                    created_by,
                    created_at: now,
                },
                pattern: None,
            })
        })
        .collect()
}

// ---- LogAuditSink ------------------------------------------------------------

/// Permission audit trail as structured log records (`component = "audit"`).
///
/// The durable evidence of a permission decision is the event log
/// (`permission.evaluated`, `permission.requested`, `permission.approved`, ...).
/// This sink adds the operator-facing trail. It never logs the target of a
/// request or its description: only identifiers, the category, the decision
/// and the risk level.
#[derive(Debug, Clone, Copy, Default)]
pub struct LogAuditSink;

#[async_trait]
impl AuditSink for LogAuditSink {
    async fn record(&self, record: AuditRecord) -> Result<(), AuditError> {
        tracing::info!(
            component = "audit",
            kind = ?record.kind,
            session_id = %record.session_id,
            turn_id = ?record.turn_id.map(|t| t.to_string()),
            tool_execution_id = ?record.tool_execution_id.map(|t| t.to_string()),
            category = ?record.category,
            tool = ?record.tool_id.as_ref().map(ToString::to_string),
            decision = ?record.decision,
            risk = ?record.risk_level,
            approval_id = ?record.approval_id.map(|a| a.to_string()),
            approver = ?record.approver.map(|u| u.to_string()),
            approval_status = ?record.approval_status,
            policies = record.matched_policy_ids.len(),
            "permission audit"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use craft_config::PermissionRuleConfig;

    use super::*;

    #[test]
    fn configured_category_names_match_the_domain() {
        // `craft-config` cannot depend on the domain, so it carries the list
        // of category names as strings. Keep the two in step.
        let domain: Vec<String> = PermissionCategory::ALL
            .iter()
            .map(|c| match serde_json::to_value(c).unwrap() {
                serde_json::Value::String(s) => s,
                other => panic!("category serialises as {other}"),
            })
            .collect();
        assert_eq!(domain, craft_config::PERMISSION_CATEGORIES);
    }

    #[test]
    fn rules_are_built_from_config() {
        let config = PermissionsConfig {
            allow_bypass_mode: false,
            default_policy: ConfiguredEffect::Ask,
            rules: vec![
                PermissionRuleConfig {
                    tool: Some("fs_read".into()),
                    effect: ConfiguredEffect::Allow,
                    ..PermissionRuleConfig::default()
                },
                PermissionRuleConfig {
                    category: Some("shell_execution".into()),
                    effect: ConfiguredEffect::Deny,
                    ..PermissionRuleConfig::default()
                },
            ],
        };
        assert_eq!(default_effect(&config), PolicyEffect::Ask);
        let rules = configured_rules(&config, UserId::new(), Utc::now()).unwrap();
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].policy.effect, PolicyEffect::Allow);
        assert_eq!(
            rules[0].policy.target,
            TargetFilter::Tool(ToolId::new("fs_read").unwrap())
        );
        assert_eq!(rules[0].policy.scope, PolicyScope::Global);
        assert_eq!(
            rules[1].policy.category,
            CategoryFilter::Only(PermissionCategory::ShellExecution)
        );
        assert_eq!(rules[1].policy.effect, PolicyEffect::Deny);
    }

    #[test]
    fn invalid_rules_are_refused_with_their_position() {
        let bad = |rule: PermissionRuleConfig| {
            configured_rules(
                &PermissionsConfig {
                    allow_bypass_mode: false,
                    default_policy: ConfiguredEffect::Ask,
                    rules: vec![rule],
                },
                UserId::new(),
                Utc::now(),
            )
            .unwrap_err()
        };
        assert!(bad(PermissionRuleConfig::default()).contains("permissions.rules[0]"));
        assert!(
            bad(PermissionRuleConfig {
                category: Some("nope".into()),
                ..PermissionRuleConfig::default()
            })
            .contains("unknown category")
        );
        assert!(
            bad(PermissionRuleConfig {
                tool: Some("bad name".into()),
                ..PermissionRuleConfig::default()
            })
            .contains(".tool")
        );
    }
}
