//! Domain to wire mapping for `permission.*`.
//!
//! The domain keeps every decision of a multi-approver rule; the wire
//! `decision` is the **latest** one. Decisions have no scope in the domain, so
//! the wire scope is always `once`. The requesting agent is a name in the
//! domain and a prefixed id on the wire (`agt_<name>`; names with characters a
//! wire id cannot carry are omitted).

use craft_domain::entities::{ApprovalDecision, ApprovalRequest};
use craft_protocol::dto::{
    ApprovalDecision as WireDecision, ApprovalRequest as WireApproval, ApprovalScope,
};
use craft_protocol::ids::{
    AgentId, ApprovalId, ClientId, RuntimeId, SessionId, ToolExecutionId, TurnId, UserId,
};
use serde_json::Value;

use super::common::{HandlerResult, enum_to_wire, wire};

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
        request_payload_summary: Some(Value::String(a.request_payload_summary.clone())),
        expires_at: Some(a.expires_at),
        status: enum_to_wire(&a.status)?,
        created_at: a.created_at,
        decision: a.decisions.last().map(decision).transpose()?,
    })
}
