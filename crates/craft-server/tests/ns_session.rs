//! `session.*` over real sockets.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
mod ns_support;

use common::code;
use ns_support::{Fx, assert_err, assert_invalid_params, ok_on};
use serde_json::{Value, json};

#[tokio::test]
async fn create_get_and_dto_shape() {
    let fx = Fx::new().await;
    let created = fx
        .ok(
            "session.create",
            json!({
                "project_id": fx.project, "workspace_id": fx.workspace, "title": "first",
                "description": "about", "tags": ["a", "b"], "execution_mode": "background",
                "configuration": {"model": "m-1", "reasoning_effort": "high", "max_tokens": 1000,
                                   "tool_permissions": {"allow": ["fs.read"], "deny": []}}
            }),
        )
        .await;
    let s = &created["session"];
    assert!(s["id"].as_str().unwrap().starts_with("ses_"));
    assert_eq!(s["title"], "first");
    assert_eq!(s["description"], "about");
    assert_eq!(s["status"], "created");
    assert_eq!(s["execution_mode"], "background");
    assert_eq!(s["tags"], json!(["a", "b"]));
    assert_eq!(s["configuration"]["model"], "m-1");
    assert_eq!(s["configuration"]["reasoning_effort"], "high");
    assert_eq!(s["configuration"]["max_tokens"], 1000);
    assert_eq!(
        s["configuration"]["tool_permissions"]["allow"],
        json!(["fs.read"])
    );
    assert!(s["revision"].as_u64().unwrap() >= 1);
    assert_eq!(s["project_id"], fx.project);
    assert!(
        s["last_event_sequence"].as_u64().unwrap() >= 1,
        "session.created is event 1"
    );
    let got = fx.ok("session.get", json!({"session_id": s["id"]})).await;
    assert_eq!(got["session"]["id"], s["id"]);

    // unsupported inputs are reported, never silently dropped
    for extra in [
        json!({"metadata": {"k": "v"}}),
        json!({"initial_instructions": "do it"}),
        json!({"parent_session_id": s["id"]}),
    ] {
        let mut p = json!({"project_id": fx.project, "workspace_id": fx.workspace});
        p.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert_err(
            &fx.err("session.create", p).await,
            -32009,
            "unsupported_capability",
        );
    }
    // validation
    let err = fx
        .err("session.create", json!({"project_id": fx.project, "workspace_id": fx.workspace, "configuration": {"temperature": 9.0}}))
        .await;
    assert_eq!(code(&err), -32003);
    assert_invalid_params(
        &fx.err("session.create", json!({"project_id": "ses_x"}))
            .await,
    );
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn get_errors_and_visibility() {
    let fx = Fx::new().await;
    let id = fx.session().await;
    assert_invalid_params(&fx.err("session.get", json!({"session_id": "trn_x"})).await);
    assert_invalid_params(&fx.err("session.get", json!({})).await);
    assert_err(
        &fx.err(
            "session.get",
            json!({"session_id": "ses_00000000-0000-7000-8000-000000000000"}),
        )
        .await,
        -32004,
        "not_found",
    );
    let other = fx.other_user(&[]).await;
    assert_err(
        &other
            .call("session.get", json!({"session_id": id}))
            .await
            .unwrap_err(),
        -32004,
        "not_found",
    );
    for m in [
        "session.update",
        "session.archive",
        "session.fork",
        "session.attach",
        "session.interrupt",
    ] {
        let err = other.call(m, json!({"session_id": id})).await.unwrap_err();
        assert!(matches!(code(&err), -32004 | -32003), "{m}: {err:#}");
    }
    let err = other
        .call("session.delete", json!({"session_id": id, "confirm": true}))
        .await
        .unwrap_err();
    assert_err(&err, -32004, "not_found");
    let list = ok_on(&other, "session.list", json!({})).await;
    assert!(list["items"].as_array().unwrap().is_empty());
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn list_filters_sort_and_pagination() {
    let fx = Fx::new().await;
    let mut ids = Vec::new();
    for t in ["alpha", "beta", "gamma", "delta", "epsilon"] {
        ids.push(fx.session_titled(t).await);
        fx.ts.harness.clock.advance(chrono::Duration::seconds(1));
    }
    fx.ok(
        "session.update",
        json!({"session_id": ids[1], "tags": ["urgent"]}),
    )
    .await;

    let all = fx.ok("session.list", json!({})).await;
    assert_eq!(all["items"].as_array().unwrap().len(), 5);
    // default sort: most recent activity first
    let titles: Vec<&str> = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles.first().copied(),
        Some("beta"),
        "the updated session is the most recent: {titles:?}"
    );

    // paginate with a small limit, collecting everything exactly once
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut p = json!({"limit": 2});
        if let Some(c) = &cursor {
            p["cursor"] = json!(c);
        }
        let page = fx.ok("session.list", p).await;
        for s in page["items"].as_array().unwrap() {
            seen.push(s["id"].as_str().unwrap().to_owned());
        }
        cursor = page["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    seen.sort();
    let mut want = ids.clone();
    want.sort();
    assert_eq!(seen, want, "pagination covers every session exactly once");

    // filters
    let tagged = fx
        .ok("session.list", json!({"filter": {"tags": ["urgent"]}}))
        .await;
    assert_eq!(tagged["items"].as_array().unwrap().len(), 1);
    let by_name = fx
        .ok(
            "session.list",
            json!({"sort": {"field": "name", "direction": "asc"}}),
        )
        .await;
    let names: Vec<&str> = by_name["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["title"].as_str().unwrap())
        .collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted);
    let none = fx
        .ok("session.list", json!({"filter": {"status": ["running"]}}))
        .await;
    assert!(none["items"].as_array().unwrap().is_empty());
    let roots = fx
        .ok("session.list", json!({"filter": {"roots_only": true}}))
        .await;
    assert_eq!(roots["items"].as_array().unwrap().len(), 5);
    let err = fx
        .err(
            "session.list",
            json!({"filter": {"status": ["no-such-status"]}}),
        )
        .await;
    assert!(matches!(code(&err), -32602 | -32003), "{err:#}");
    let err = fx.err("session.list", json!({"cursor": "bogus"})).await;
    assert!(matches!(code(&err), -32007 | -32003), "{err:#}");

    // archived sessions leave default listings
    fx.ok("session.archive", json!({"session_id": ids[0]}))
        .await;
    let visible = fx.ok("session.list", json!({})).await;
    assert_eq!(visible["items"].as_array().unwrap().len(), 4);
    let only = fx
        .ok("session.list", json!({"filter": {"archived": "only"}}))
        .await;
    assert_eq!(only["items"].as_array().unwrap().len(), 1);
    let incl = fx
        .ok("session.list", json!({"filter": {"archived": "include"}}))
        .await;
    assert_eq!(incl["items"].as_array().unwrap().len(), 5);
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn update_patch_semantics_and_expected_revision() {
    let fx = Fx::new().await;
    let id = fx
        .ok(
            "session.create",
            json!({"project_id": fx.project, "workspace_id": fx.workspace, "title": "t", "description": "d", "tags": ["x"]}),
        )
        .await["session"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // absent = unchanged
    let u = fx
        .ok("session.update", json!({"session_id": id, "title": "t2"}))
        .await;
    assert_eq!(u["session"]["title"], "t2");
    assert_eq!(u["session"]["description"], "d");
    assert_eq!(u["session"]["tags"], json!(["x"]));
    // null clears
    let u = fx
        .ok(
            "session.update",
            json!({"session_id": id, "description": null}),
        )
        .await;
    assert!(u["session"]["description"].is_null());
    assert_eq!(u["session"]["title"], "t2");
    // optimistic concurrency
    let rev = fx.revision(&id).await;
    let err = fx
        .err(
            "session.update",
            json!({"session_id": id, "title": "t3", "expected_revision": rev + 5}),
        )
        .await;
    assert_err(&err, -32005, "session_conflict");
    assert_eq!(err["data"]["details"]["current_revision"], rev);
    let u = fx
        .ok(
            "session.update",
            json!({"session_id": id, "title": "t3", "expected_revision": rev}),
        )
        .await;
    assert_eq!(u["session"]["title"], "t3");
    assert!(u["session"]["revision"].as_u64().unwrap() > rev);
    // stale revision now
    let err = fx
        .err(
            "session.update",
            json!({"session_id": id, "title": "t4", "expected_revision": rev}),
        )
        .await;
    assert_err(&err, -32005, "session_conflict");
    // unsupported metadata patch
    let err = fx
        .err(
            "session.update",
            json!({"session_id": id, "metadata": {"a": 1}}),
        )
        .await;
    assert_err(&err, -32009, "unsupported_capability");
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn archive_delete_fork_clone_mode_and_tree() {
    let fx = Fx::new().await;
    let id = fx.session_titled("src").await;

    let a = fx.ok("session.archive", json!({"session_id": id})).await;
    assert!(a["session"]["archived_at"].is_string());
    let u = fx.ok("session.unarchive", json!({"session_id": id})).await;
    assert!(u["session"]["archived_at"].is_null());
    // unarchiving an unarchived session converges (natural idempotency)
    let u = fx.ok("session.unarchive", json!({"session_id": id})).await;
    assert!(u["session"]["archived_at"].is_null());

    let m = fx
        .ok(
            "session.set_execution_mode",
            json!({"session_id": id, "execution_mode": "background"}),
        )
        .await;
    assert_eq!(m["session"]["execution_mode"], "background");
    let err = fx
        .err(
            "session.set_execution_mode",
            json!({"session_id": id, "execution_mode": "scheduled", "schedule": "0 * * * *"}),
        )
        .await;
    assert_err(&err, -32009, "unsupported_capability");

    let fork = fx
        .ok("session.fork", json!({"session_id": id, "title": "forked"}))
        .await;
    assert_eq!(fork["source_session_id"], id);
    assert_eq!(fork["session"]["title"], "forked");
    assert_ne!(fork["session"]["id"], json!(id));
    let err = fx
        .err(
            "session.fork",
            json!({"session_id": id, "new_worktree": true}),
        )
        .await;
    assert_err(&err, -32009, "unsupported_capability");
    let err = fx
        .err("session.fork", json!({"session_id": id, "fork_point": {"type": "turn", "turn_id": "trn_00000000-0000-7000-8000-000000000000"}}))
        .await;
    assert!(matches!(code(&err), -32005..=-32003), "{err:#}");

    let clone = fx
        .ok(
            "session.clone",
            json!({"session_id": id, "title": "cloned"}),
        )
        .await;
    assert_eq!(clone["session"]["title"], "cloned");
    let err = fx
        .err(
            "session.clone",
            json!({"session_id": id, "include_history": true}),
        )
        .await;
    assert_err(&err, -32009, "unsupported_capability");

    // tree: root and a delegated child
    let tree = fx.ok("session.tree", json!({"session_id": id})).await;
    assert_eq!(tree["root"]["session"]["id"], json!(id));
    assert!(
        tree["root"]["children"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    use craft_application::services::SpawnChild;
    use craft_domain::ids::SessionId as Sid;
    use craft_domain::names::AgentId;
    let parent: Sid = id.parse().unwrap();
    // The orchestration service creates the child; the tree must show it.
    let spawned = fx
        .ts
        .services
        .orchestration
        .spawn_child(
            &fx.ts.harness.owner,
            &parent,
            SpawnChild::new(AgentId::new("coder").unwrap(), "write tests"),
        )
        .await;
    if let Ok(child) = spawned {
        let tree = fx.ok("session.tree", json!({"session_id": id})).await;
        let kids = tree["root"]["children"].as_array().unwrap();
        assert_eq!(kids.len(), 1);
        assert_eq!(
            kids[0]["session"]["id"],
            json!(child.child.value.id.to_string())
        );
        assert!(kids[0]["delegation"]["task_description"].is_string());
        let limited = fx
            .ok("session.tree", json!({"session_id": id, "max_depth": 0}))
            .await;
        assert!(
            limited["root"]["children"]
                .as_array()
                .is_none_or(Vec::is_empty)
        );
    }

    // delete
    let err = fx
        .err(
            "session.delete",
            json!({"session_id": id, "confirm": false}),
        )
        .await;
    assert_err(&err, -32003, "validation");
    let del = fx
        .ok(
            "session.delete",
            json!({"session_id": clone["session"]["id"], "confirm": true}),
        )
        .await;
    assert_eq!(del["deleted"], true);
    // a deleted session is indistinguishable from one the caller cannot see
    let again = fx
        .err(
            "session.delete",
            json!({"session_id": clone["session"]["id"], "confirm": true}),
        )
        .await;
    assert_err(&again, -32004, "not_found");
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn attach_detach_resume_interrupt_cancel_terminate() {
    let fx = Fx::new().await;
    let id = fx.session().await;

    let att = fx.ok("session.attach", json!({"session_id": id})).await;
    assert!(
        att["attachment"]["id"]
            .as_str()
            .unwrap()
            .starts_with("att_")
    );
    assert_eq!(att["attachment"]["access_level"], "owner");
    assert!(att["head_sequence"].as_u64().unwrap() >= 1);
    assert_eq!(att["session"]["attached_clients"], 1);
    // attaching twice reuses the attachment
    let again = fx.ok("session.attach", json!({"session_id": id})).await;
    assert_eq!(again["attachment"]["id"], att["attachment"]["id"]);

    // presence shows the attachment
    let list = fx.ok("client.list", json!({"session_id": id})).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);

    let det = fx.ok("session.detach", json!({"session_id": id})).await;
    assert_eq!(det["detached"], true);
    let det = fx.ok("session.detach", json!({"session_id": id})).await;
    assert_eq!(det["detached"], false, "detach is idempotent");
    // detach never stops the session
    let s = fx.ok("session.get", json!({"session_id": id})).await;
    assert_eq!(s["session"]["status"], "created");
    assert_eq!(s["session"]["attached_clients"], 0);

    // lifecycle controls on an idle session
    let int = fx
        .ok(
            "session.interrupt",
            json!({"session_id": id, "reason": "stop"}),
        )
        .await;
    assert!(int["interrupted_turn_id"].is_null());
    let resumed = fx.c.call("session.resume", json!({"session_id": id})).await;
    match resumed {
        Ok(v) => ns_support::conform("session.resume", &v),
        Err(e) => assert!(matches!(code(&e), -32003 | -32005), "{e:#}"),
    }
    let term = fx
        .ok(
            "session.terminate",
            json!({"session_id": id, "force": true}),
        )
        .await;
    assert!(term["runtime"].is_null());
    let can = fx.ok("session.cancel", json!({"session_id": id})).await;
    assert!(can["cancelled_turn_ids"].as_array().unwrap().is_empty());
    // a cancelled session cannot be resumed
    let err = fx.err("session.resume", json!({"session_id": id})).await;
    assert_err(&err, -32005, "session_conflict");

    // with a queued turn, cancel reports it
    let id2 = fx.session().await;
    let (turn, _) = fx.turn(&id2, "hello").await;
    let can = fx
        .ok("session.cancel", json!({"session_id": id2, "reason": "no"}))
        .await;
    assert_eq!(can["cancelled_turn_ids"], json!([turn]));
    let t = fx.ok("turn.get", json!({"turn_id": turn})).await;
    assert_eq!(t["turn"]["status"], "cancelled");
    // selective cancel validates the turn belongs to the session
    let err = fx
        .err(
            "session.cancel",
            json!({"session_id": id, "turn_ids": [turn]}),
        )
        .await;
    assert_err(&err, -32004, "not_found");

    // client without hello cannot attach
    let raw = common::Conn::unix(fx.ts.handle.unix_path().unwrap())
        .await
        .unwrap();
    raw.call(
        "auth.authenticate",
        json!({"credentials": {"type": "local_owner"}}),
    )
    .await
    .unwrap();
    let err = raw
        .call("session.attach", json!({"session_id": id}))
        .await
        .unwrap_err();
    assert_err(&err, -32003, "validation");
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn attachment_access_level_caps_the_client() {
    let fx = Fx::new().await;
    let id = fx.session().await;
    // An owner who attaches a client as observer cannot mutate through it.
    let observer = fx.ts.unix_client(&[]).await;
    let att = ok_on(
        &observer,
        "session.attach",
        json!({"session_id": id, "access_level": "observer"}),
    )
    .await;
    assert_eq!(att["attachment"]["access_level"], "observer");
    ok_on(&observer, "session.get", json!({"session_id": id})).await;
    ok_on(&observer, "session.tree", json!({"session_id": id})).await;
    for (m, p) in [
        ("session.update", json!({"session_id": id, "title": "no"})),
        ("session.archive", json!({"session_id": id})),
        ("session.interrupt", json!({"session_id": id})),
        (
            "session.set_execution_mode",
            json!({"session_id": id, "execution_mode": "background"}),
        ),
        (
            "turn.start",
            json!({"session_id": id, "input": {"text": "x"}}),
        ),
    ] {
        let err = observer.call(m, p).await.unwrap_err();
        assert_err(&err, -32002, "authorization");
    }
    let err = observer
        .call("session.delete", json!({"session_id": id, "confirm": true}))
        .await
        .unwrap_err();
    assert_err(&err, -32002, "authorization");
    // the uncapped owner connection is unaffected
    fx.ok(
        "session.update",
        json!({"session_id": id, "title": "owner"}),
    )
    .await;
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn create_is_idempotent_with_a_key() {
    let fx = Fx::new().await;
    let params = json!({"project_id": fx.project, "workspace_id": fx.workspace, "title": "keyed"});
    let a =
        fx.c.call_meta(
            "session.create",
            params.clone(),
            json!({"idempotency_key": "k-1", "correlation_id": "cor-1"}),
        )
        .await;
    let b =
        fx.c.call_meta(
            "session.create",
            params.clone(),
            json!({"idempotency_key": "k-1"}),
        )
        .await;
    assert_eq!(a["result"]["session"]["id"], b["result"]["session"]["id"]);
    assert_eq!(b["meta"]["idempotent_replay"], true);
    assert!(
        a["meta"]["idempotent_replay"].is_null()
            || a["meta"]["idempotent_replay"] == Value::Bool(false)
    );
    assert_eq!(a["meta"]["correlation_id"], "cor-1");
    let mut other = params;
    other["title"] = json!("different");
    let c =
        fx.c.call_meta("session.create", other, json!({"idempotency_key": "k-1"}))
            .await;
    assert_eq!(code(&c["error"]), -32006);
    let list = fx.ok("session.list", json!({})).await;
    assert_eq!(
        list["items"].as_array().unwrap().len(),
        1,
        "only one session was created"
    );
    fx.ts.shutdown().await;
}
