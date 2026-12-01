//! The approval sink: the broker's only window onto durable approval state.
//!
//! The broker holds **no authoritative state**. Every approval lives behind
//! this trait; the control plane implements it over its database inside the
//! same transaction that appends the `approval.*` events, a remote worker
//! implements it through the worker gateway, and tests use
//! [`InMemoryApprovalSink`].
//!
//! # Contract for implementors
//!
//! * `create` is durable before it returns; the pending approval must survive
//!   restarts (AC-009).
//! * `decide_atomic` is a **compare-and-set**: read, apply
//!   [`apply_decision`] and write back as one atomic step (a transaction or a
//!   single `UPDATE ... WHERE status = ?`). Two concurrent decisions must never
//!   both be applied.
//! * `expire_due` moves every pending approval whose `expires_at <= now` to
//!   `Expired` and returns the records it changed.
//! * Implementations validate the stored [`FencingToken`] where the
//!   deployment requires worker fencing.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::authz::Operation;
use craft_domain::entities::{
    ApprovalRequest, Approver, DecisionKind, DecisionOutcome, FencingToken, PermissionCategory,
    RiskLevel,
};
use craft_domain::errors::{ConflictError, DomainResult};
use craft_domain::ids::{ApprovalId, ToolExecutionId};
use craft_domain::names::ToolId;
use craft_domain::state::ApprovalStatus;
use serde::{Deserialize, Serialize};

use crate::SinkError;
use crate::matcher::PatternKind;
use crate::request::{RequestScope, Target};

/// What an approval is about, kept next to the [`ApprovalRequest`].
///
/// Holds only redacted text and a hash, **except** `grantable_target`, which
/// is the raw target and is present only when redaction left it unchanged
/// (so it contains nothing secret).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalSubject {
    /// Scopes of the original request.
    pub scope: RequestScope,
    /// Capability requested.
    pub category: PermissionCategory,
    /// Tool that asked.
    #[serde(default)]
    pub tool_id: Option<ToolId>,
    /// Kind of target.
    #[serde(default)]
    pub target_kind: Option<PatternKind>,
    /// Redacted, truncated target.
    pub target_summary: String,
    /// [`request_fingerprint`](crate::request_fingerprint) of the request.
    pub fingerprint: String,
    /// Risk at request time.
    pub risk_level: RiskLevel,
    /// Workspace root of the request.
    #[serde(default)]
    pub workspace_root: Option<String>,
    /// Raw target for "allow for ..." grants; `None` when it contained
    /// anything the redactor would change.
    #[serde(default)]
    pub grantable_target: Option<Target>,
}

/// An approval request together with its subject.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRecord {
    /// The domain approval request (status, decisions, deadline, ...).
    pub request: ApprovalRequest,
    /// What it is about.
    pub subject: ApprovalSubject,
    /// Fencing token of the requesting worker, if any.
    #[serde(default)]
    pub fencing: Option<FencingToken>,
}

/// One decision attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionRequest {
    /// Who decides, and at which access level.
    pub approver: Approver,
    /// Approve or reject.
    pub kind: DecisionKind,
    /// Optional free-text reason (validated by the domain).
    pub reason: Option<String>,
    /// Time of the decision.
    pub now: DateTime<Utc>,
}

/// Result of a successful [`ApprovalSink::decide_atomic`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionApplied {
    /// Outcome for the approval after this call.
    pub outcome: DecisionOutcome,
    /// The record after this call.
    pub record: ApprovalRecord,
    /// `true` when nothing was written: an idempotent repeat of an earlier
    /// decision, or a decision that found the approval already expired.
    pub replayed: bool,
}

/// Durable approval storage.
#[async_trait]
pub trait ApprovalSink: Send + Sync + std::fmt::Debug {
    /// Persist a new pending approval.
    async fn create(&self, record: ApprovalRecord) -> Result<(), SinkError>;

    /// Load an approval.
    async fn get(&self, id: ApprovalId) -> Result<Option<ApprovalRecord>, SinkError>;

    /// The most recently created approval for a tool execution, if any.
    async fn find_by_tool_execution(
        &self,
        id: ToolExecutionId,
    ) -> Result<Option<ApprovalRecord>, SinkError>;

    /// Atomically apply a decision if the approval is still in
    /// `expected_status`. See [`apply_decision`] for the required semantics.
    async fn decide_atomic(
        &self,
        id: ApprovalId,
        decision: DecisionRequest,
        expected_status: ApprovalStatus,
    ) -> Result<DecisionApplied, SinkError>;

    /// Expire every pending approval whose deadline is at or before `now`.
    async fn expire_due(&self, now: DateTime<Utc>) -> Result<Vec<ApprovalRecord>, SinkError>;

    /// Cancel a pending approval (e.g. because its turn was cancelled).
    /// Returns the updated record, or `None` if it was not pending.
    async fn cancel(
        &self,
        id: ApprovalId,
        now: DateTime<Utc>,
    ) -> Result<Option<ApprovalRecord>, SinkError>;
}

fn outcome_from_status(request: &ApprovalRequest) -> DomainResult<DecisionOutcome> {
    Ok(match request.status {
        ApprovalStatus::Approved => DecisionOutcome::Approved,
        ApprovalStatus::Rejected => DecisionOutcome::Rejected,
        ApprovalStatus::Expired => DecisionOutcome::Expired,
        ApprovalStatus::Pending => DecisionOutcome::StillPending {
            approvals: request.approval_count(),
            required: request.rule.required_approvals(),
        },
        ApprovalStatus::Cancelled => {
            return Err(ConflictError::AlreadyInState {
                entity: "approval",
                state: "cancelled",
            }
            .into());
        }
    })
}

/// Reference decision semantics; every sink implementation must call this
/// inside its atomic section so behaviour is identical across backends.
///
/// Order of checks:
///
/// 1. The approver's access level must allow `ResolveApproval` (an observer
///    or editor is refused before any state is read out).
/// 2. **Idempotency**: if this approver already decided, the same decision is
///    a no-op returning the current outcome (`replayed = true`); the opposite
///    decision is a `DuplicateVote` conflict.
/// 3. An already-expired approval answers `Expired`, never `Approved`.
/// 4. If the status is not `expected_status` the call is a conflict.
/// 5. The domain applies the decision: rule checks (owner-only, designated,
///    N-of-M, veto) and the deadline (`now >= expires_at` expires the
///    approval and answers `Expired`).
///
/// Returns `(outcome, replayed)`. The caller persists `request` when
/// `replayed` is `false` (including the expiry transition).
pub fn apply_decision(
    request: &mut ApprovalRequest,
    decision: &DecisionRequest,
    expected_status: ApprovalStatus,
) -> DomainResult<(DecisionOutcome, bool)> {
    decision
        .approver
        .access_level
        .authorize(Operation::ResolveApproval)?;
    if let Some(prev) = request
        .decisions
        .iter()
        .find(|d| d.decided_by == decision.approver.user_id)
    {
        return if prev.decision == decision.kind {
            Ok((outcome_from_status(request)?, true))
        } else {
            Err(ConflictError::DuplicateVote.into())
        };
    }
    if request.status == ApprovalStatus::Expired {
        return Ok((DecisionOutcome::Expired, true));
    }
    if request.status != expected_status {
        return Err(ConflictError::AlreadyInState {
            entity: "approval",
            state: request.status.as_str(),
        }
        .into());
    }
    let outcome = request.decide(
        decision.approver,
        decision.kind,
        decision.reason.clone(),
        decision.now,
    )?;
    Ok((outcome, false))
}

/// Process-local sink for tests and single-process embedding. State is lost
/// on exit; use a durable implementation in production.
#[derive(Debug, Default)]
pub struct InMemoryApprovalSink {
    records: Mutex<HashMap<ApprovalId, ApprovalRecord>>,
}

impl InMemoryApprovalSink {
    /// An empty sink.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ApprovalId, ApprovalRecord>> {
        self.records.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// All records (test helper).
    #[must_use]
    pub fn snapshot(&self) -> Vec<ApprovalRecord> {
        let mut v: Vec<_> = self.lock().values().cloned().collect();
        v.sort_by_key(|r| r.request.created_at);
        v
    }
}

#[async_trait]
impl ApprovalSink for InMemoryApprovalSink {
    async fn create(&self, record: ApprovalRecord) -> Result<(), SinkError> {
        let mut map = self.lock();
        if map.contains_key(&record.request.id) {
            return Err(SinkError::Domain(
                ConflictError::AlreadyInState {
                    entity: "approval",
                    state: "created",
                }
                .into(),
            ));
        }
        map.insert(record.request.id, record);
        Ok(())
    }

    async fn get(&self, id: ApprovalId) -> Result<Option<ApprovalRecord>, SinkError> {
        Ok(self.lock().get(&id).cloned())
    }

    async fn find_by_tool_execution(
        &self,
        id: ToolExecutionId,
    ) -> Result<Option<ApprovalRecord>, SinkError> {
        Ok(self
            .lock()
            .values()
            .filter(|r| r.request.tool_execution_id == Some(id))
            .max_by_key(|r| (r.request.created_at, r.request.id))
            .cloned())
    }

    async fn decide_atomic(
        &self,
        id: ApprovalId,
        decision: DecisionRequest,
        expected_status: ApprovalStatus,
    ) -> Result<DecisionApplied, SinkError> {
        let mut map = self.lock();
        let record = map.get_mut(&id).ok_or(SinkError::NotFound(id))?;
        // Work on a copy so a failed decision leaves the stored state alone.
        let mut working = record.request.clone();
        let (outcome, replayed) = apply_decision(&mut working, &decision, expected_status)?;
        if !replayed {
            record.request = working;
        }
        Ok(DecisionApplied {
            outcome,
            record: record.clone(),
            replayed,
        })
    }

    async fn expire_due(&self, now: DateTime<Utc>) -> Result<Vec<ApprovalRecord>, SinkError> {
        let mut map = self.lock();
        let mut changed = Vec::new();
        for record in map.values_mut() {
            if record.request.expire_if_due(now) {
                changed.push(record.clone());
            }
        }
        changed.sort_by_key(|r| (r.request.expires_at, r.request.id));
        Ok(changed)
    }

    async fn cancel(
        &self,
        id: ApprovalId,
        now: DateTime<Utc>,
    ) -> Result<Option<ApprovalRecord>, SinkError> {
        let mut map = self.lock();
        let record = map.get_mut(&id).ok_or(SinkError::NotFound(id))?;
        if record.request.status != ApprovalStatus::Pending {
            return Ok(None);
        }
        record.request.cancel(now)?;
        Ok(Some(record.clone()))
    }
}
