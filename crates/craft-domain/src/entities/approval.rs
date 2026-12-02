//! Approval requests, decisions and rules (PRD §16.4-16.7).
//!
//! Invariants:
//!
//! * A decision is applied **at most once**: once the request leaves
//!   `Pending`, every further decision attempt is a conflict.
//! * `Expired` never becomes `Approved`. A decision that arrives at or after
//!   `expires_at` resolves the request to `Expired` instead of recording the
//!   vote.
//! * A single `Reject` vetoes the request regardless of the rule.
//! * An approver votes once.
//! * Pending approvals are plain persisted data; they survive client
//!   disconnects and daemon restarts. Expiry is evaluated against a supplied
//!   `now`, never a timer owned by a connection.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::common::validate_label;
use super::permission::{GrantScope, PermissionCategory, RiskLevel};
use crate::authz::{AccessLevel, Operation};
use crate::errors::{ConflictError, DomainError, DomainResult, UnauthorizedError, ValidationError};
use crate::ids::{ApprovalId, ClientId, RuntimeId, SessionId, ToolExecutionId, TurnId, UserId};
use crate::names::AgentId;
use crate::state::{ApprovalStatus, StateMachine};

/// Maximum length of the human-readable payload summary.
pub const MAX_PAYLOAD_SUMMARY_CHARS: usize = 2048;

/// Who may resolve a request and how many votes are needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ApprovalRule {
    /// Any attachment whose access level may resolve approvals.
    AnyApprover,
    /// Only a session owner.
    OwnerOnly,
    /// Only the listed users (who must also hold approval access).
    Designated {
        /// Allowed approvers (non-empty).
        approvers: Vec<UserId>,
    },
    /// `required` distinct approvers must approve.
    MultipleRequired {
        /// Number of approvals needed (>= 2).
        required: u32,
    },
}

impl ApprovalRule {
    /// Number of distinct approvals needed.
    #[must_use]
    pub const fn required_approvals(&self) -> u32 {
        match self {
            Self::MultipleRequired { required } => *required,
            _ => 1,
        }
    }

    /// Validate rule parameters.
    pub fn validate(&self) -> Result<(), ValidationError> {
        match self {
            Self::Designated { approvers } if approvers.is_empty() => Err(ValidationError::new(
                "approvers",
                "designated rule needs at least one approver",
            )),
            Self::MultipleRequired { required } if !(2..=16).contains(required) => {
                Err(ValidationError::new("required", "must be between 2 and 16"))
            }
            _ => Ok(()),
        }
    }
}

/// Approve or reject.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    /// Grant the request.
    Approve,
    /// Deny the request.
    Reject,
}

/// A recorded vote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalDecision {
    /// Request being decided.
    pub approval_id: ApprovalId,
    /// Who decided.
    pub decided_by: UserId,
    /// Which client the decision came from.
    #[serde(default)]
    pub client_id: Option<ClientId>,
    /// Approve or reject.
    pub decision: DecisionKind,
    /// Optional justification.
    #[serde(default)]
    pub reason: Option<String>,
    /// When the decision was made.
    pub decided_at: DateTime<Utc>,
}

/// Who is making a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Approver {
    /// User.
    pub user_id: UserId,
    /// Access level on the session (from the attachment).
    pub access_level: AccessLevel,
    /// Client used.
    pub client_id: Option<ClientId>,
}

/// Result of recording a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionOutcome {
    /// The request is now approved.
    Approved,
    /// The request is now rejected.
    Rejected,
    /// The deadline had passed; the request is now expired and the vote was
    /// **not** recorded.
    Expired,
    /// The vote was recorded; more approvals are needed.
    StillPending {
        /// Approvals so far.
        approvals: u32,
        /// Approvals required.
        required: u32,
    },
}

/// Parameters for creating an approval request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewApprovalRequest {
    /// Session.
    pub session_id: SessionId,
    /// Turn.
    pub turn_id: TurnId,
    /// Runtime.
    pub runtime_id: RuntimeId,
    /// Tool execution waiting on the approval.
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Agent asking.
    pub requesting_agent: AgentId,
    /// What will happen if approved.
    pub action_description: String,
    /// Assessed risk.
    pub risk_level: RiskLevel,
    /// Capabilities required.
    pub requested_permissions: Vec<PermissionCategory>,
    /// Redacted summary of the request payload (never raw secrets).
    pub request_payload_summary: String,
    /// Who may decide.
    pub rule: ApprovalRule,
    /// Deadline after which the request expires.
    pub expires_at: DateTime<Utc>,
}

/// A request for human authorization of an action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    /// Identity.
    pub id: ApprovalId,
    /// Session.
    pub session_id: SessionId,
    /// Turn.
    pub turn_id: TurnId,
    /// Runtime.
    pub runtime_id: RuntimeId,
    /// Tool execution waiting on the approval.
    #[serde(default)]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Agent asking.
    pub requesting_agent: AgentId,
    /// What will happen if approved.
    pub action_description: String,
    /// Assessed risk.
    pub risk_level: RiskLevel,
    /// Capabilities required.
    pub requested_permissions: Vec<PermissionCategory>,
    /// Redacted summary of the request payload.
    pub request_payload_summary: String,
    /// Who may decide.
    pub rule: ApprovalRule,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Deadline.
    pub expires_at: DateTime<Utc>,
    /// Status.
    pub status: ApprovalStatus,
    /// Votes recorded while pending, plus the deciding one.
    #[serde(default)]
    pub decisions: Vec<ApprovalDecision>,
    /// When the request left `Pending`.
    #[serde(default)]
    pub resolved_at: Option<DateTime<Utc>>,
    /// "Allow for ..." grant scopes an approver may choose besides a
    /// one-time approval. Filled by the permission broker with exactly the
    /// scopes it would accept (empty: one-time approval only). Requests
    /// stored before this field existed read as empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offered_scopes: Vec<GrantScope>,
}

impl ApprovalRequest {
    /// Create a pending request.
    pub fn new(params: NewApprovalRequest, now: DateTime<Utc>) -> DomainResult<Self> {
        validate_label("action_description", &params.action_description, 512)?;
        if params.request_payload_summary.chars().count() > MAX_PAYLOAD_SUMMARY_CHARS {
            return Err(ValidationError::new(
                "request_payload_summary",
                format!("must be at most {MAX_PAYLOAD_SUMMARY_CHARS} characters"),
            )
            .into());
        }
        if params.requested_permissions.is_empty() {
            return Err(ValidationError::new(
                "requested_permissions",
                "at least one permission category is required",
            )
            .into());
        }
        if params.expires_at <= now {
            return Err(ValidationError::new("expires_at", "must be in the future").into());
        }
        params.rule.validate()?;
        Ok(Self {
            id: ApprovalId::new(),
            session_id: params.session_id,
            turn_id: params.turn_id,
            runtime_id: params.runtime_id,
            tool_execution_id: params.tool_execution_id,
            requesting_agent: params.requesting_agent,
            action_description: params.action_description,
            risk_level: params.risk_level,
            requested_permissions: params.requested_permissions,
            request_payload_summary: params.request_payload_summary,
            rule: params.rule,
            created_at: now,
            expires_at: params.expires_at,
            status: ApprovalStatus::INITIAL,
            decisions: Vec::new(),
            resolved_at: None,
            offered_scopes: Vec::new(),
        })
    }

    /// Whether the deadline has passed at `now` (`now >= expires_at`).
    #[must_use]
    pub fn is_past_deadline(&self, now: DateTime<Utc>) -> bool {
        now >= self.expires_at
    }

    /// Number of approvals recorded.
    #[must_use]
    pub fn approval_count(&self) -> u32 {
        let n = self
            .decisions
            .iter()
            .filter(|d| d.decision == DecisionKind::Approve)
            .count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// Transition to `Expired` if pending and past the deadline. Returns
    /// whether it expired. Safe to call repeatedly (e.g. from a sweeper after
    /// a restart).
    pub fn expire_if_due(&mut self, now: DateTime<Utc>) -> bool {
        if self.status == ApprovalStatus::Pending && self.is_past_deadline(now) {
            self.status = ApprovalStatus::Expired;
            self.resolved_at = Some(now);
            true
        } else {
            false
        }
    }

    /// Withdraw a pending request (e.g. its turn was cancelled).
    pub fn cancel(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(ApprovalStatus::Cancelled)?;
        self.resolved_at = Some(now);
        Ok(())
    }

    fn authorize(&self, approver: &Approver) -> Result<(), UnauthorizedError> {
        let denied = || UnauthorizedError {
            access: approver.access_level,
            operation: Operation::ResolveApproval,
        };
        approver
            .access_level
            .authorize(Operation::ResolveApproval)?;
        match &self.rule {
            ApprovalRule::AnyApprover | ApprovalRule::MultipleRequired { .. } => Ok(()),
            ApprovalRule::OwnerOnly => {
                if approver.access_level == AccessLevel::Owner {
                    Ok(())
                } else {
                    Err(denied())
                }
            }
            ApprovalRule::Designated { approvers } => {
                if approvers.contains(&approver.user_id) {
                    Ok(())
                } else {
                    Err(denied())
                }
            }
        }
    }

    /// Record a decision.
    ///
    /// Order of checks: already resolved (conflict) -> deadline (resolves to
    /// `Expired`, vote discarded) -> authorization -> duplicate vote -> apply.
    pub fn decide(
        &mut self,
        approver: Approver,
        decision: DecisionKind,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> DomainResult<DecisionOutcome> {
        if self.status != ApprovalStatus::Pending {
            return Err(ConflictError::AlreadyInState {
                entity: "approval",
                state: self.status.as_str(),
            }
            .into());
        }
        if self.expire_if_due(now) {
            return Ok(DecisionOutcome::Expired);
        }
        self.authorize(&approver).map_err(DomainError::from)?;
        if self
            .decisions
            .iter()
            .any(|d| d.decided_by == approver.user_id)
        {
            return Err(ConflictError::DuplicateVote.into());
        }
        if let Some(r) = &reason {
            validate_label("reason", r, 1024)?;
        }
        self.decisions.push(ApprovalDecision {
            approval_id: self.id,
            decided_by: approver.user_id,
            client_id: approver.client_id,
            decision,
            reason,
            decided_at: now,
        });
        match decision {
            DecisionKind::Reject => {
                self.status = self.status.transition(ApprovalStatus::Rejected)?;
                self.resolved_at = Some(now);
                Ok(DecisionOutcome::Rejected)
            }
            DecisionKind::Approve => {
                let approvals = self.approval_count();
                let required = self.rule.required_approvals();
                if approvals >= required {
                    self.status = self.status.transition(ApprovalStatus::Approved)?;
                    self.resolved_at = Some(now);
                    Ok(DecisionOutcome::Approved)
                } else {
                    Ok(DecisionOutcome::StillPending {
                        approvals,
                        required,
                    })
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;
    use chrono::Duration;
    use proptest::prelude::*;

    fn params(rule: ApprovalRule) -> NewApprovalRequest {
        NewApprovalRequest {
            session_id: SessionId::new(),
            turn_id: TurnId::new(),
            runtime_id: RuntimeId::new(),
            tool_execution_id: Some(ToolExecutionId::new()),
            requesting_agent: AgentId::new("coder").unwrap(),
            action_description: "Run `cargo publish`".into(),
            risk_level: RiskLevel::High,
            requested_permissions: vec![PermissionCategory::ShellExecution],
            request_payload_summary: "cargo publish --dry-run".into(),
            rule,
            expires_at: test_epoch() + Duration::minutes(10),
        }
    }

    fn request(rule: ApprovalRule) -> ApprovalRequest {
        ApprovalRequest::new(params(rule), test_epoch()).unwrap()
    }

    fn approver(level: AccessLevel) -> Approver {
        Approver {
            user_id: UserId::new(),
            access_level: level,
            client_id: None,
        }
    }

    #[test]
    fn creation_validation() {
        let now = test_epoch();
        let mut p = params(ApprovalRule::AnyApprover);
        p.expires_at = now;
        assert!(ApprovalRequest::new(p, now).is_err());
        let mut p = params(ApprovalRule::AnyApprover);
        p.requested_permissions.clear();
        assert!(ApprovalRequest::new(p, now).is_err());
        let mut p = params(ApprovalRule::AnyApprover);
        p.request_payload_summary = "x".repeat(MAX_PAYLOAD_SUMMARY_CHARS + 1);
        assert!(ApprovalRequest::new(p, now).is_err());
        assert!(
            ApprovalRequest::new(params(ApprovalRule::Designated { approvers: vec![] }), now)
                .is_err()
        );
        assert!(
            ApprovalRequest::new(params(ApprovalRule::MultipleRequired { required: 1 }), now)
                .is_err()
        );
    }

    #[test]
    fn any_approver_approve() {
        let mut r = request(ApprovalRule::AnyApprover);
        let out = r
            .decide(
                approver(AccessLevel::Approver),
                DecisionKind::Approve,
                None,
                test_epoch() + Duration::minutes(1),
            )
            .unwrap();
        assert_eq!(out, DecisionOutcome::Approved);
        assert_eq!(r.status, ApprovalStatus::Approved);
        assert!(r.resolved_at.is_some());
    }

    #[test]
    fn reject_vetoes_even_multi_approver() {
        let mut r = request(ApprovalRule::MultipleRequired { required: 3 });
        let t = test_epoch() + Duration::minutes(1);
        assert_eq!(
            r.decide(
                approver(AccessLevel::Approver),
                DecisionKind::Approve,
                None,
                t
            )
            .unwrap(),
            DecisionOutcome::StillPending {
                approvals: 1,
                required: 3
            }
        );
        assert_eq!(
            r.decide(
                approver(AccessLevel::Owner),
                DecisionKind::Reject,
                Some("no".into()),
                t
            )
            .unwrap(),
            DecisionOutcome::Rejected
        );
        assert_eq!(r.status, ApprovalStatus::Rejected);
    }

    #[test]
    fn multiple_required_needs_distinct_approvers() {
        let mut r = request(ApprovalRule::MultipleRequired { required: 2 });
        let t = test_epoch() + Duration::minutes(1);
        let a = approver(AccessLevel::Approver);
        r.decide(a, DecisionKind::Approve, None, t).unwrap();
        assert_eq!(
            r.decide(a, DecisionKind::Approve, None, t).unwrap_err(),
            DomainError::Conflict(ConflictError::DuplicateVote)
        );
        assert_eq!(r.status, ApprovalStatus::Pending);
        let out = r
            .decide(approver(AccessLevel::Owner), DecisionKind::Approve, None, t)
            .unwrap();
        assert_eq!(out, DecisionOutcome::Approved);
    }

    #[test]
    fn decision_applies_only_once() {
        let mut r = request(ApprovalRule::AnyApprover);
        let t = test_epoch() + Duration::minutes(1);
        r.decide(approver(AccessLevel::Owner), DecisionKind::Approve, None, t)
            .unwrap();
        let before = r.clone();
        let err = r
            .decide(approver(AccessLevel::Owner), DecisionKind::Reject, None, t)
            .unwrap_err();
        assert!(matches!(
            err,
            DomainError::Conflict(ConflictError::AlreadyInState { .. })
        ));
        assert_eq!(r, before, "a conflicting second decision changes nothing");
    }

    #[test]
    fn expired_never_becomes_approved() {
        let mut r = request(ApprovalRule::AnyApprover);
        let late = r.expires_at;
        let out = r
            .decide(
                approver(AccessLevel::Owner),
                DecisionKind::Approve,
                None,
                late,
            )
            .unwrap();
        assert_eq!(out, DecisionOutcome::Expired);
        assert_eq!(r.status, ApprovalStatus::Expired);
        assert!(r.decisions.is_empty(), "late vote is discarded");
        // Even an earlier-looking timestamp afterwards cannot approve.
        let err = r
            .decide(
                approver(AccessLevel::Owner),
                DecisionKind::Approve,
                None,
                test_epoch(),
            )
            .unwrap_err();
        assert!(matches!(err, DomainError::Conflict(_)));
        assert_eq!(r.status, ApprovalStatus::Expired);
        assert!(
            !r.expire_if_due(late + Duration::hours(1)),
            "already resolved"
        );
    }

    #[test]
    fn sweeper_expires_pending_requests_after_restart() {
        let mut r = request(ApprovalRule::AnyApprover);
        assert!(!r.expire_if_due(test_epoch() + Duration::minutes(9)));
        assert_eq!(r.status, ApprovalStatus::Pending);
        assert!(r.expire_if_due(test_epoch() + Duration::minutes(10)));
        assert_eq!(r.status, ApprovalStatus::Expired);
    }

    #[test]
    fn authorization_rules() {
        let t = test_epoch() + Duration::minutes(1);
        // Observers/editors can never approve.
        for level in [AccessLevel::Observer, AccessLevel::Editor] {
            let mut r = request(ApprovalRule::AnyApprover);
            let err = r
                .decide(approver(level), DecisionKind::Approve, None, t)
                .unwrap_err();
            assert!(matches!(err, DomainError::Unauthorized(_)), "{level:?}");
            assert_eq!(r.status, ApprovalStatus::Pending);
            assert!(r.decisions.is_empty());
        }
        // OwnerOnly rejects approvers.
        let mut r = request(ApprovalRule::OwnerOnly);
        assert!(
            r.decide(
                approver(AccessLevel::Approver),
                DecisionKind::Approve,
                None,
                t
            )
            .is_err()
        );
        assert!(
            r.decide(approver(AccessLevel::Owner), DecisionKind::Approve, None, t)
                .is_ok()
        );
        // Designated.
        let designated = approver(AccessLevel::Approver);
        let mut r = request(ApprovalRule::Designated {
            approvers: vec![designated.user_id],
        });
        assert!(
            r.decide(approver(AccessLevel::Owner), DecisionKind::Approve, None, t)
                .is_err(),
            "even an owner is not designated"
        );
        assert!(r.decide(designated, DecisionKind::Approve, None, t).is_ok());
    }

    #[test]
    fn unauthorized_attempt_on_expired_request_still_expires_it() {
        // Deadline handling precedes authorization so a sweep-equivalent
        // happens regardless of who knocks.
        let mut r = request(ApprovalRule::AnyApprover);
        let out = r
            .decide(
                approver(AccessLevel::Observer),
                DecisionKind::Approve,
                None,
                r.expires_at + Duration::seconds(1),
            )
            .unwrap();
        assert_eq!(out, DecisionOutcome::Expired);
    }

    #[test]
    fn cancel_only_while_pending() {
        let mut r = request(ApprovalRule::AnyApprover);
        r.cancel(test_epoch()).unwrap();
        assert_eq!(r.status, ApprovalStatus::Cancelled);
        assert!(r.cancel(test_epoch()).is_err());
        let err = r
            .decide(
                approver(AccessLevel::Owner),
                DecisionKind::Approve,
                None,
                test_epoch(),
            )
            .unwrap_err();
        assert!(matches!(err, DomainError::Conflict(_)));
    }

    #[test]
    fn serde_roundtrip() {
        let mut r = request(ApprovalRule::MultipleRequired { required: 2 });
        r.decide(
            approver(AccessLevel::Owner),
            DecisionKind::Approve,
            Some("looks fine".into()),
            test_epoch() + Duration::minutes(1),
        )
        .unwrap();
        let j = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<ApprovalRequest>(&j).unwrap(), r);
    }

    proptest! {
        /// Whatever sequence of (time, actor, decision) attempts happens, an
        /// approval that has Expired never ends up Approved, and a resolved
        /// request never changes.
        #[test]
        fn expired_never_approved_under_any_interleaving(
            attempts in proptest::collection::vec(
                (0i64..1200, 0usize..4, proptest::bool::ANY), 1..30)
        ) {
            let mut r = request(ApprovalRule::MultipleRequired { required: 2 });
            let levels = [
                AccessLevel::Owner, AccessLevel::Approver,
                AccessLevel::Editor, AccessLevel::Observer,
            ];
            let users: Vec<UserId> = (0..4).map(|_| UserId::new()).collect();
            let mut was_expired = false;
            for (secs, who, approve) in attempts {
                let snapshot = r.clone();
                let a = Approver { user_id: users[who], access_level: levels[who], client_id: None };
                let kind = if approve { DecisionKind::Approve } else { DecisionKind::Reject };
                let res = r.decide(a, kind, None, test_epoch() + Duration::seconds(secs));
                if snapshot.status != ApprovalStatus::Pending {
                    prop_assert!(res.is_err());
                    prop_assert_eq!(&r, &snapshot);
                }
                if r.status == ApprovalStatus::Expired { was_expired = true; }
                if was_expired { prop_assert_eq!(r.status, ApprovalStatus::Expired); }
                if r.status == ApprovalStatus::Approved {
                    prop_assert!(r.approval_count() >= 2);
                    prop_assert!(r.resolved_at.is_some_and(|t| t < r.expires_at));
                }
            }
        }
    }
}
