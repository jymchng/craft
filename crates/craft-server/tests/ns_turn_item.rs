//! `turn.*` and `item.*` over real sockets.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
mod ns_support;

use common::code;
use futures::future::join_all;
use ns_support::{Fx, assert_err, assert_invalid_params, conform};
use serde_json::{Value, json};

#[tokio::test]
async fn start_get_list_and_item_shapes() {
    let fx = Fx::new().await;
    let sid = fx.session().await;
    let (turn, started) = fx.turn(&sid, "Please fix the flaky test").await;
    assert!(turn.starts_with("trn_"));
    assert_eq!(started["turn"]["session_id"], sid);
    assert_eq!(started["turn"]["sequence"], 1);
    assert_eq!(started["input_item"]["kind"], "user_message");
    assert_eq!(
        started["input_item"]["payload"]["text"],
        "Please fix the flaky test"
    );
    assert_eq!(
        started["turn"]["input_message_id"],
        started["input_item"]["id"]
    );
    assert_eq!(started["turn"]["token_usage"]["input_tokens"], 0);

    let got = fx.ok("turn.get", json!({"turn_id": turn})).await;
    assert_eq!(got["turn"]["id"], json!(turn));
    let list = fx.ok("turn.list", json!({"session_id": sid})).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);

    // item.get / item.list
    let item_id = started["input_item"]["id"].as_str().unwrap();
    let item = fx.ok("item.get", json!({"item_id": item_id})).await;
    assert_eq!(item["item"]["payload"]["text"], "Please fix the flaky test");
    let items = fx.ok("item.list", json!({"session_id": sid})).await;
    assert_eq!(items["items"].as_array().unwrap().len(), 1);
    let by_turn = fx
        .ok("item.list", json!({"session_id": sid, "turn_id": turn}))
        .await;
    assert_eq!(by_turn["items"].as_array().unwrap().len(), 1);
    let none = fx
        .ok(
            "item.list",
            json!({"session_id": sid, "kinds": ["assistant_message"]}),
        )
        .await;
    assert!(none["items"].as_array().unwrap().is_empty());
    let some = fx
        .ok(
            "item.list",
            json!({"session_id": sid, "kinds": ["user_message"]}),
        )
        .await;
    assert_eq!(some["items"].as_array().unwrap().len(), 1);

    // errors
    assert_invalid_params(&fx.err("item.get", json!({"item_id": "trn_x"})).await);
    assert_err(
        &fx.err(
            "item.get",
            json!({"item_id": "itm_00000000-0000-7000-8000-000000000000"}),
        )
        .await,
        -32004,
        "not_found",
    );
    assert_err(
        &fx.err(
            "turn.get",
            json!({"turn_id": "trn_00000000-0000-7000-8000-000000000000"}),
        )
        .await,
        -32004,
        "not_found",
    );
    assert_invalid_params(&fx.err("turn.get", json!({"turn_id": "ses_x"})).await);
    assert_invalid_params(&fx.err("turn.start", json!({"session_id": "ses_x"})).await);
    let err = fx
        .err(
            "turn.start",
            json!({"session_id": sid, "input": {"text": ""}}),
        )
        .await;
    assert_eq!(code(&err), -32003, "{err:#}");
    let err = fx
        .err("turn.start", json!({"session_id": sid, "input": {"text": "x", "artifact_ids": ["art_1"]}, "queue_if_busy": true}))
        .await;
    assert_err(&err, -32009, "unsupported_capability");
    let err = fx
        .err(
            "item.list",
            json!({"session_id": sid, "cursor": "nonsense"}),
        )
        .await;
    assert_eq!(code(&err), -32007, "{err:#}");

    // other users see nothing
    let other = fx.other_user(&[]).await;
    for (m, p) in [
        ("turn.get", json!({"turn_id": turn})),
        ("item.get", json!({"item_id": item_id})),
        ("turn.list", json!({"session_id": sid})),
        ("item.list", json!({"session_id": sid})),
    ] {
        let err = other.call(m, p).await.unwrap_err();
        assert_err(&err, -32004, "not_found");
    }
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn busy_session_conflicts_unless_queueing() {
    let fx = Fx::new().await;
    let sid = fx.session().await;
    let first = fx
        .ok(
            "turn.start",
            json!({"session_id": sid, "input": {"text": "one"}}),
        )
        .await;
    let err = fx
        .err(
            "turn.start",
            json!({"session_id": sid, "input": {"text": "two"}}),
        )
        .await;
    assert_err(&err, -32005, "session_conflict");
    let queued = fx
        .ok(
            "turn.start",
            json!({"session_id": sid, "input": {"text": "two"}, "queue_if_busy": true}),
        )
        .await;
    assert_ne!(queued["turn"]["id"], first["turn"]["id"]);
    assert_eq!(queued["turn"]["sequence"], 2);

    // list: pagination, status filter, order
    let page = fx
        .ok("turn.list", json!({"session_id": sid, "limit": 1}))
        .await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert!(page["next_cursor"].is_string());
    let rest = fx
        .ok(
            "turn.list",
            json!({"session_id": sid, "limit": 1, "cursor": page["next_cursor"]}),
        )
        .await;
    assert_eq!(rest["items"][0]["sequence"], 2);
    let queued_only = fx
        .ok(
            "turn.list",
            json!({"session_id": sid, "status": ["queued"]}),
        )
        .await;
    for t in queued_only["items"].as_array().unwrap() {
        assert_eq!(t["status"], "queued");
    }
    let err = fx
        .err("turn.list", json!({"session_id": sid, "order": "desc"}))
        .await;
    assert_err(&err, -32009, "unsupported_capability");
    let err = fx
        .err(
            "turn.list",
            json!({"session_id": sid, "cursor": "zzz", "status": ["queued"]}),
        )
        .await;
    assert_eq!(code(&err), -32007, "{err:#}");

    // cancel one turn; interrupt of a non-executing turn is a successful no-op
    let t2 = queued["turn"]["id"].as_str().unwrap();
    let cancelled = fx
        .ok(
            "turn.cancel",
            json!({"turn_id": t2, "reason": "changed my mind"}),
        )
        .await;
    assert_eq!(cancelled["turn"]["status"], "cancelled");
    let again = fx.ok("turn.cancel", json!({"turn_id": t2})).await;
    assert_eq!(again["turn"]["status"], "cancelled", "cancel is idempotent");
    let t1 = first["turn"]["id"].as_str().unwrap();
    let int = fx.ok("turn.interrupt", json!({"turn_id": t1})).await;
    assert_eq!(int["turn"]["id"], json!(t1));

    // steering needs the active turn
    let steer =
        fx.c.call(
            "turn.steer",
            json!({"turn_id": t1, "text": "also run clippy"}),
        )
        .await;
    match steer {
        Ok(v) => {
            conform("turn.steer", &v);
            assert_eq!(v["item"]["payload"]["text"], "also run clippy");
        }
        Err(e) => assert!(matches!(code(&e), -32005 | -32003), "{e:#}"),
    }
    let err = fx
        .err("turn.steer", json!({"turn_id": t2, "text": "x"}))
        .await;
    assert!(
        matches!(code(&err), -32005 | -32003),
        "not the active turn: {err:#}"
    );
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn turn_start_is_idempotent_by_key() {
    let fx = Fx::new().await;
    let sid = fx.session().await;
    let params = json!({"session_id": sid, "input": {"text": "run the tests"}});
    let a =
        fx.c.call_meta(
            "turn.start",
            params.clone(),
            json!({"idempotency_key": "idem-9f2c"}),
        )
        .await;
    let b =
        fx.c.call_meta(
            "turn.start",
            params.clone(),
            json!({"idempotency_key": "idem-9f2c"}),
        )
        .await;
    assert!(a["error"].is_null() && b["error"].is_null(), "{a:#} {b:#}");
    assert_eq!(a["result"]["turn"]["id"], b["result"]["turn"]["id"]);
    assert_eq!(b["meta"]["idempotent_replay"], true);
    conform("turn.start", &b["result"]);
    // same key, different input
    let c =
        fx.c.call_meta(
            "turn.start",
            json!({"session_id": sid, "input": {"text": "something else"}}),
            json!({"idempotency_key": "idem-9f2c"}),
        )
        .await;
    assert_eq!(code(&c["error"]), -32006, "{c:#}");
    let turns = fx.ok("turn.list", json!({"session_id": sid})).await;
    assert_eq!(turns["items"].as_array().unwrap().len(), 1);
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn thirty_two_concurrent_duplicates_run_exactly_once() {
    let fx = Fx::new().await;
    let sid = fx.session().await;
    let params = json!({"session_id": sid, "input": {"text": "only once"}});
    let calls = (0..32).map(|_| {
        fx.c.call_meta(
            "turn.start",
            params.clone(),
            json!({"idempotency_key": "burst-1"}),
        )
    });
    let results: Vec<Value> = join_all(calls).await;
    let mut ids = std::collections::BTreeSet::new();
    let mut replays = 0;
    for r in &results {
        assert!(r["error"].is_null(), "{r:#}");
        ids.insert(r["result"]["turn"]["id"].as_str().unwrap().to_owned());
        if r["meta"]["idempotent_replay"] == true {
            replays += 1;
        }
    }
    assert_eq!(ids.len(), 1, "one turn for 32 duplicates");
    assert_eq!(replays, 31, "exactly one execution, 31 replays");
    let turns = fx.ok("turn.list", json!({"session_id": sid})).await;
    assert_eq!(turns["items"].as_array().unwrap().len(), 1);
    let items = fx.ok("item.list", json!({"session_id": sid})).await;
    assert_eq!(
        items["items"].as_array().unwrap().len(),
        1,
        "one input item"
    );
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn concurrent_distinct_submissions_are_serialized() {
    let fx = Fx::new().await;
    let sid = fx.session().await;
    let calls = (0..6).map(|i| {
        fx.c.call(
            "turn.start",
            json!({"session_id": sid, "input": {"text": format!("msg {i}")}, "queue_if_busy": true}),
        )
    });
    let results = join_all(calls).await;
    let mut ordinals: Vec<u64> = results
        .iter()
        .map(|r| r.as_ref().unwrap()["turn"]["sequence"].as_u64().unwrap())
        .collect();
    ordinals.sort_unstable();
    assert_eq!(
        ordinals,
        vec![1, 2, 3, 4, 5, 6],
        "gap-free ordinals under concurrency"
    );
    fx.ts.shutdown().await;
}
