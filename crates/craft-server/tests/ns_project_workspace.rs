//! `project.*` and `workspace.*` over real sockets.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
mod ns_support;

use ns_support::{Fx, assert_err, assert_invalid_params, ok_on};
use serde_json::json;

#[tokio::test]
async fn project_lifecycle_with_patch_semantics() {
    let fx = Fx::new().await;
    let created = fx
        .ok(
            "project.create",
            json!({"name": "demo2", "description": "first", "repository_url": "https://example.invalid/r.git", "default_branch": "main"}),
        )
        .await;
    let p = &created["project"];
    let id = p["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("prj_"));
    assert_eq!(p["description"], "first");
    assert_eq!(p["default_branch"], "main");
    assert!(p["owner_id"].as_str().unwrap().starts_with("usr_"));

    // get
    let got = fx.ok("project.get", json!({"project_id": id})).await;
    assert_eq!(got["project"]["name"], "demo2");

    // patch: absent = unchanged
    let upd = fx
        .ok(
            "project.update",
            json!({"project_id": id, "name": "renamed"}),
        )
        .await;
    assert_eq!(upd["project"]["name"], "renamed");
    assert_eq!(
        upd["project"]["description"], "first",
        "absent field is unchanged"
    );
    assert_eq!(upd["project"]["default_branch"], "main");
    // patch: null clears a nullable field the service can clear
    let upd = fx
        .ok(
            "project.update",
            json!({"project_id": id, "description": null}),
        )
        .await;
    assert!(upd["project"]["description"].is_null());
    assert_eq!(upd["project"]["name"], "renamed");
    // clearing what the service cannot clear is reported, not silently ignored
    let err = fx
        .err(
            "project.update",
            json!({"project_id": id, "default_branch": null}),
        )
        .await;
    assert_err(&err, -32009, "unsupported_capability");

    // expected_revision
    fx.ts.harness.clock.advance(chrono::Duration::seconds(5));
    let current = fx.ok("project.get", json!({"project_id": id})).await["project"]["revision"]
        .as_u64()
        .unwrap();
    let err = fx
        .err(
            "project.update",
            json!({"project_id": id, "name": "x", "expected_revision": current + 7}),
        )
        .await;
    assert_err(&err, -32005, "session_conflict");
    assert_eq!(err["data"]["details"]["current_revision"], current);
    let ok = fx
        .ok(
            "project.update",
            json!({"project_id": id, "name": "guarded", "expected_revision": current}),
        )
        .await;
    assert_eq!(ok["project"]["name"], "guarded");
    assert!(ok["project"]["revision"].as_u64().unwrap() >= current);

    // delete needs confirm
    let err = fx
        .err(
            "project.delete",
            json!({"project_id": id, "confirm": false}),
        )
        .await;
    assert_err(&err, -32003, "validation");
    let del = fx
        .ok("project.delete", json!({"project_id": id, "confirm": true}))
        .await;
    assert_eq!(del["deleted"], true);
    let again = fx
        .ok("project.delete", json!({"project_id": id, "confirm": true}))
        .await;
    assert_eq!(again["deleted"], false, "delete is idempotent");
    let err = fx.err("project.get", json!({"project_id": id})).await;
    assert_err(&err, -32004, "not_found");
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn project_list_paginates_and_rejects_bad_cursors() {
    let fx = Fx::new().await;
    for i in 0..4 {
        fx.ok("project.create", json!({"name": format!("p{i}")}))
            .await;
    }
    // 4 new + the seeded one
    let first = fx.ok("project.list", json!({"limit": 2})).await;
    assert_eq!(first["items"].as_array().unwrap().len(), 2);
    let mut seen = first["items"].as_array().unwrap().len();
    let mut cursor = first["next_cursor"].as_str().map(str::to_owned);
    assert!(cursor.is_some());
    while let Some(c) = cursor {
        let page = fx
            .ok("project.list", json!({"limit": 2, "cursor": c}))
            .await;
        seen += page["items"].as_array().unwrap().len();
        cursor = page["next_cursor"].as_str().map(str::to_owned);
    }
    assert_eq!(seen, 5);
    let err = fx.err("project.list", json!({"cursor": "garbage!!"})).await;
    assert!(
        matches!(err["code"].as_i64(), Some(-32007 | -32003 | -32004)),
        "bad cursor is a protocol error, got {err:#}"
    );
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn project_errors_and_visibility() {
    let fx = Fx::new().await;
    assert_invalid_params(
        &fx.err("project.get", json!({"project_id": "ses_wrongkind"}))
            .await,
    );
    assert_invalid_params(&fx.err("project.get", json!({})).await);
    assert_err(
        &fx.err(
            "project.get",
            json!({"project_id": "prj_00000000-0000-7000-8000-000000000000"}),
        )
        .await,
        -32004,
        "not_found",
    );
    // invalid input
    let err = fx.err("project.create", json!({"name": ""})).await;
    assert_eq!(err["data"]["kind"], "validation");
    let err = fx
        .err(
            "project.create",
            json!({"name": "x", "configuration": {"a": 1}}),
        )
        .await;
    assert_err(&err, -32009, "unsupported_capability");
    // another user cannot see the owner's project and gets no hint it exists
    let other = fx.other_user(&[]).await;
    let err = other
        .call("project.get", json!({"project_id": fx.project}))
        .await
        .unwrap_err();
    assert_err(&err, -32004, "not_found");
    let err = other
        .call(
            "project.update",
            json!({"project_id": fx.project, "name": "hijack"}),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err["code"].as_i64(), Some(-32004 | -32002)),
        "{err:#}"
    );
    let listed = ok_on(&other, "project.list", json!({})).await;
    assert!(
        listed["items"].as_array().unwrap().is_empty(),
        "no foreign projects listed"
    );
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn workspace_lifecycle() {
    let fx = Fx::new().await;
    let created = fx
        .ok(
            "workspace.create",
            json!({
                "project_id": fx.project, "name": "ws2", "working_directory": "/work/ws2",
                "environment": {"variables": {"RUST_LOG": "info", "API_TOKEN": "hunter2"}, "passthrough": ["HOME"]}
            }),
        )
        .await;
    let w = &created["workspace"];
    let id = w["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("wks_"));
    assert_eq!(w["kind"], "local_directory");
    assert_eq!(w["environment"]["variables"]["RUST_LOG"], "info");
    assert_ne!(
        w["environment"]["variables"]["API_TOKEN"], "hunter2",
        "secrets are redacted on output"
    );

    let got = fx.ok("workspace.get", json!({"workspace_id": id})).await;
    assert_eq!(got["workspace"]["name"], "ws2");
    let listed = fx
        .ok(
            "workspace.list",
            json!({"project_id": fx.project, "limit": 1}),
        )
        .await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    assert!(listed["next_cursor"].is_string());
    let all = fx
        .ok("workspace.list", json!({"project_id": fx.project}))
        .await;
    assert_eq!(all["items"].as_array().unwrap().len(), 2);

    // validation
    let err = fx.err("workspace.list", json!({})).await;
    assert_err(&err, -32003, "validation");
    let err = fx
        .err(
            "workspace.create",
            json!({"project_id": fx.project, "name": "g", "working_directory": "/w", "kind": "git_worktree"}),
        )
        .await;
    assert_err(&err, -32003, "validation");
    let err = fx
        .err(
            "workspace.create",
            json!({"project_id": fx.project, "name": "c", "working_directory": "/w", "kind": "cloud"}),
        )
        .await;
    assert_err(&err, -32009, "unsupported_capability");
    let err = fx
        .err(
            "workspace.create",
            json!({"project_id": fx.project, "name": "e", "working_directory": "/w", "environment": {"PATH": "/bin"}}),
        )
        .await;
    assert_err(&err, -32003, "validation");
    assert_invalid_params(
        &fx.err("workspace.get", json!({"workspace_id": "prj_x"}))
            .await,
    );
    assert_err(
        &fx.err(
            "workspace.get",
            json!({"workspace_id": "wks_00000000-0000-7000-8000-000000000000"}),
        )
        .await,
        -32004,
        "not_found",
    );

    // delete
    let err = fx
        .err(
            "workspace.delete",
            json!({"workspace_id": id, "confirm": false}),
        )
        .await;
    assert_err(&err, -32003, "validation");
    let del = fx
        .ok(
            "workspace.delete",
            json!({"workspace_id": id, "confirm": true}),
        )
        .await;
    assert_eq!(del["deleted"], true);
    let again = fx
        .ok(
            "workspace.delete",
            json!({"workspace_id": id, "confirm": true}),
        )
        .await;
    assert_eq!(again["deleted"], false);

    // visibility
    let other = fx.other_user(&[]).await;
    let err = other
        .call("workspace.get", json!({"workspace_id": fx.workspace}))
        .await
        .unwrap_err();
    assert_err(&err, -32004, "not_found");

    // the three not-yet methods stay structured errors
    for (m, p) in [
        (
            "workspace.update",
            json!({"workspace_id": fx.workspace, "name": "x"}),
        ),
        ("workspace.snapshot", json!({"workspace_id": fx.workspace})),
        (
            "workspace.restore",
            json!({"workspace_id": fx.workspace, "snapshot_id": "wsn_x", "confirm": true}),
        ),
    ] {
        let err = fx.err(m, p).await;
        assert_eq!(err["data"]["details"]["not_implemented"], true, "{m}");
    }
    fx.ts.shutdown().await;
}
