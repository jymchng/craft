//! `permission.*` over real sockets: listing, atomic decisions, access caps.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
mod ns_support;

use chrono::Duration;
use craft_application::ports::ApprovalRepo;
use craft_domain::entities::{
    ApprovalRequest, ApprovalRule, NewApprovalRequest, PermissionCategory, RiskLevel,
};
use craft_domain::ids::{RuntimeId, SessionId, TurnId};
use craft_domain::names::AgentId;
use futures::future::join_all;
use ns_support::{Fx, assert_err, assert_invalid_params, ok_on};
use serde_json::json;

async fn seed(fx: &Fx, session: &str, turn: &str, rule: ApprovalRule) -> String {
    let now = fx.ts.handle.shared().now();
    let req = ApprovalRequest::new(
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
            rule,
            expires_at: now + Duration::minutes(10),
        },
        now,
    )
    .unwrap();
    ApprovalRepo::create(&fx.ts.harness.store, req.clone())
        .await
        .unwrap();
    req.id.to_string()
}

async fn setup() -> (Fx, String, String) {
    let fx = Fx::new().await;
    let sid = fx.session().await;
    let (turn, _) = fx.turn(&sid, "go").await;
    (fx, sid, turn)
}

#[tokio::test]
async fn list_get_and_dto_shape() {
    let (fx, sid, turn) = setup().await;
    let a = seed(&fx, &sid, &turn, ApprovalRule::AnyApprover).await;
    let b = seed(&fx, &sid, &turn, ApprovalRule::AnyApprover).await;

    let list = fx.ok("permission.list", json!({"session_id": sid})).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 2);
    let first = &list["items"][0];
    assert_eq!(first["status"], "pending");
    assert_eq!(first["risk_level"], "medium");
    assert_eq!(first["requested_permissions"], json!(["shell_execution"]));
    assert_eq!(first["requesting_agent"], "agt_coder");
    assert_eq!(first["turn_id"], json!(turn));
    assert!(first["expires_at"].is_string());
    assert!(first["decision"].is_null());

    // pagination and status filters
    let page = fx
        .ok("permission.list", json!({"session_id": sid, "limit": 1}))
        .await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert!(page["next_cursor"].is_string());
    let rest = fx
        .ok(
            "permission.list",
            json!({"session_id": sid, "limit": 1, "cursor": page["next_cursor"]}),
        )
        .await;
    assert_eq!(rest["items"].as_array().unwrap().len(), 1);
    assert_ne!(page["items"][0]["id"], rest["items"][0]["id"]);
    let approved = fx
        .ok(
            "permission.list",
            json!({"session_id": sid, "status": ["approved"]}),
        )
        .await;
    assert!(approved["items"].as_array().unwrap().is_empty());
    let err = fx
        .err("permission.list", json!({"session_id": sid, "cursor": "x"}))
        .await;
    assert_eq!(err["code"], -32007);
    assert_err(
        &fx.err("permission.list", json!({})).await,
        -32003,
        "validation",
    );

    let got = fx.ok("permission.get", json!({"approval_id": a})).await;
    assert_eq!(got["approval"]["id"], json!(a));
    assert_invalid_params(
        &fx.err("permission.get", json!({"approval_id": "ses_x"}))
            .await,
    );
    assert_err(
        &fx.err(
            "permission.get",
            json!({"approval_id": "apr_00000000-0000-7000-8000-000000000000"}),
        )
        .await,
        -32004,
        "not_found",
    );

    // another user cannot see approvals
    let other = fx.other_user(&[]).await;
    assert_err(
        &other
            .call("permission.get", json!({"approval_id": b}))
            .await
            .unwrap_err(),
        -32004,
        "not_found",
    );
    assert_err(
        &other
            .call("permission.approve", json!({"approval_id": b}))
            .await
            .unwrap_err(),
        -32004,
        "not_found",
    );
    assert_err(
        &other
            .call("permission.list", json!({"session_id": sid}))
            .await
            .unwrap_err(),
        -32004,
        "not_found",
    );
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn approve_reject_and_repeat_semantics() {
    let (fx, sid, turn) = setup().await;
    let a = seed(&fx, &sid, &turn, ApprovalRule::AnyApprover).await;
    let b = seed(&fx, &sid, &turn, ApprovalRule::AnyApprover).await;

    let r = fx
        .ok(
            "permission.approve",
            json!({"approval_id": a, "comment": "looks safe"}),
        )
        .await;
    assert_eq!(r["applied"], true);
    assert_eq!(r["approval"]["status"], "approved");
    assert_eq!(r["approval"]["decision"]["decision"], "approve");
    assert_eq!(r["approval"]["decision"]["comment"], "looks safe");
    assert!(
        r["approval"]["decision"]["decided_by"]
            .as_str()
            .unwrap()
            .starts_with("usr_")
    );

    // identical repeat: success, not applied again
    let again = fx.ok("permission.approve", json!({"approval_id": a})).await;
    assert_eq!(again["applied"], false);
    assert_eq!(again["approval"]["status"], "approved");
    // conflicting late decision
    let err = fx.err("permission.reject", json!({"approval_id": a})).await;
    assert_err(&err, -32005, "session_conflict");

    let rej = fx
        .ok(
            "permission.reject",
            json!({"approval_id": b, "comment": "no"}),
        )
        .await;
    assert_eq!(rej["applied"], true);
    assert_eq!(rej["approval"]["status"], "rejected");
    let err = fx
        .err("permission.approve", json!({"approval_id": b}))
        .await;
    assert_err(&err, -32005, "session_conflict");

    // a grant scope the approval does not offer is refused (nothing decided)
    let c = seed(&fx, &sid, &turn, ApprovalRule::AnyApprover).await;
    let err = fx
        .err(
            "permission.approve",
            json!({"approval_id": c, "scope": "project"}),
        )
        .await;
    assert_err(&err, -32003, "validation");
    let ok = fx
        .ok(
            "permission.approve",
            json!({"approval_id": c, "scope": "once"}),
        )
        .await;
    assert_eq!(ok["applied"], true);
    // list by status
    let done = fx
        .ok(
            "permission.list",
            json!({"session_id": sid, "status": ["approved", "rejected"]}),
        )
        .await;
    assert_eq!(done["items"].as_array().unwrap().len(), 3);
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn concurrent_decisions_apply_exactly_one() {
    let (fx, sid, turn) = setup().await;
    // 1. approve vs reject: one winner, one conflict
    for _ in 0..5 {
        let id = seed(&fx, &sid, &turn, ApprovalRule::AnyApprover).await;
        let approve = fx.c.call("permission.approve", json!({"approval_id": id}));
        let reject = fx.c.call("permission.reject", json!({"approval_id": id}));
        let (a, r) = futures::join!(approve, reject);
        let wins = [&a, &r]
            .iter()
            .filter(|x| x.as_ref().is_ok_and(|v| v["applied"] == true))
            .count();
        let conflicts = [&a, &r]
            .iter()
            .filter(|x| x.as_ref().is_err_and(|e| e["code"] == -32005))
            .count();
        assert_eq!((wins, conflicts), (1, 1), "approve={a:?} reject={r:?}");
        let stored = fx.ok("permission.get", json!({"approval_id": id})).await;
        assert_ne!(stored["approval"]["status"], "pending");
    }
    // 2. many identical approvals: exactly one applied, the rest are repeats
    let id = seed(&fx, &sid, &turn, ApprovalRule::AnyApprover).await;
    let calls = (0..16).map(|_| fx.c.call("permission.approve", json!({"approval_id": id})));
    let results = join_all(calls).await;
    let applied = results
        .iter()
        .filter(|r| r.as_ref().is_ok_and(|v| v["applied"] == true))
        .count();
    let repeats = results
        .iter()
        .filter(|r| r.as_ref().is_ok_and(|v| v["applied"] == false))
        .count();
    assert_eq!(applied, 1, "{results:?}");
    assert_eq!(repeats, 15, "{results:?}");
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn only_approver_level_clients_decide() {
    let (fx, sid, turn) = setup().await;
    let id = seed(&fx, &sid, &turn, ApprovalRule::AnyApprover).await;
    // an observer-capped attachment cannot decide (and cannot mutate), but can read
    let observer = fx.ts.unix_client(&[]).await;
    ok_on(
        &observer,
        "session.attach",
        json!({"session_id": sid, "access_level": "observer"}),
    )
    .await;
    ok_on(&observer, "permission.get", json!({"approval_id": id})).await;
    let err = observer
        .call("permission.reject", json!({"approval_id": id}))
        .await
        .unwrap_err();
    assert_err(&err, -32002, "authorization");
    let err = observer
        .call("permission.approve", json!({"approval_id": id}))
        .await
        .unwrap_err();
    assert_err(&err, -32002, "authorization");
    let stored = fx.ok("permission.get", json!({"approval_id": id})).await;
    assert_eq!(stored["approval"]["status"], "pending");
    // the uncapped owner can
    let ok = fx
        .ok("permission.approve", json!({"approval_id": id}))
        .await;
    assert_eq!(ok["applied"], true);
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn multi_approver_rules_stay_pending_until_satisfied() {
    let (fx, sid, turn) = setup().await;
    let id = seed(
        &fx,
        &sid,
        &turn,
        ApprovalRule::MultipleRequired { required: 2 },
    )
    .await;
    // the same user cannot satisfy a two-approver rule alone
    let first =
        fx.c.call("permission.approve", json!({"approval_id": id}))
            .await;
    match first {
        Ok(v) => assert_eq!(v["approval"]["status"], "pending", "{v:#}"),
        Err(e) => assert!(matches!(e["code"].as_i64(), Some(-32005 | -32003)), "{e:#}"),
    }
    let stored = fx.ok("permission.get", json!({"approval_id": id})).await;
    assert_eq!(stored["approval"]["status"], "pending");
    fx.ts.shutdown().await;
}
