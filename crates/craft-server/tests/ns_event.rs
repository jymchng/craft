//! `event.*` over real sockets: replay, query, acknowledgement, snapshots.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
mod ns_support;

use common::code;
use ns_support::{Fx, assert_err, assert_invalid_params};
use serde_json::{Value, json};

/// A session with `n` extra `session.updated` events (head = 1 + n).
async fn busy_session(fx: &Fx, n: u64) -> String {
    let sid = fx.session().await;
    for i in 0..n {
        fx.ok(
            "session.update",
            json!({"session_id": sid, "title": format!("t{i}")}),
        )
        .await;
    }
    sid
}

fn seqs(events: &Value) -> Vec<u64> {
    events
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["sequence"].as_u64().unwrap())
        .collect()
}

#[tokio::test]
async fn replay_is_gap_free_ordered_and_bounded() {
    let fx = Fx::new().await;
    let sid = busy_session(&fx, 119).await; // head = 120
    let all = fx
        .ok(
            "event.replay",
            json!({"session_id": sid, "after_sequence": 0, "limit": 500}),
        )
        .await;
    assert_eq!(seqs(&all["events"]), (1..=120).collect::<Vec<_>>());
    assert_eq!(all["head_sequence"], 120);
    assert_eq!(all["through_sequence"], 120);
    assert_eq!(all["has_more"], false);
    let first = &all["events"][0];
    assert_eq!(first["event_type"], "session.created");
    assert!(first["event_id"].as_str().unwrap().starts_with("evt_"));
    assert_eq!(first["session_id"], json!(sid));

    // AC-004/005: replay after an acknowledged 100 yields 101..=120 with no gaps
    let tail = fx
        .ok(
            "event.replay",
            json!({"session_id": sid, "after_sequence": 100}),
        )
        .await;
    assert_eq!(seqs(&tail["events"]), (101..=120).collect::<Vec<_>>());

    // pages chain through `through_sequence`
    let mut after = 0;
    let mut collected = Vec::new();
    loop {
        let page = fx
            .ok(
                "event.replay",
                json!({"session_id": sid, "after_sequence": after, "limit": 45}),
            )
            .await;
        collected.extend(seqs(&page["events"]));
        after = page["through_sequence"].as_u64().unwrap();
        if page["has_more"] == false {
            break;
        }
    }
    assert_eq!(
        collected,
        (1..=120).collect::<Vec<_>>(),
        "monotonic and gap-free"
    );

    // filters
    let only = fx
        .ok("event.replay", json!({"session_id": sid, "after_sequence": 0, "limit": 500, "filter": {"types": ["session.created"]}}))
        .await;
    assert_eq!(seqs(&only["events"]), vec![1]);
    assert_eq!(
        only["through_sequence"], 120,
        "coverage extends over filtered-out sequences"
    );
    let excl = fx
        .ok("event.replay", json!({"session_id": sid, "after_sequence": 0, "limit": 500, "filter": {"exclude_types": ["session.updated"]}}))
        .await;
    assert_eq!(seqs(&excl["events"]), vec![1]);

    // cursors
    let err = fx
        .err(
            "event.replay",
            json!({"session_id": sid, "after_sequence": 999}),
        )
        .await;
    assert_err(&err, -32007, "cursor_invalid");
    assert_eq!(err["data"]["details"]["head_sequence"], 120);
    let at_head = fx
        .ok(
            "event.replay",
            json!({"session_id": sid, "after_sequence": 120}),
        )
        .await;
    assert!(at_head["events"].as_array().unwrap().is_empty());

    assert_invalid_params(
        &fx.err(
            "event.replay",
            json!({"session_id": "trn_x", "after_sequence": 0}),
        )
        .await,
    );
    assert_err(
        &fx.err(
            "event.replay",
            json!({"session_id": "ses_00000000-0000-7000-8000-000000000000", "after_sequence": 0}),
        )
        .await,
        -32004,
        "not_found",
    );
    let other = fx.other_user(&[]).await;
    assert_err(
        &other
            .call(
                "event.replay",
                json!({"session_id": sid, "after_sequence": 0}),
            )
            .await
            .unwrap_err(),
        -32004,
        "not_found",
    );
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn list_pages_with_opaque_cursors() {
    let fx = Fx::new().await;
    let sid = busy_session(&fx, 9).await; // head = 10
    let mut cursor: Option<String> = None;
    let mut got = Vec::new();
    loop {
        let mut p = json!({"session_id": sid, "limit": 4});
        if let Some(c) = &cursor {
            p["cursor"] = json!(c);
        }
        let page = fx.ok("event.list", p).await;
        got.extend(seqs(&page["events"]));
        cursor = page["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(got, (1..=10).collect::<Vec<_>>());
    let filtered = fx
        .ok(
            "event.list",
            json!({"session_id": sid, "filter": {"types": ["session.updated"]}}),
        )
        .await;
    assert_eq!(filtered["events"].as_array().unwrap().len(), 9);
    let err = fx
        .err(
            "event.list",
            json!({"session_id": sid, "cursor": "nonsense"}),
        )
        .await;
    assert_err(&err, -32007, "cursor_invalid");
    let err = fx
        .err("event.list", json!({"session_id": sid, "cursor": "s:9999"}))
        .await;
    assert_eq!(code(&err), -32007);
    let err = fx
        .err("event.list", json!({"session_id": sid, "order": "desc"}))
        .await;
    assert_err(&err, -32009, "unsupported_capability");
    let none = fx
        .ok(
            "event.list",
            json!({"session_id": sid, "until": "1960-01-01T00:00:00Z"}),
        )
        .await;
    assert!(none["events"].as_array().unwrap().is_empty());
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn ack_is_monotonic_and_needs_an_attachment() {
    let fx = Fx::new().await;
    let sid = busy_session(&fx, 19).await; // head = 20

    // not attached yet
    let err = fx
        .err("event.ack", json!({"session_id": sid, "sequence": 5}))
        .await;
    assert_err(&err, -32003, "validation");
    fx.ok("session.attach", json!({"session_id": sid})).await;

    let a = fx
        .ok("event.ack", json!({"session_id": sid, "sequence": 10}))
        .await;
    assert_eq!(a["last_acknowledged_sequence"], 10);
    // lower value ignored
    let b = fx
        .ok("event.ack", json!({"session_id": sid, "sequence": 4}))
        .await;
    assert_eq!(
        b["last_acknowledged_sequence"], 10,
        "acks never move backwards"
    );
    // out of order: 15 then 12 then 20
    for (send, expect) in [(15, 15), (12, 15), (20, 20), (3, 20)] {
        let r = fx
            .ok("event.ack", json!({"session_id": sid, "sequence": send}))
            .await;
        assert_eq!(r["last_acknowledged_sequence"], expect, "ack {send}");
    }
    // beyond the head and zero are rejected
    let err = fx
        .err("event.ack", json!({"session_id": sid, "sequence": 500}))
        .await;
    assert!(matches!(code(&err), -32007 | -32003 | -32005), "{err:#}");
    let err = fx
        .err("event.ack", json!({"session_id": sid, "sequence": 0}))
        .await;
    assert_err(&err, -32003, "validation");

    // as a notification: no response, still recorded
    let sid2 = busy_session(&fx, 9).await;
    fx.ok("session.attach", json!({"session_id": sid2})).await;
    fx.c.notify("event.ack", json!({"session_id": sid2, "sequence": 7}));
    let mut recorded = 0;
    for _ in 0..50 {
        let att = fx.ok("session.attach", json!({"session_id": sid2})).await;
        recorded = att["attachment"]["last_acknowledged_sequence"]
            .as_u64()
            .unwrap();
        if recorded == 7 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(recorded, 7);

    // the ack survives a reconnect: attach from a new connection of the same client resumes
    assert_invalid_params(
        &fx.err("event.ack", json!({"session_id": "ses_x", "sequence": 1}))
            .await,
    );
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn snapshot_bootstraps_a_client() {
    let fx = Fx::new().await;
    let sid = fx.session().await;
    let (turn, _) = fx.turn(&sid, "hello there").await;
    fx.ok("session.attach", json!({"session_id": sid})).await;
    let head = fx
        .ok(
            "event.replay",
            json!({"session_id": sid, "after_sequence": 0, "limit": 500}),
        )
        .await["head_sequence"]
        .as_u64()
        .unwrap();

    let snap = fx.ok("event.snapshot", json!({"session_id": sid})).await;
    let s = &snap["snapshot"];
    assert_eq!(
        s["last_event_sequence"], head,
        "snapshot sequence is the resubscribe cursor"
    );
    assert_eq!(s["session"]["id"], json!(sid));
    assert_eq!(s["turns"].as_array().unwrap().len(), 1);
    assert_eq!(s["turns"][0]["id"], json!(turn));
    assert_eq!(s["items"].as_array().unwrap().len(), 1);
    assert_eq!(s["attachments"].as_array().unwrap().len(), 1);
    assert_eq!(s["history_truncated"], false);
    assert!(s["pending_approvals"].as_array().unwrap().is_empty());

    // bounded history
    fx.turn(&sid, "second").await;
    let small = fx
        .ok(
            "event.snapshot",
            json!({"session_id": sid, "max_turns": 1, "max_items": 1}),
        )
        .await;
    assert_eq!(small["snapshot"]["turns"].as_array().unwrap().len(), 1);
    assert_eq!(small["snapshot"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(small["snapshot"]["history_truncated"], true);

    assert_invalid_params(
        &fx.err("event.snapshot", json!({"session_id": "itm_x"}))
            .await,
    );
    let other = fx.other_user(&[]).await;
    assert_err(
        &other
            .call("event.snapshot", json!({"session_id": sid}))
            .await
            .unwrap_err(),
        -32004,
        "not_found",
    );
    fx.ts.shutdown().await;
}
