//! Agent-hub methods over real sockets: `feed.*`, `session.mark_seen`,
//! `hub.preferences.*`, the hub fields of `session.list` and `permission.list`
//! without a session.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
mod ns_support;

use std::time::Duration;

use chrono::Duration as ChronoDuration;
use common::{Conn, Options};
use craft_application::ports::{AppendOptions, ApprovalRepo};
use craft_domain::entities::{
    ApprovalRequest, ApprovalRule, NewApprovalRequest, PermissionCategory, RiskLevel,
};
use craft_domain::events::EventPayload;
use craft_domain::ids::{RuntimeId, SessionId, TurnId};
use craft_domain::names::AgentId;
use ns_support::{Fx, assert_err, ok_on};
use serde_json::{Value, json};

async fn hub_fx() -> Fx {
    Fx::with(Options {
        hub: true,
        ..Options::default()
    })
    .await
}

/// Next `feed.notify` params, skipping other notifications.
async fn next_feed(conn: &Conn, timeout: Duration) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let n = conn.next_notification(left).await?;
        if n["method"] == "feed.notify" {
            return Some(n["params"].clone());
        }
    }
}

/// Collects feed entries until `pred` holds for one of them, checking batch
/// coverage contiguity on the way.
async fn feed_until(conn: &Conn, cursor: &mut u64, pred: impl Fn(&Value) -> bool) -> Vec<Value> {
    let mut seen = Vec::new();
    loop {
        let batch = next_feed(conn, Duration::from_secs(10))
            .await
            .expect("a feed batch");
        assert_eq!(
            batch["after_feed_sequence"].as_u64().unwrap(),
            *cursor,
            "contiguous coverage: {batch}"
        );
        *cursor = batch["through_feed_sequence"].as_u64().unwrap();
        for e in batch["entries"].as_array().unwrap() {
            assert!(e["feed_sequence"].as_u64().unwrap() <= *cursor);
            seen.push(e.clone());
            if pred(e) {
                return seen;
            }
        }
    }
}

async fn seed_approval(fx: &Fx, session: &str, turn: &str) -> String {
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
            rule: ApprovalRule::AnyApprover,
            expires_at: now + ChronoDuration::minutes(10),
        },
        now,
    )
    .unwrap();
    ApprovalRepo::create(&fx.ts.harness.store, req.clone())
        .await
        .unwrap();
    req.id.to_string()
}

#[tokio::test]
async fn feed_subscribe_replays_then_goes_live() {
    let fx = hub_fx().await;
    let a = fx.session_titled("first").await;
    // Replay from the start.
    let sub = fx
        .ok("feed.subscribe", json!({"after_feed_sequence": 0}))
        .await;
    assert_eq!(sub["after_feed_sequence"], 0);
    let mut cursor = 0;
    let replayed = feed_until(&fx.c, &mut cursor, |e| {
        e["kind"] == "session_created" && e["session_id"] == json!(a)
    })
    .await;
    assert_eq!(replayed[0]["title"], "first");
    // The live switch marker, then live entries for a new session.
    let b = fx.session_titled("second").await;
    let live = feed_until(&fx.c, &mut cursor, |e| e["session_id"] == json!(b)).await;
    let created = live.last().unwrap();
    assert_eq!(created["kind"], "session_created");
    assert_eq!(created["status"], "created");

    // Unsubscribe: nothing more arrives.
    let id = sub["subscription_id"].clone();
    let r = fx
        .ok("feed.unsubscribe", json!({"subscription_id": id}))
        .await;
    assert_eq!(r["unsubscribed"], true);
    let r = fx
        .ok("feed.unsubscribe", json!({"subscription_id": id}))
        .await;
    assert_eq!(r["unsubscribed"], false);
}

#[tokio::test]
async fn feed_replay_cursor_and_visibility() {
    let fx = hub_fx().await;
    let _ = fx.session_titled("owned").await;
    // Wait for the projection.
    let mut page = Value::Null;
    for _ in 0..100 {
        page = fx.ok("feed.replay", json!({})).await;
        if !page["entries"].as_array().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!page["entries"].as_array().unwrap().is_empty());
    let head = page["head_feed_sequence"].as_u64().unwrap();
    let err = fx
        .err("feed.replay", json!({"after_feed_sequence": head + 5}))
        .await;
    assert_err(&err, -32007, "cursor_invalid");
    let err = fx
        .err("feed.subscribe", json!({"after_feed_sequence": head + 5}))
        .await;
    assert_err(&err, -32007, "cursor_invalid");
    let err = fx
        .err(
            "feed.replay",
            json!({"filter": {"workspace_path_prefix": ""}}),
        )
        .await;
    assert_err(&err, -32003, "validation");

    // Another principal sees none of it, but its cursor advances.
    let other = fx.other_user(&[]).await;
    let theirs = ok_on(&other, "feed.replay", json!({})).await;
    assert!(theirs["entries"].as_array().unwrap().is_empty());
    assert_eq!(theirs["through_feed_sequence"], json!(head));
}

#[tokio::test]
async fn mark_seen_attention_and_list_fields() {
    let fx = hub_fx().await;
    let sid = fx.session_titled("watched").await;
    let list = fx.ok("session.list", json!({})).await;
    let row = &list["items"][0];
    assert_eq!(row["attention"], "none");
    assert_eq!(row["title_source"], "user");
    let r = fx.ok("session.mark_seen", json!({"session_id": sid})).await;
    assert_eq!(r["attention"], "none");
    assert!(r["seen_sequence"].as_u64().unwrap() >= 1);
    let got = fx.ok("session.get", json!({"session_id": sid})).await;
    assert_eq!(got["session"]["seen_sequence"], r["seen_sequence"]);
    // Validation: ahead of the head.
    let err = fx
        .err(
            "session.mark_seen",
            json!({"session_id": sid, "sequence": 9999}),
        )
        .await;
    assert_err(&err, -32003, "validation");
    // Another principal cannot see or mark it.
    let other = fx.other_user(&[]).await;
    let err = other
        .call("session.mark_seen", json!({"session_id": sid}))
        .await
        .unwrap_err();
    assert_eq!(err["code"], -32004);
}

#[tokio::test]
async fn preferences_round_trip() {
    let fx = hub_fx().await;
    let sid = fx.session().await;
    let empty = fx.ok("hub.preferences.get", json!({})).await;
    assert_eq!(empty["revision"], 0);
    assert_eq!(empty["preferences"]["group_mode"], "status");
    let set = fx
        .ok(
            "hub.preferences.set",
            json!({
                "preferences": {
                    "pinned": [sid],
                    "order": [sid],
                    "group_mode": "workspace",
                    "collapsed_groups": ["idle"]
                },
                "expected_revision": 0
            }),
        )
        .await;
    assert_eq!(set["revision"], 1);
    let got = fx.ok("hub.preferences.get", json!({})).await;
    assert_eq!(got["preferences"]["pinned"], json!([sid]));
    assert_eq!(got["preferences"]["group_mode"], "workspace");
    let err = fx
        .err(
            "hub.preferences.set",
            json!({"preferences": {}, "expected_revision": 0}),
        )
        .await;
    assert_err(&err, -32005, "session_conflict");
    let err = fx
        .err(
            "hub.preferences.set",
            json!({"preferences": {"collapsed_groups": ["Bad Key"]}}),
        )
        .await;
    assert_err(&err, -32003, "validation");
    // Per principal.
    let other = fx.other_user(&[]).await;
    let theirs = ok_on(&other, "hub.preferences.get", json!({})).await;
    assert_eq!(theirs["revision"], 0);
}

#[tokio::test]
async fn permission_list_without_session_spans_visible_sessions() {
    let fx = hub_fx().await;
    let a = fx.session_titled("a").await;
    let b = fx.session_titled("b").await;
    let (ta, _) = fx.turn(&a, "go").await;
    let (tb, _) = fx.turn(&b, "go").await;
    let x = seed_approval(&fx, &a, &ta).await;
    let y = seed_approval(&fx, &b, &tb).await;
    let all = fx.ok("permission.list", json!({})).await;
    let ids: Vec<&str> = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&x.as_str()) && ids.contains(&y.as_str()));
    // Paginated.
    let first = fx.ok("permission.list", json!({"limit": 1})).await;
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    let cursor = first["next_cursor"].clone();
    assert!(cursor.is_string());
    let second = fx
        .ok("permission.list", json!({"limit": 1, "cursor": cursor}))
        .await;
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert_ne!(second["items"][0]["id"], first["items"][0]["id"]);
    // Another principal sees none.
    let other = fx.other_user(&[]).await;
    let theirs = ok_on(&other, "permission.list", json!({})).await;
    assert!(theirs["items"].as_array().unwrap().is_empty());
    // A malformed cursor is a validation error.
    let err = fx.err("permission.list", json!({"cursor": "nope"})).await;
    assert_err(&err, -32003, "validation");
    let _ = AppendOptions::default();
    let _ = EventPayload::Unknown(json!({}));
}

#[tokio::test]
async fn without_a_hub_store_the_methods_are_unsupported() {
    let fx = Fx::new().await;
    let err = fx.err("hub.preferences.get", json!({})).await;
    assert_eq!(common::kind(&err), "unsupported_capability");
    let err = fx.err("permission.list", json!({})).await;
    assert_err(&err, -32003, "validation");
    let list = fx.ok("session.list", json!({})).await;
    assert!(
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s.get("attention").is_none())
    );
}
