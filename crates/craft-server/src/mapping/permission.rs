//! Domain to wire mapping for `permission.*`.
//!
//! The domain keeps every decision of a multi-approver rule; the wire
//! `decision` is the **latest** one. Decisions have no scope in the domain, so
//! the wire scope is always `once` (a grant created with the decision is
//! reported separately, in `PermissionDecisionResult::grant`). The requesting
//! agent is a name in the domain and a prefixed id on the wire (`agt_<name>`;
//! names with characters a wire id cannot carry are omitted).
//!
//! # Event payloads
//!
//! `permission.*` events are mapped to `PermissionEventPayload { approval }`
//! by [`super::event_payload`] through [`approval_request`]: the stored
//! approval, else the snapshot newer events carry, else one rebuilt from the
//! event's fields.

use chrono::{DateTime, Utc};
use craft_application::services::{EffectivePolicy, GrantOutcome, PolicySource};
use craft_domain::entities::{
    ApprovalDecision, ApprovalRequest, CategoryFilter, GrantScope, PolicyEffect, PolicyScope,
    TargetFilter,
};
use craft_domain::events::payloads::{PermissionEvaluatedPayload, PermissionRequestedPayload};
use craft_domain::events::{Event, EventPayload};
use craft_protocol::dto::{
    self as dto, ApprovalDecision as WireDecision, ApprovalRequest as WireApproval, ApprovalScope,
    EffectivePolicyRule, GrantResult,
};
use craft_protocol::ids::{
    AgentId, ApprovalId, ClientId, PolicyId, RuntimeId, SessionId, ToolExecutionId, TurnId, UserId,
};
use serde_json::{Value, json};

use super::common::{HandlerResult, enum_to_wire, wire};
use super::execution::rewire;

fn decision(d: &ApprovalDecision) -> HandlerResult<WireDecision> {
    Ok(WireDecision {
        decision: enum_to_wire(&d.decision)?,
        scope: ApprovalScope::Once,
        decided_by: Some(wire::<UserId>(&d.decided_by)?),
        client_id: d.client_id.as_ref().map(wire::<ClientId>).transpose()?,
        comment: d.reason.clone(),
        decided_at: d.decided_at,
    })
}

/// The wire scope of a grant scope.
#[must_use]
pub const fn scope_to_wire(s: GrantScope) -> ApprovalScope {
    match s {
        GrantScope::Session => ApprovalScope::Session,
        GrantScope::Workspace => ApprovalScope::Workspace,
        GrantScope::Project => ApprovalScope::Project,
    }
}

/// The grant scope of a wire scope (`None` for `once` and unknown values).
#[must_use]
pub const fn scope_to_domain(s: ApprovalScope) -> Option<GrantScope> {
    match s {
        ApprovalScope::Session => Some(GrantScope::Session),
        ApprovalScope::Workspace => Some(GrantScope::Workspace),
        ApprovalScope::Project => Some(GrantScope::Project),
        ApprovalScope::Once | ApprovalScope::Unknown => None,
    }
}

/// `once` followed by the grant scopes the broker offered.
fn offered(a: &ApprovalRequest) -> Vec<ApprovalScope> {
    std::iter::once(ApprovalScope::Once)
        .chain(a.offered_scopes.iter().copied().map(scope_to_wire))
        .collect()
}

/// The payload summary. **Deprecated convention, kept for one release:**
/// when grant scopes are offered the summary is an object
/// `{"summary": <text>, "offered_scopes": [...]}` (what clients read before
/// `offered_scopes` was a field); otherwise it is the plain text.
fn payload_summary(a: &ApprovalRequest) -> Value {
    if a.offered_scopes.is_empty() {
        Value::String(a.request_payload_summary.clone())
    } else {
        json!({
            "summary": a.request_payload_summary,
            "offered_scopes": offered(a),
        })
    }
}

/// Maps an approval request to its DTO.
///
/// # Errors
///
/// An internal error when an identifier is not representable on the wire.
pub fn approval_request(a: &ApprovalRequest) -> HandlerResult<WireApproval> {
    Ok(WireApproval {
        schema_version: craft_protocol::dto::default_schema_version(),
        id: wire::<ApprovalId>(&a.id)?,
        session_id: wire::<SessionId>(&a.session_id)?,
        turn_id: Some(wire::<TurnId>(&a.turn_id)?),
        runtime_id: Some(wire::<RuntimeId>(&a.runtime_id)?),
        tool_execution_id: a
            .tool_execution_id
            .as_ref()
            .map(wire::<ToolExecutionId>)
            .transpose()?,
        requesting_agent: AgentId::new(format!("agt_{}", a.requesting_agent)).ok(),
        action_description: a.action_description.clone(),
        risk_level: enum_to_wire(&a.risk_level)?,
        requested_permissions: a
            .requested_permissions
            .iter()
            .map(enum_to_wire)
            .collect::<HandlerResult<Vec<_>>>()?,
        request_payload_summary: Some(payload_summary(a)),
        expires_at: Some(a.expires_at),
        status: enum_to_wire(&a.status)?,
        created_at: a.created_at,
        decision: a.decisions.last().map(decision).transpose()?,
        offered_scopes: offered(a),
    })
}

/// Maps a grant outcome to its DTO.
///
/// # Errors
///
/// An internal error when a policy id is not representable on the wire.
pub fn grant_result(g: &GrantOutcome) -> HandlerResult<GrantResult> {
    Ok(GrantResult {
        scope: scope_to_wire(g.scope),
        created: g.created,
        policy_ids: g
            .policy_ids
            .iter()
            .map(wire::<PolicyId>)
            .collect::<HandlerResult<_>>()?,
        refused_code: g.refused_code.clone(),
        refused_reason: g
            .refused_reason
            .as_deref()
            .map(crate::error_map::sanitize_message),
    })
}

/// Maps an effective policy to its DTO; `now` decides `expired`.
///
/// # Errors
///
/// An internal error when an identifier is not representable on the wire.
pub fn effective_policy(
    p: &EffectivePolicy,
    now: DateTime<Utc>,
) -> HandlerResult<EffectivePolicyRule> {
    let (scope, scope_id) = match p.scope {
        PolicyScope::Global => (dto::PolicyScope::Global, None),
        PolicyScope::Project(id) => (dto::PolicyScope::Project, Some(id.to_string())),
        PolicyScope::Workspace(id) => (dto::PolicyScope::Workspace, Some(id.to_string())),
        PolicyScope::Session(id) => (dto::PolicyScope::Session, Some(id.to_string())),
    };
    let (tool, command) = match &p.target {
        TargetFilter::Any => (None, None),
        TargetFilter::Tool(t) => (Some(t.to_string()), None),
        TargetFilter::Command(c) => (None, Some(c.clone())),
    };
    Ok(EffectivePolicyRule {
        id: wire::<PolicyId>(&p.id)?,
        scope,
        scope_id,
        category: match p.category {
            CategoryFilter::Any => None,
            CategoryFilter::Only(c) => Some(enum_to_wire(&c)?),
        },
        tool,
        command,
        pattern: p.pattern.clone(),
        effect: enum_to_wire(&p.effect)?,
        source: match p.source {
            PolicySource::Config => dto::PolicySource::Config,
            PolicySource::Grant => dto::PolicySource::Grant,
            PolicySource::Session => dto::PolicySource::Session,
        },
        expires_at: p.expires_at,
        expired: p.expires_at.is_some_and(|e| e <= now),
        created_at: p.created_at,
        reason: p.reason.as_deref().map(crate::error_map::sanitize_message),
    })
}
