//! Builders shared by the tests.

use std::sync::Arc;

use chrono::Duration;
use craft_application::ports::RandomIdGenerator;
use craft_domain::clock::{Clock, ManualClock};
use craft_domain::entities::{
    ApprovalRule, FencingToken, NewApprovalRequest, PermissionCategory, RiskLevel,
};
use craft_domain::events::payloads::EmptyPayload;
use craft_domain::events::{EventPayload, NewEvent};
use craft_domain::ids::{SessionId, TurnId};
use craft_domain::names::AgentId;
use craft_runtime::worker::EventFactory;

pub fn factory(clock: &Arc<ManualClock>) -> EventFactory {
    EventFactory::new(clock.clone(), Arc::new(RandomIdGenerator))
}

/// A harmless persistable event for `session`.
pub fn plain_event(clock: &Arc<ManualClock>, session: SessionId) -> NewEvent {
    let f = factory(clock);
    f.event(
        f.correlation(),
        session,
        EventPayload::TurnQueued(EmptyPayload::default()),
    )
    .expect("event")
}

pub fn approval_request(
    clock: &Arc<ManualClock>,
    token: &FencingToken,
    turn: TurnId,
) -> NewApprovalRequest {
    NewApprovalRequest {
        session_id: token.session_id,
        turn_id: turn,
        runtime_id: token.runtime_id,
        tool_execution_id: None,
        requesting_agent: AgentId::new("agent").expect("agent id"),
        action_description: "run the test suite".to_owned(),
        risk_level: RiskLevel::Medium,
        requested_permissions: vec![PermissionCategory::ShellExecution],
        request_payload_summary: "cargo test".to_owned(),
        rule: ApprovalRule::AnyApprover,
        expires_at: clock.now() + Duration::hours(1),
    }
}
