//! `permission.*` methods.
//!
//! Decisions are **atomic**: exactly one decision is ever applied to an
//! approval. A repeated identical decision returns the recorded outcome with
//! `applied = false`; a conflicting decision (or one on an `expired` or
//! `cancelled` approval) fails with `session_conflict`. An expired approval
//! never silently becomes approved.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::dto::{ApprovalRequest, ApprovalScope, ApprovalStatus, PolicyRule, PolicyScope};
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
    /// How long the approval applies (default `once`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<ApprovalScope>,
    /// Time limit for non-`once` scopes.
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
