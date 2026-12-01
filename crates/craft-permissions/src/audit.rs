//! Audit trail of permission evaluations and approval decisions
//! (PRD04 §8.2).
//!
//! Records contain who asked for what, which policy decided, who approved and
//! when. They never contain raw targets: the target is the redacted summary
//! produced by the engine, and free text goes through the [`Redactor`] again
//! before it is stored. Credentials are not recorded.

use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::{PermissionCategory, RiskLevel};
use craft_domain::ids::{ApprovalId, PolicyId, SessionId, ToolExecutionId, TurnId, UserId};
use craft_domain::names::{AgentId, ToolId};
use craft_domain::state::ApprovalStatus;
use serde::{Deserialize, Serialize};

use crate::AuditError;
use crate::engine::Decision;

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AuditKind {
    /// A request was evaluated against policy.
    Evaluation,
    /// An approval request was created.
    ApprovalRequested,
    /// An existing approval was re-used for a retried request.
    ApprovalReused,
    /// A decision was applied (or re-confirmed idempotently).
    ApprovalDecided,
    /// A decision attempt was refused (unauthorized, conflict, ...).
    ApprovalDecisionRefused,
    /// An approval passed its deadline.
    ApprovalExpired,
    /// An approval was cancelled.
    ApprovalCancelled,
    /// A policy grant was created from an approval.
    GrantCreated,
    /// A requested grant was refused.
    GrantRefused,
}

/// One audit entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRecord {
    /// When it happened.
    pub at: DateTime<Utc>,
    /// What happened.
    pub kind: AuditKind,
    /// Session concerned.
    pub session_id: SessionId,
    /// Turn concerned.
    #[serde(default)]
    pub turn_id: Option<TurnId>,
    /// Tool execution concerned.
    #[serde(default)]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Agent that issued the request.
    #[serde(default)]
    pub agent: Option<AgentId>,
    /// User on whose behalf it ran.
    #[serde(default)]
    pub actor: Option<UserId>,
    /// Capability concerned.
    pub category: PermissionCategory,
    /// Tool concerned.
    #[serde(default)]
    pub tool_id: Option<ToolId>,
    /// Redacted target.
    pub target: String,
    /// Policy decision, where one was made.
    #[serde(default)]
    pub decision: Option<Decision>,
    /// Policies that decided.
    #[serde(default)]
    pub matched_policy_ids: Vec<PolicyId>,
    /// Risk level.
    pub risk_level: RiskLevel,
    /// Approval concerned.
    #[serde(default)]
    pub approval_id: Option<ApprovalId>,
    /// Approver, for decisions.
    #[serde(default)]
    pub approver: Option<UserId>,
    /// Approval status after the event.
    #[serde(default)]
    pub approval_status: Option<ApprovalStatus>,
    /// Redacted explanation or denial reason.
    pub explanation: String,
}

/// Destination for audit records (the application layer persists them and
/// publishes the matching events).
#[async_trait]
pub trait AuditSink: Send + Sync + std::fmt::Debug {
    /// Append a record.
    async fn record(&self, record: AuditRecord) -> Result<(), AuditError>;
}

/// In-memory audit sink for tests.
#[derive(Debug, Default)]
pub struct InMemoryAuditSink {
    records: Mutex<Vec<AuditRecord>>,
    fail: Mutex<bool>,
}

impl InMemoryAuditSink {
    /// An empty sink.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Everything recorded so far, in order.
    #[must_use]
    pub fn records(&self) -> Vec<AuditRecord> {
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Make every subsequent `record` call fail (to test fail-closed
    /// behaviour).
    pub fn set_failing(&self, failing: bool) {
        *self.fail.lock().unwrap_or_else(PoisonError::into_inner) = failing;
    }
}

#[async_trait]
impl AuditSink for InMemoryAuditSink {
    async fn record(&self, record: AuditRecord) -> Result<(), AuditError> {
        if *self.fail.lock().unwrap_or_else(PoisonError::into_inner) {
            return Err(AuditError("simulated failure".into()));
        }
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(record);
        Ok(())
    }
}
