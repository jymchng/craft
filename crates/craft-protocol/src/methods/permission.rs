//! `permission.*` methods.
//!
//! Decisions are **atomic**: exactly one decision is ever applied to an
//! approval. A repeated identical decision returns the recorded outcome with
//! `applied = false`; a conflicting decision (or one on an `expired` or
//! `cancelled` approval) fails with `session_conflict`. An expired approval
//! never silently becomes approved.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::dto::{
    ApprovalRequest, ApprovalScope, ApprovalStatus, EffectivePolicyRule, GrantResult,
    PermissionMode, PolicyRule, PolicyScope,
};
use crate::ids::{ApprovalId, PolicyId, SessionId};
use crate::pagination::{PageInfo, PageRequest};

/// Params of `permission.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionListParams {
    /// Restrict to a session (otherwise all sessions visible to the caller).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Any of these statuses (default: `pending`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status: Vec<ApprovalStatus>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `permission.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionListResult {
    /// Approval requests.
    pub items: Vec<ApprovalRequest>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `permission.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionGetParams {
    /// Approval.
    pub approval_id: ApprovalId,
}

/// Result of `permission.get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionResult {
    /// The approval request.
    pub approval: ApprovalRequest,
}

/// Params of `permission.approve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionApproveParams {
    /// Approval.
    pub approval_id: ApprovalId,
    /// How long the approval applies (default `once`). Any other scope must
    /// be listed in the approval's `offered_scopes`, otherwise the call fails
    /// with `validation_error` and nothing is decided. The approval itself
    /// stands even when the server then refuses to create the grant
    /// (`PermissionDecisionResult::grant`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<ApprovalScope>,
    /// End of the grant for non-`once` scopes (must be in the future).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    /// Justification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// Params of `permission.reject`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRejectParams {
    /// Approval.
    pub approval_id: ApprovalId,
    /// Justification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// Result of `permission.approve` / `permission.reject`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionDecisionResult {
    /// The approval after the decision.
    pub approval: ApprovalRequest,
    /// True when this call applied the decision; false when an identical
    /// decision had already been applied (idempotent repeat).
    pub applied: bool,
    /// Outcome of the grant requested with a non-`once` scope; absent for
    /// one-time approvals, rejections and idempotent repeats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<GrantResult>,
}

/// Params of `permission.list_policies`: the rules in effect for a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionListPoliciesParams {
    /// Session whose effective rules (configured, project, workspace and
    /// session grants) are listed.
    pub session_id: SessionId,
    /// Include rules that have expired (default `false`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_expired: bool,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `permission.list_policies`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionListPoliciesResult {
    /// The session's permission mode.
    pub permission_mode: PermissionMode,
    /// Whether the operator enabled the `bypass` mode.
    pub bypass_mode_enabled: bool,
    /// Rules, ordered by source (config, grant, session), scope and age.
    pub items: Vec<EffectivePolicyRule>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `permission.update_policy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionUpdatePolicyParams {
    /// Where the rules apply.
    pub scope: PolicyScope,
    /// Identifier of the scoped resource (session, workspace or project id);
    /// absent for `user` scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_id: Option<String>,
    /// Rules to add or replace (matched by `id` when present).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upsert: Vec<PolicyRule>,
    /// Rules to remove.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<PolicyId>,
}

/// Result of `permission.update_policy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionUpdatePolicyResult {
    /// The rules in effect for the scope after the update.
    pub rules: Vec<PolicyRule>,
}
