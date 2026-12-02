//! Permission prompts for default clients, grants through `permission.approve`,
//! `permission.list_policies` and `session.set_permission_mode`, over real
//! sockets.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
mod ns_support;

use std::time::Duration;

use chrono::Duration as ChronoDuration;
use craft_application::ports::{ApprovalRepo, EventStore};
use craft_domain::entities::{
    ApprovalRequest, ApprovalRule, GrantScope, NewApprovalRequest, PermissionCategory, RiskLevel,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::PermissionRequestedPayload;
use craft_domain::ids::{RuntimeId, SessionId, TurnId};
use craft_domain::names::AgentId;
use craft_protocol::events::{EventEnvelope, PermissionEventPayload};
use ns_support::{Fx, assert_err, ok_on};
use serde_json::{Value, json};

/// The capability set the TUI declares (`craft_tui::recommended_capabilities`):
/// `permission.approve` and `streaming`, but **not** `interactive_approval`.
const TUI_CAPS: &[&str] = &[
    "session.subscribe",
    "session.attach",
    "session.create",
    "permission.approve",
    "streaming",
    "rich_diff",
    "terminal",
    "notifications",
    "transcript.read",
    "debug.inspect",
];

fn approval(fx: &Fx, session: &str, turn: &str, offered: Vec<GrantScope>) -> ApprovalRequest {
    let now = fx.ts.handle.shared().now();
    let mut req = ApprovalRequest::new(
        NewApprovalRequest {
            session_id: session.parse::<SessionId>().unwrap(),
            turn_id: turn.parse::<TurnId>().unwrap(),
            runtime_id: RuntimeId::new(),
            tool_execution_id: None,
            requesting_agent: AgentId::new("coder").unwrap(),
            action_description: "run cargo test".to_owned(),
            risk_level: RiskLevel::Medium,
            requested_permissions: vec![PermissionCategory::ShellExecution],
            request_payload_summary: "cargo test".to_owned(),
            rule: ApprovalRule::AnyApprover,
            expires_at: now + ChronoDuration::minutes(10),
        },
        now,
    )
    .unwrap();
    req.offered_scopes = offered;
    req
}

async fn seed(fx: &Fx, session: &str, turn: &str, offered: Vec<GrantScope>) -> ApprovalRequest {
    let req = approval(fx, session, turn, offered);
    ApprovalRepo::create(&fx.ts.harness.store, req.clone())
        .await
        .unwrap();
    req
}

/// Append `permission.requested` for `req` (as the daemon's approval sink
/// does).
async fn request_event(fx: &Fx, req: &ApprovalRequest) {
    let cmd = fx.ts.harness.ctx.system_command("test.request");
    let ev = fx
        .ts
        .harness
        .ctx
        .event(
            &cmd,
            req.session_id,
            EventPayload::PermissionRequested(PermissionRequestedPayload {
                approval_id: req.id,
                tool_execution_id: req.tool_execution_id,
                requesting_agent: req.requesting_agent.clone(),
                action_description: req.action_description.clone(),
                risk_level: req.risk_level,
                requested_permissions: req.requested_permissions.clone(),
                request_payload_summary: req.request_payload_summary.clone(),
                rule: req.rule.clone(),
                expires_at: req.expires_at,
                approval: Some(Box::new(req.clone())),
            }),
        )
        .unwrap()
        .with_turn(req.turn_id);
    EventStore::append(
        &fx.ts.harness.store,
        &req.session_id,
        vec![ev],
        Default::default(),
    )
    .await
    .unwrap();
}

/// Reads `event.notify` batches until an event of `event_type` arrives.
async fn wait_for(conn: &common::Conn, event_type: &str) -> Value {
    loop {
        let batch = conn
            .next_batch(Duration::from_secs(10))
            .await
            .unwrap_or_else(|| panic!("no `{event_type}` event"));
        if let Some(e) = batch["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["event_type"] == event_type)
        {
            return e.clone();
        }
    }
}

#[tokio::test]
async fn a_tui_client_receives_the_approval_prompt_with_offered_scopes() {
    let fx = Fx::new().await;
    let sid = fx.session().await;
    let (turn, _) = fx.turn(&sid, "go").await;
    let tui = fx.ts.unix_client(TUI_CAPS).await;

    // Replay path: the request exists before the client subscribes.
    let first = seed(&fx, &sid, &turn, vec![GrantScope::Session]).await;
    request_event(&fx, &first).await;
    ok_on(
        &tui,
        "session.subscribe",
        json!({"session_id": sid, "after_sequence": 0}),
    )
    .await;
    let ev = wait_for(&tui, "permission.requested").await;
    let env: EventEnvelope = serde_json::from_value(ev.clone()).unwrap();
    let payload: PermissionEventPayload = env.payload_as().expect("documented payload shape");
    assert_eq!(payload.approval.id.as_str(), first.id.to_string());
    assert_eq!(
        serde_json::to_value(&payload.approval.offered_scopes).unwrap(),
        json!(["once", "session"])
    );
    // Deprecated convention, kept for one release.
    assert_eq!(
        ev["payload"]["approval"]["request_payload_summary"]["offered_scopes"],
        json!(["once", "session"])
    );
    // The payload is exactly the documented `PermissionEventPayload`: no
    // domain payload field (such as the flat `approval_id`) is on the wire
    // (event conformance, `docs/api/events.md`).
    assert_eq!(
        ev["payload"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["approval"]
    );

    // Live path: a second request while subscribed.
    let second = seed(&fx, &sid, &turn, vec![]).await;
    request_event(&fx, &second).await;
    let ev = loop {
        let ev = wait_for(&tui, "permission.requested").await;
        if ev["payload"]["approval"]["id"] == json!(second.id.to_string()) {
            break ev;
        }
    };
    assert_eq!(ev["payload"]["approval"]["offered_scopes"], json!(["once"]));
    assert_eq!(
        ev["payload"]["approval"]["request_payload_summary"],
        "cargo test"
    );
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn approve_with_an_offered_scope_reports_the_grant() {
    let fx = Fx::new().await;
    let sid = fx.session().await;
    let (turn, _) = fx.turn(&sid, "go").await;

    // Not offered: refused, nothing decided.
    let once_only = seed(&fx, &sid, &turn, vec![]).await;
    let err = fx
        .err(
            "permission.approve",
            json!({"approval_id": once_only.id.to_string(), "scope": "project"}),
        )
        .await;
    assert_err(&err, -32003, "validation");
    let got = fx
        .ok(
            "permission.get",
            json!({"approval_id": once_only.id.to_string()}),
        )
        .await;
    assert_eq!(got["approval"]["status"], "pending");
    assert_eq!(got["approval"]["offered_scopes"], json!(["once"]));
    // `expires_at` only bounds grants.
    let err = fx
        .err(
            "permission.approve",
            json!({"approval_id": once_only.id.to_string(), "expires_at": "2100-01-01T00:00:00Z"}),
        )
        .await;
    assert_err(&err, -32003, "validation");

    // Offered: approved and remembered.
    let offering = seed(&fx, &sid, &turn, vec![GrantScope::Session]).await;
    let res = fx
        .ok(
            "permission.approve",
            json!({"approval_id": offering.id.to_string(), "scope": "session"}),
        )
        .await;
    assert_eq!(res["applied"], true);
    assert_eq!(res["approval"]["status"], "approved");
    assert_eq!(res["grant"]["scope"], "session");
    assert_eq!(res["grant"]["created"], true);
    assert_eq!(res["grant"]["policy_ids"].as_array().unwrap().len(), 1);
    // An idempotent repeat reports no new grant.
    let again = fx
        .ok(
            "permission.approve",
            json!({"approval_id": offering.id.to_string(), "scope": "session"}),
        )
        .await;
    assert_eq!(again["applied"], false);
    assert!(again.get("grant").is_none());
    // A one-time approval has no grant.
    let plain = seed(&fx, &sid, &turn, vec![GrantScope::Session]).await;
    let res = fx
        .ok(
            "permission.approve",
            json!({"approval_id": plain.id.to_string()}),
        )
        .await;
    assert!(res.get("grant").is_none());
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn permission_mode_round_trip_and_policy_listing() {
    let fx = Fx::new().await;
    let sid = fx.session().await;
    let s = fx.ok("session.get", json!({"session_id": sid})).await;
    assert_eq!(s["session"]["permission_mode"], "default");

    let s = fx
        .ok(
            "session.set_permission_mode",
            json!({"session_id": sid, "permission_mode": "plan", "reason": "read first"}),
        )
        .await;
    assert_eq!(s["session"]["permission_mode"], "plan");
    let s = fx.ok("session.get", json!({"session_id": sid})).await;
    assert_eq!(s["session"]["permission_mode"], "plan");

    // The event is durable history.
    let events = fx
        .ok(
            "event.list",
            json!({"session_id": sid, "filter": {"types": ["session.permission_mode.changed"]}}),
        )
        .await;
    let ev = &events["events"][0];
    assert_eq!(ev["payload"]["from"], "default");
    assert_eq!(ev["payload"]["to"], "plan");
    assert_eq!(ev["payload"]["reason"], "read first");

    // `bypass` is off unless the operator enables it.
    let err = fx
        .err(
            "session.set_permission_mode",
            json!({"session_id": sid, "permission_mode": "bypass"}),
        )
        .await;
    assert_err(&err, -32009, "unsupported_capability");
    let err = fx
        .err(
            "session.set_permission_mode",
            json!({"session_id": sid, "permission_mode": "nonsense"}),
        )
        .await;
    assert!(err["code"] == -32003 || err["code"] == -32602, "{err}");

    let listing = fx
        .ok("permission.list_policies", json!({"session_id": sid}))
        .await;
    assert_eq!(listing["permission_mode"], "plan");
    assert_eq!(listing["bypass_mode_enabled"], false);
    assert!(listing["items"].is_array());

    // Another user cannot see or change the session.
    let other = fx.other_user(&[]).await;
    assert_err(
        &other
            .call(
                "session.set_permission_mode",
                json!({"session_id": sid, "permission_mode": "default"}),
            )
            .await
            .unwrap_err(),
        -32004,
        "not_found",
    );
    assert_err(
        &other
            .call("permission.list_policies", json!({"session_id": sid}))
            .await
            .unwrap_err(),
        -32004,
        "not_found",
    );
    fx.ts.shutdown().await;
}
