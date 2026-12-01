//! `runtime.*` conformance: reads from the repositories, stop/restart through
//! the runtime control port, authorization by owning session, AC-024.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
mod ns_dbg_support;

use craft_application::ports::AttachmentRepo;
use craft_application::services::testing::ControlCall;
use craft_domain::state::RuntimeStatus;
use ns_dbg_support::Fx;
use serde_json::json;

#[tokio::test]
async fn runtime_get_maps_the_runtime() {
    let fx = Fx::new().await;
    let s = fx.session("rt").await;
    let rt = fx.runtime(s.id).await;
    let v = fx
        .ok("runtime.get", json!({"runtime_id": rt.id.to_string()}))
        .await;
    let r = &v["runtime"];
    assert_eq!(r["id"], rt.id.to_string());
    assert_eq!(r["session_id"], s.id.to_string());
    assert_eq!(r["status"], "running");
    assert_eq!(r["generation"], 1);
    assert_eq!(r["recovery_state"], "none");
    assert!(r["worker_id"].as_str().unwrap().starts_with("wrk_"));
    fx.shutdown().await;
}

#[tokio::test]
async fn runtime_get_failure_paths() {
    let fx = Fx::new().await;
    // wrong id prefix
    fx.err_code("runtime.get", json!({"runtime_id": "ses_abc"}), -32602)
        .await;
    // unknown runtime
    let unknown = craft_domain::ids::RuntimeId::new().to_string();
    fx.err_code("runtime.get", json!({"runtime_id": unknown}), -32004)
        .await;
    // runtime of a session the caller cannot see: no existence leak
    let foreign = fx.foreign_session().await;
    let rt = fx.runtime(foreign.id).await;
    let e = fx
        .err_code(
            "runtime.get",
            json!({"runtime_id": rt.id.to_string()}),
            -32004,
        )
        .await;
    assert_eq!(e["data"]["kind"], "not_found");
    fx.err_code(
        "runtime.inspect",
        json!({"runtime_id": rt.id.to_string()}),
        -32004,
    )
    .await;
    fx.err_code(
        "runtime.stop",
        json!({"runtime_id": rt.id.to_string()}),
        -32004,
    )
    .await;
    fx.err_code(
        "runtime.restart",
        json!({"runtime_id": rt.id.to_string()}),
        -32004,
    )
    .await;
    assert!(
        fx.harness.control.calls().is_empty(),
        "nothing reached the runtime"
    );
    fx.shutdown().await;
}

#[tokio::test]
async fn runtime_list_by_session_and_for_the_caller() {
    let fx = Fx::new().await;
    let a = fx.session("a").await;
    let b = fx.session("b").await;
    let rt_a = fx.runtime(a.id).await;
    let _rt_b = fx.runtime(b.id).await;
    let foreign = fx.foreign_session().await;
    let _hidden = fx.runtime(foreign.id).await;

    let v = fx
        .ok("runtime.list", json!({"session_id": a.id.to_string()}))
        .await;
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], rt_a.id.to_string());

    // status filter
    let none = fx
        .ok(
            "runtime.list",
            json!({"session_id": a.id.to_string(), "status": ["failed"]}),
        )
        .await;
    assert!(none["items"].as_array().unwrap().is_empty());

    // no session: the caller's sessions only, never the foreign one
    let all = fx.ok("runtime.list", json!({})).await;
    let ids: Vec<&str> = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["session_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert!(!ids.contains(&foreign.id.to_string().as_str()));

    // invisible session and bad ids
    fx.err_code(
        "runtime.list",
        json!({"session_id": foreign.id.to_string()}),
        -32004,
    )
    .await;
    fx.err_code("runtime.list", json!({"session_id": "rtm_x"}), -32602)
        .await;
    fx.shutdown().await;
}

#[tokio::test]
async fn runtime_list_rejects_a_bad_cursor() {
    let fx = Fx::new().await;
    let e = fx.err("runtime.list", json!({"cursor": "garbage"})).await;
    assert_eq!(common::code(&e), -32007, "{e}");
    fx.shutdown().await;
}

#[tokio::test]
async fn background_session_runtime_is_inspectable_without_attachment() {
    // AC-024
    let fx = Fx::new().await;
    let s = fx.session("background").await;
    let rt = fx.runtime(s.id).await;
    let p = fx.process_record(&rt).await;
    assert!(
        fx.harness
            .store
            .list_by_session(&s.id, false)
            .await
            .unwrap()
            .is_empty()
    );

    let got = fx
        .ok("runtime.get", json!({"runtime_id": rt.id.to_string()}))
        .await;
    assert_eq!(got["runtime"]["session_id"], s.id.to_string());

    let v = fx
        .ok("runtime.inspect", json!({"runtime_id": rt.id.to_string()}))
        .await;
    assert_eq!(v["runtime"]["id"], rt.id.to_string());
    assert_eq!(v["processes"].as_array().unwrap().len(), 1);
    assert_eq!(v["processes"][0]["id"], p.id.to_string());
    assert!(
        !v["recent_events"].as_array().unwrap().is_empty(),
        "session.created is in the log"
    );
    assert!(v["findings"].is_array());
    assert!(
        fx.harness
            .store
            .list_by_session(&s.id, false)
            .await
            .unwrap()
            .is_empty(),
        "still no attachment"
    );
    fx.shutdown().await;
}

#[tokio::test]
async fn runtime_stop_goes_through_runtime_control() {
    let fx = Fx::new().await;
    let s = fx.session("stop").await;
    let rt = fx.runtime(s.id).await;
    let v = fx
        .ok(
            "runtime.stop",
            json!({"runtime_id": rt.id.to_string(), "force": true}),
        )
        .await;
    assert_eq!(v["runtime"]["id"], rt.id.to_string());
    assert!(
        fx.harness
            .control
            .calls()
            .contains(&ControlCall::TerminateRuntime(s.id, rt.id)),
        "{:?}",
        fx.harness.control.calls()
    );
    fx.shutdown().await;
}

#[tokio::test]
async fn runtime_stop_refuses_a_stale_runtime() {
    let fx = Fx::new().await;
    let s = fx.session("stale").await;
    // an old, terminated generation and a live one
    let mut old = craft_domain::entities::Runtime::new(s.id, None, fx.now());
    old.status = RuntimeStatus::Terminated;
    craft_application::ports::RuntimeRepo::create(&fx.harness.store, old.clone())
        .await
        .unwrap();
    let live = fx.runtime(s.id).await;
    let e = fx
        .err_code(
            "runtime.stop",
            json!({"runtime_id": old.id.to_string()}),
            -32005,
        )
        .await;
    assert_eq!(e["data"]["kind"], "session_conflict");
    assert!(fx.harness.control.calls().is_empty());
    // the live one is stoppable
    fx.ok("runtime.stop", json!({"runtime_id": live.id.to_string()}))
        .await;
    fx.shutdown().await;
}

#[tokio::test]
async fn runtime_restart_terminates_then_resumes() {
    let fx = Fx::new().await;
    let s = fx.session("restart").await;
    let rt = fx.runtime(s.id).await;
    let v =
        fx.c.call(
            "runtime.restart",
            json!({"runtime_id": rt.id.to_string(), "reason": "operator"}),
        )
        .await;
    match v {
        Ok(v) => {
            common::client::into_result(json!({"result": v.clone()})).unwrap();
            ns_dbg_support::conform("runtime.restart", &v);
        }
        Err(e) => panic!("restart failed: {e}"),
    }
    assert!(
        fx.harness
            .control
            .calls()
            .contains(&ControlCall::TerminateRuntime(s.id, rt.id))
    );
    fx.shutdown().await;
}

#[tokio::test]
async fn runtime_methods_need_a_negotiated_session_and_authentication() {
    let fx = Fx::new().await;
    let anon = common::Conn::unix(fx.handle.unix_path().unwrap())
        .await
        .unwrap();
    let e = anon
        .call("runtime.get", json!({"runtime_id": "rtm_x"}))
        .await
        .unwrap_err();
    assert_eq!(common::code(&e), -32001);
    fx.shutdown().await;
}
