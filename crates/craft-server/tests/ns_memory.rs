//! `memory.*` over real sockets (WP12 T3): result shapes, the access matrix,
//! idempotent saves, conflicts, history, the change feed with resync, the
//! export/import layout and the metadata-only session events.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
mod ns_support;

use common::Options;
use ns_support::{Fx, assert_err, assert_invalid_params, ok_on};
use serde_json::{Value, json};

async fn fx() -> Fx {
    Fx::with(Options {
        memory: true,
        ..Options::default()
    })
    .await
}

fn keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    k.sort();
    k
}

#[tokio::test]
async fn lifecycle_shapes_and_history() {
    let fx = fx().await;
    let ctx = json!({"project_id": fx.project});
    let saved = fx
        .ok(
            "memory.save",
            json!({"project_id": fx.project, "name": "build-command", "type": "project",
                   "description": "Canary build command",
                   "body": "Run `make probe-7731` from `scripts/build.sh`; see [[deploy]].",
                   "links": [{"to": "old-build", "relation": "supersedes"}]}),
        )
        .await;
    let m = &saved["memory"];
    // Golden shape of an entry.
    assert_eq!(
        keys(m),
        [
            "body",
            "change_seq",
            "claims",
            "created_at",
            "description",
            "links",
            "memory_id",
            "modified_at",
            "name",
            "origin",
            "revision",
            "scope",
            "status",
            "type"
        ]
    );
    let id = m["memory_id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("mem_"));
    assert_eq!(m["scope"], json!({"kind": "project", "id": fx.project}));
    assert_eq!(m["origin"], json!({"actor": "user"}));
    assert_eq!(m["status"], "active");
    assert_eq!(m["revision"], 1);
    assert_eq!(
        m["links"],
        json!([
            {"to": "deploy", "relation": "related", "source": "body"},
            {"to": "old-build", "relation": "supersedes", "source": "explicit"}
        ])
    );
    assert_eq!(m["claims"][0]["value"], "scripts/build.sh");

    // List (no bodies) and get by name.
    let list = fx.ok("memory.list", ctx.clone()).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    assert!(list["items"][0].get("body").is_none());
    let got = fx
        .ok(
            "memory.get",
            json!({"project_id": fx.project, "name": "build-command"}),
        )
        .await;
    assert_eq!(got["memory"]["memory_id"], json!(id));

    // Update by str_replace; a stale precondition is a revision conflict.
    let upd = fx
        .ok(
            "memory.update",
            json!({"project_id": fx.project, "memory_id": id, "expected_revision": 1,
                   "str_replace": {"old": "probe-7731", "new": "probe-7732"}}),
        )
        .await;
    assert_eq!(upd["memory"]["revision"], 2);
    let err = fx
        .err(
            "memory.update",
            json!({"project_id": fx.project, "memory_id": id, "expected_revision": 1,
                   "body": "x"}),
        )
        .await;
    assert_err(&err, -32005, "session_conflict");
    assert_eq!(err["data"]["details"]["reason"], "revision_conflict");
    assert_eq!(err["data"]["details"]["current_revision"], 2);
    // Two body edits at once are refused.
    let err = fx
        .err(
            "memory.update",
            json!({"project_id": fx.project, "memory_id": id, "body": "a",
                   "insert": {"line": 0, "text": "b"}}),
        )
        .await;
    assert_err(&err, -32003, "validation");

    // Link, delete, restore, history.
    let linked = fx
        .ok(
            "memory.link",
            json!({"project_id": fx.project, "memory_id": id, "to": "deploy",
                   "relation": "contradicts"}),
        )
        .await;
    assert_eq!(linked["memory"]["revision"], 3);
    let deleted = fx
        .ok(
            "memory.delete",
            json!({"project_id": fx.project, "name": "build-command", "reason": "stale"}),
        )
        .await;
    assert_eq!(deleted["memory"]["status"], "deleted");
    assert!(
        fx.ok("memory.list", ctx.clone()).await["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let tombstones = fx
        .ok(
            "memory.list",
            json!({"project_id": fx.project, "status": "deleted"}),
        )
        .await;
    assert_eq!(tombstones["items"].as_array().unwrap().len(), 1);
    let restored = fx
        .ok(
            "memory.restore",
            json!({"project_id": fx.project, "memory_id": id, "from_revision": 1}),
        )
        .await;
    assert_eq!(restored["memory"]["revision"], 5);
    assert!(
        restored["memory"]["body"]
            .as_str()
            .unwrap()
            .contains("probe-7731")
    );
    let revs = fx
        .ok(
            "memory.revisions",
            json!({"project_id": fx.project, "memory_id": id}),
        )
        .await;
    let changes: Vec<&str> = revs["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["change"].as_str().unwrap())
        .collect();
    assert_eq!(
        changes,
        ["created", "updated", "updated", "deleted", "restored"]
    );
    assert_eq!(revs["items"][3]["reason"], "stale");
    assert!(revs["items"][0].get("body").is_none());
    let old = fx
        .ok(
            "memory.get",
            json!({"project_id": fx.project, "memory_id": id, "revision": 2}),
        )
        .await;
    assert!(
        old["memory"]["body"]
            .as_str()
            .unwrap()
            .contains("probe-7732")
    );

    // Bad input.
    let err = fx
        .err(
            "memory.get",
            json!({"project_id": fx.project, "memory_id": "ses_nope"}),
        )
        .await;
    assert_invalid_params(&err);
    let err = fx
        .err("memory.get", json!({"project_id": fx.project}))
        .await;
    assert_err(&err, -32003, "validation");
    let err = fx
        .err(
            "memory.save",
            json!({"name": "Not A Slug", "type": "user", "description": "d", "body": "b"}),
        )
        .await;
    assert_err(&err, -32003, "validation");
}

#[tokio::test]
async fn saves_are_keyed_and_duplicates_name_near_duplicates() {
    let fx = fx().await;
    let params = json!({"project_id": fx.project, "name": "deploy", "type": "project",
                        "description": "Deploy steps for staging", "body": "Use the runbook."});
    let meta = json!({"idempotency_key": "save-deploy-1"});
    let first =
        fx.c.call_meta("memory.save", params.clone(), meta.clone())
            .await;
    let again = fx.c.call_meta("memory.save", params.clone(), meta).await;
    assert_eq!(first["result"], again["result"]);
    assert_eq!(again["meta"]["idempotent_replay"], true);
    // Without the key, the same save is a name clash with near-duplicates.
    let err = fx.err("memory.save", params).await;
    assert_err(&err, -32005, "session_conflict");
    let details = &err["data"]["details"];
    assert_eq!(details["reason"], "already_exists");
    assert_eq!(details["near_duplicates"][0]["name"], "deploy");
    assert!(details["near_duplicates"][0].get("body").is_none());
}

#[tokio::test]
async fn access_is_checked_per_scope() {
    let fx = fx().await;
    let session = fx.session().await;
    fx.ok(
        "memory.save",
        json!({"session_id": session, "name": "plan", "type": "project",
               "description": "The plan", "body": "Ship it."}),
    )
    .await;
    fx.ok(
        "memory.save",
        json!({"name": "role", "type": "user", "description": "Role", "body": "Engineer."}),
    )
    .await;
    // The owner sees user + project memories through the session.
    let all = fx.ok("memory.list", json!({"session_id": session})).await;
    assert_eq!(all["items"].as_array().unwrap().len(), 2);
    let only_user = fx
        .ok(
            "memory.list",
            json!({"session_id": session, "scopes": ["user"]}),
        )
        .await;
    assert_eq!(only_user["items"].as_array().unwrap().len(), 1);

    // Another user sees none of it, and learns nothing about existence.
    let other = fx.other_user(&[]).await;
    let mine = ok_on(&other, "memory.list", json!({})).await;
    assert!(mine["items"].as_array().unwrap().is_empty());
    let err = other
        .call("memory.list", json!({"project_id": fx.project}))
        .await
        .unwrap_err();
    assert_err(&err, -32004, "not_found");
    let err = other
        .call("memory.list", json!({"session_id": session}))
        .await
        .unwrap_err();
    assert_err(&err, -32004, "not_found");
    let err = other
        .call(
            "memory.save",
            json!({"project_id": fx.project, "name": "x", "type": "project",
                   "description": "x", "body": "x"}),
        )
        .await
        .unwrap_err();
    assert_err(&err, -32004, "not_found");
    let err = other
        .call(
            "memory.changes",
            json!({"project_id": fx.project, "since": 0}),
        )
        .await
        .unwrap_err();
    assert_err(&err, -32004, "not_found");
    // Its own feed has none of the owner's changes.
    let feed = ok_on(&other, "memory.changes", json!({"since": 0})).await;
    assert!(feed["changes"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn session_writes_are_metadata_only_session_events() {
    let fx = fx().await;
    let session = fx.session().await;
    let body = "The canary build command is make probe-7731.";
    fx.ok(
        "memory.save",
        json!({"session_id": session, "name": "canary", "type": "project",
               "description": "Canary build hook", "body": body}),
    )
    .await;
    let replay = fx
        .ok(
            "event.replay",
            json!({"session_id": session, "after_sequence": 0, "limit": 500}),
        )
        .await;
    let events: Vec<&Value> = replay["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event_type"] == "memory.saved")
        .collect();
    assert_eq!(events.len(), 1);
    let p = &events[0]["payload"];
    assert_eq!(p["name"], "canary");
    assert_eq!(p["revision"], 1);
    assert_eq!(p["actor"], "user");
    assert!(p["change_seq"].as_u64().unwrap() >= 1);
    let text = events[0].to_string();
    assert!(!text.contains("probe-7731"), "no body on the wire: {text}");
    assert!(
        !text.contains("Canary build hook"),
        "no description: {text}"
    );
}

#[tokio::test]
async fn change_feed_resumes_without_gaps_and_names_resync_from() {
    let fx = fx().await;
    let ctx = |since: u64| json!({"project_id": fx.project, "since": since, "limit": 2});
    let start = fx.ok("memory.changes", ctx(0)).await;
    let cursor = start["next_since"].as_u64().unwrap();
    // A second client writes while the first is "disconnected".
    let other_conn = fx.ts.unix_client(&["streaming"]).await;
    for name in ["a", "b", "c"] {
        ok_on(
            &other_conn,
            "memory.save",
            json!({"project_id": fx.project, "name": name, "type": "project",
                   "description": name, "body": name}),
        )
        .await;
    }
    let p1 = fx.ok("memory.changes", ctx(cursor)).await;
    assert_eq!(p1["has_more"], true);
    let p2 = fx
        .ok("memory.changes", ctx(p1["next_since"].as_u64().unwrap()))
        .await;
    let names: Vec<String> = p1["changes"]
        .as_array()
        .unwrap()
        .iter()
        .chain(p2["changes"].as_array().unwrap())
        .map(|c| c["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["a", "b", "c"]);
    assert_eq!(p1["changes"][0]["kind"], "created");
    // A forged cursor is answered with resync_from.
    let head = p2["head"].as_u64().unwrap();
    let err = fx.err("memory.changes", ctx(head + 100)).await;
    assert_err(&err, -32007, "cursor_invalid");
    assert_eq!(err["data"]["details"]["resync_from"], head);
    assert_eq!(err["data"]["details"]["feed"], "memory");
}

#[tokio::test]
async fn export_and_import_round_trip() {
    let fx = fx().await;
    fx.ok(
        "memory.save",
        json!({"project_id": fx.project, "name": "probe-command", "type": "project",
               "description": "Canary build command", "body": "Run `make probe-7731`."}),
    )
    .await;
    let exported = fx
        .ok("memory.export", json!({"project_id": fx.project}))
        .await;
    let files = exported["files"].as_array().unwrap();
    assert_eq!(files[0]["path"], "MEMORY.md");
    assert_eq!(files[1]["path"], "probe-command.md");
    assert!(
        files[1]["content"]
            .as_str()
            .unwrap()
            .starts_with("---\nname: probe-command\n")
    );
    // Into the user scope of the same user.
    let imported = fx
        .ok("memory.import", json!({"files": files, "scope": "user"}))
        .await;
    assert_eq!(imported["created"], 1);
    assert_eq!(imported["skipped"], 1);
    assert_eq!(imported["items"][1]["outcome"], "created");
    let mine = fx.ok("memory.export", json!({"scope": "user"})).await;
    let strip = |v: &Value| -> String {
        v.as_str()
            .unwrap()
            .lines()
            .filter(|l| !l.contains("modified:") && !l.contains("originSessionId"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(
        strip(&mine["files"][1]["content"]),
        strip(&files[1]["content"])
    );
    // A file name with a directory is refused per file.
    let bad = fx
        .ok(
            "memory.import",
            json!({"files": [{"path": "../x.md", "content": "---\n---\n"}]}),
        )
        .await;
    assert_eq!(bad["failed"], 1);
}

#[tokio::test]
async fn without_a_memory_store_the_methods_are_unsupported() {
    let fx = Fx::new().await;
    let err = fx.err("memory.list", json!({})).await;
    assert_err(&err, -32009, "unsupported_capability");
}
