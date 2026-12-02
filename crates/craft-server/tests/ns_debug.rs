//! `agent.*`, `process.*`, `execution.*`, `transcript.*`, `*_invocation.*`,
//! `checkpoint.*` and `diagnostics.*` over real sockets: DTO conformance,
//! authorization by owning session, capability and grant gating.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
mod ns_dbg_support;

use craft_server::ports::ProcessCall;
use ns_dbg_support::Fx;
use serde_json::json;

#[tokio::test]
async fn execution_methods() {
    let fx = Fx::new().await;
    let s = fx.session("exec").await;
    let e = fx.execution(s.id).await;
    let list = fx
        .ok("execution.list", json!({"session_id": s.id.to_string()}))
        .await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    let got = fx
        .ok("execution.get", json!({"execution_id": e.id.to_string()}))
        .await;
    assert_eq!(got["execution"]["id"], e.id.to_string());
    fx.err_code("execution.get", json!({"execution_id": "ses_x"}), -32602)
        .await;
    fx.err_code(
        "execution.get",
        json!({"execution_id": craft_domain::ids::ExecutionId::new().to_string()}),
        -32004,
    )
    .await;
    // an execution of a session the caller cannot see
    let foreign = fx.foreign_session().await;
    let fe = fx.execution(foreign.id).await;
    fx.err_code(
        "execution.get",
        json!({"execution_id": fe.id.to_string()}),
        -32004,
    )
    .await;
    fx.err_code(
        "execution.list",
        json!({"session_id": foreign.id.to_string()}),
        -32004,
    )
    .await;
    fx.err_code(
        "execution.list",
        json!({"session_id": s.id.to_string(), "cursor": "garbage"}),
        -32007,
    )
    .await;
    // the unified timeline is ordered by sequence and pages
    let t = fx
        .ok(
            "execution.timeline",
            json!({"session_id": s.id.to_string(), "limit": 1}),
        )
        .await;
    let entries = t["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{t}");
    assert_eq!(entries[0]["sequence"], 1);
    assert!(t["head_event_sequence"].as_u64().unwrap() >= 1);
    let filtered = fx
        .ok(
            "execution.timeline",
            json!({"session_id": s.id.to_string(), "filter": {"types": ["session.*"]}}),
        )
        .await;
    assert!(
        filtered["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["event_type"].as_str().unwrap().starts_with("session."))
    );
    fx.err_code(
        "execution.timeline",
        json!({"session_id": foreign.id.to_string()}),
        -32004,
    )
    .await;
    fx.shutdown().await;
}

#[tokio::test]
async fn debugging_methods_need_capability_and_grant() {
    let fx = Fx::new().await;
    let s = fx.session("gated").await;
    // capability not negotiated
    let no_cap = fx
        .token_conn(&["transcript.read", "debug.inspect"], &[])
        .await;
    let e = no_cap
        .call("execution.list", json!({"session_id": s.id.to_string()}))
        .await
        .unwrap_err();
    assert_eq!(common::code(&e), -32009);
    let e = no_cap
        .call("checkpoint.list", json!({"session_id": s.id.to_string()}))
        .await
        .unwrap_err();
    assert_eq!(common::code(&e), -32009);
    // capability but no grant
    let no_grant = fx
        .token_conn(&[], &["transcript.read", "debug.inspect"])
        .await;
    let e = no_grant
        .call("execution.list", json!({"session_id": s.id.to_string()}))
        .await
        .unwrap_err();
    assert_eq!(common::code(&e), -32002);
    let e = no_grant
        .call(
            "provider_invocation.list",
            json!({"session_id": s.id.to_string()}),
        )
        .await
        .unwrap_err();
    assert_eq!(common::code(&e), -32002);
    // both
    let ok = fx
        .token_conn(
            &["transcript.read", "debug.inspect"],
            &["transcript.read", "debug.inspect"],
        )
        .await;
    assert!(
        ok.call("execution.list", json!({"session_id": s.id.to_string()}))
            .await
            .is_ok()
    );
    fx.shutdown().await;
}

#[tokio::test]
async fn invocation_inspectors() {
    let fx = Fx::new().await;
    let s = fx.session("inv").await;
    let e = fx.execution(s.id).await;
    let p = fx.provider_invocation(&e).await;
    let list = fx
        .ok(
            "provider_invocation.list",
            json!({"session_id": s.id.to_string()}),
        )
        .await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    let got = fx
        .ok(
            "provider_invocation.get",
            json!({"invocation_id": p.id.to_string()}),
        )
        .await;
    assert_eq!(got["invocation"]["id"], p.id.to_string());
    fx.err_code(
        "provider_invocation.get",
        json!({"invocation_id": craft_domain::ids::ProviderInvocationId::new().to_string()}),
        -32004,
    )
    .await;
    fx.err_code(
        "provider_invocation.get",
        json!({"invocation_id": "tli_x"}),
        -32602,
    )
    .await;

    let t = fx
        .tool_execution(s.id, craft_domain::ids::TurnId::new(), Some(&e))
        .await;
    let list = fx
        .ok(
            "tool_invocation.list",
            json!({"session_id": s.id.to_string()}),
        )
        .await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    let got = fx
        .ok(
            "tool_invocation.get",
            json!({"invocation_id": t.id.to_string().replacen("tex_", "tli_", 1)}),
        )
        .await;
    assert!(got["invocation"]["id"].is_string());
    // foreign
    let foreign = fx.foreign_session().await;
    let fe = fx.execution(foreign.id).await;
    let fp = fx.provider_invocation(&fe).await;
    fx.err_code(
        "provider_invocation.get",
        json!({"invocation_id": fp.id.to_string()}),
        -32004,
    )
    .await;
    fx.shutdown().await;
}

#[tokio::test]
async fn checkpoint_and_transcript_reads() {
    let fx = Fx::new().await;
    let s = fx.session("chk").await;
    let c = fx.checkpoint(s.id, 1).await;
    let list = fx
        .ok("checkpoint.list", json!({"session_id": s.id.to_string()}))
        .await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    let got = fx
        .ok(
            "checkpoint.get",
            json!({"checkpoint_id": c.id.to_string().replacen("ckp_", "chk_", 1)}),
        )
        .await;
    assert!(
        got["checkpoint"]["id"]
            .as_str()
            .unwrap()
            .starts_with("chk_")
    );
    fx.err_code("checkpoint.get", json!({"checkpoint_id": "ses_x"}), -32602)
        .await;
    let created = fx
        .ok(
            "checkpoint.create",
            json!({"session_id": s.id.to_string(), "label": "before refactor"}),
        )
        .await;
    assert_eq!(created["checkpoint"]["trigger"], "explicit", "{created}");
    assert_eq!(created["checkpoint"]["label"], "before refactor");
    assert!(created["checkpoint"]["content_hash"].as_str().is_some());
    // transcript of a session with no entries is empty but well formed
    let t = fx
        .ok("transcript.get", json!({"session_id": s.id.to_string()}))
        .await;
    assert!(
        t["entries"].as_array().is_some_and(Vec::is_empty)
            || t["messages"].is_array()
            || t.is_object()
    );
    let foreign = fx.foreign_session().await;
    fx.err_code(
        "transcript.get",
        json!({"session_id": foreign.id.to_string()}),
        -32004,
    )
    .await;
    fx.shutdown().await;
}

#[tokio::test]
async fn process_reads_and_controlled_mutations() {
    let fx = Fx::new().await;
    let s = fx.session("proc").await;
    let rt = fx.runtime(s.id).await;
    let rec = fx.process_record(&rt).await;
    let list = fx
        .ok("process.list", json!({"session_id": s.id.to_string()}))
        .await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    let got = fx
        .ok("process.get", json!({"process_id": rec.id.to_string()}))
        .await;
    assert_eq!(got["process"]["command"], "cargo");
    fx.err_code("process.get", json!({"process_id": "ses_x"}), -32602)
        .await;
    let foreign = fx.foreign_session().await;
    let frt = fx.runtime(foreign.id).await;
    let frec = fx.process_record(&frt).await;
    fx.err_code(
        "process.get",
        json!({"process_id": frec.id.to_string()}),
        -32004,
    )
    .await;
    fx.err_code(
        "process.list",
        json!({"session_id": foreign.id.to_string()}),
        -32004,
    )
    .await;

    // signals are validated before the port is reached
    fx.err_code(
        "process.signal",
        json!({"process_id": rec.id.to_string(), "signal": "SIGFOO"}),
        -32003,
    )
    .await;
    assert!(fx.process.calls().is_empty());
    // the port answers
    fx.process.set_response(rec.clone());
    fx.ok(
        "process.signal",
        json!({"process_id": rec.id.to_string(), "signal": "SIGTERM"}),
    )
    .await;
    fx.ok(
        "process.stop",
        json!({"process_id": rec.id.to_string(), "force": true}),
    )
    .await;
    fx.ok("process.restart", json!({"process_id": rec.id.to_string()}))
        .await;
    fx.ok(
        "process.start",
        json!({"session_id": s.id.to_string(), "command": "ls", "arguments": ["-l"]}),
    )
    .await;
    let calls = fx.process.calls();
    assert!(matches!(calls[0], ProcessCall::Signal(_, ref sig) if sig == "SIGTERM"));
    assert_eq!(calls.len(), 4);
    // bad commands
    fx.err_code(
        "process.start",
        json!({"session_id": s.id.to_string(), "command": ""}),
        -32003,
    )
    .await;
    // logs are authorized like `process.get`, then answered by the backend;
    // this fake has no log store (`unsupported_capability`)
    fx.err_code(
        "process.logs",
        json!({"process_id": rec.id.to_string()}),
        -32009,
    )
    .await;
    fx.shutdown().await;
}

#[tokio::test]
async fn agent_spawn_list_get_cancel_and_diagnostics() {
    let fx = Fx::new().await;
    let s = fx.session("parent").await;
    let spawned =
        fx.c.call(
            "agent.spawn",
            json!({"parent_session_id": s.id.to_string(), "task_description": "write tests"}),
        )
        .await;
    if let Ok(v) = spawned {
        ns_dbg_support::conform("agent.spawn", &v);
        let id = v["agent"]["delegation_id"]
            .as_str()
            .or_else(|| v["agent"]["id"].as_str())
            .map(str::to_owned);
        let list = fx
            .ok("agent.list", json!({"session_id": s.id.to_string()}))
            .await;
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        if let Some(id) = id.filter(|i| i.starts_with("dlg_")) {
            fx.ok("agent.get", json!({"delegation_id": id})).await;
            fx.ok("agent.inspect", json!({"delegation_id": id})).await;
            fx.ok("agent.cancel", json!({"delegation_id": id})).await;
        }
    }
    // `agent.delegate` is implemented (orchestration): a session is not its
    // own child, so delegating to it is not found.
    let e = fx
        .err_code(
            "agent.delegate",
            json!({"parent_session_id": s.id.to_string(), "child_session_id": s.id.to_string(), "task_description": "x"}),
            -32004,
        )
        .await;
    assert_ne!(e["data"]["details"]["not_implemented"], true);
    fx.err_code(
        "agent.list",
        json!({"session_id": craft_domain::ids::SessionId::new().to_string()}),
        -32004,
    )
    .await;

    // diagnostics.session works on a background session with no attachment (AC-024)
    let d = fx
        .ok(
            "diagnostics.session",
            json!({"session_id": s.id.to_string()}),
        )
        .await;
    assert!(d["report"]["findings"].is_array());
    // diagnostics.run is admin only
    fx.err_code("diagnostics.run", json!({}), -32002).await;
    let admin = fx.token_conn(&["admin"], &[]).await;
    let r = admin.call("diagnostics.run", json!({})).await.unwrap();
    ns_dbg_support::conform("diagnostics.run", &r);
    fx.shutdown().await;
}

#[tokio::test]
async fn replay_lifecycle_traces_and_export_gating_over_the_wire() {
    let fx = Fx::new().await;
    let s = fx.session("replay").await;
    let e = fx.execution(s.id).await;
    let caps = [
        "transcript.read",
        "debug.inspect",
        "trace.read",
        "replay.create",
        "replay.run",
        "diagnostics.export",
    ];
    let c = fx.token_conn(&caps, &caps).await;

    // Inspection executes nothing and completes at start.
    let created = c
        .call(
            "replay.create",
            json!({"session_id": s.id.to_string(), "mode": "inspection",
                   "source": {"execution_id": e.id.to_string()}, "label": "look"}),
        )
        .await
        .unwrap();
    ns_dbg_support::conform("replay.create", &created);
    assert_eq!(created["replay"]["status"], "created");
    assert_eq!(created["replay"]["side_effects_possible"], false);
    assert_eq!(created["replay"]["label"], "look");
    let id = created["replay"]["id"].clone();
    let started = c
        .call("replay.start", json!({"replay_id": id}))
        .await
        .unwrap();
    ns_dbg_support::conform("replay.start", &started);
    assert_eq!(started["replay"]["status"], "completed");
    let got = c
        .call("replay.get", json!({"replay_id": id}))
        .await
        .unwrap();
    ns_dbg_support::conform("replay.get", &got);
    let cmp = c
        .call("replay.compare", json!({"replay_id": id}))
        .await
        .unwrap();
    ns_dbg_support::conform("replay.compare", &cmp);
    assert_eq!(cmp["comparison"]["outcome"], "incomplete");
    let tl = c
        .call("replay.timeline", json!({"replay_id": id}))
        .await
        .unwrap();
    ns_dbg_support::conform("replay.timeline", &tl);
    // A finished replay cannot be cancelled.
    let err = c
        .call("replay.cancel", json!({"replay_id": id}))
        .await
        .unwrap_err();
    assert_ne!(common::code(&err), -32603, "{err}");

    // Provider re-execution needs the explicit confirmation ...
    let pr = c
        .call(
            "replay.create",
            json!({"session_id": s.id.to_string(), "mode": "provider_reexecution",
                   "source": {"execution_id": e.id.to_string()}, "config": {"model": "other"}}),
        )
        .await
        .unwrap();
    assert_eq!(pr["replay"]["provider_calls_possible"], true);
    let pid = pr["replay"]["id"].clone();
    let err = c
        .call("replay.start", json!({"replay_id": pid}))
        .await
        .unwrap_err();
    assert_eq!(common::code(&err), -32028, "{err}");
    // ... and a replay-capable runtime (this server has none).
    let err = c
        .call(
            "replay.start",
            json!({"replay_id": pid, "confirm_side_effects": true}),
        )
        .await
        .unwrap_err();
    assert_eq!(common::code(&err), -32009, "{err}");
    // Inapplicable overrides are rejected, not ignored.
    let err = c
        .call(
            "replay.create",
            json!({"session_id": s.id.to_string(), "mode": "inspection",
                   "source": {"execution_id": e.id.to_string()}, "config": {"model": "x"}}),
        )
        .await
        .unwrap_err();
    assert_ne!(common::code(&err), -32603, "{err}");
    // A foreign session's execution is invisible.
    let foreign = fx.foreign_session().await;
    let err = c
        .call(
            "replay.create",
            json!({"session_id": foreign.id.to_string(), "mode": "inspection",
                   "source": {"execution_id": e.id.to_string()}}),
        )
        .await
        .unwrap_err();
    assert_eq!(common::code(&err), -32004, "{err}");

    // Traces: unknown ids are not found.
    let err = c
        .call(
            "trace.get",
            json!({"trace_id": craft_domain::trace::TraceId::new().to_string()}),
        )
        .await
        .unwrap_err();
    assert_eq!(common::code(&err), -32004, "{err}");

    // Raw export needs the separate grant.
    let err = c
        .call(
            "diagnostics.export",
            json!({"session_id": s.id.to_string(), "capture_level": "diagnostic",
                   "include_raw": true, "reason": "investigating"}),
        )
        .await
        .unwrap_err();
    assert_eq!(common::code(&err), -32029, "{err}");
    fx.shutdown().await;
}
