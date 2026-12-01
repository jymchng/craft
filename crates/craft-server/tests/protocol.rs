//! Protocol-level behaviour: registry conformance, server-initiated requests,
//! presence, version interoperability, fuzzing, latency targets (PRD 26.2).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{Conn, Options, TestServer, code, hello, kind};
use craft_protocol::events::ServerRequest;
use craft_protocol::methods::Method;
use craft_server::connection::{ClientCallError, ConnectionCtx, PeerInfo};
use craft_server::status::{Status, method_status};
use proptest::prelude::*;
use serde_json::json;

fn conn_of(ts: &TestServer, n: usize) -> ConnectionCtx {
    let mut all = ts.handle.shared().connections.all();
    all.sort_by_key(|c| c.id().to_owned());
    all.swap_remove(n.min(all.len() - 1))
}

#[tokio::test]
async fn every_registry_method_is_dispatched_or_explicitly_not_implemented() {
    let ts = TestServer::start(Options::default()).await;
    let conn = ts
        .ws_client(&[
            "transcript.read",
            "debug.inspect",
            "trace.read",
            "replay.create",
            "replay.run",
            "artifact.read",
            "diagnostics.export",
        ])
        .await;
    for m in Method::ALL {
        if *m == Method::SystemShutdown {
            continue; // stops the server: covered by tests/limits.rs
        }
        let resp = conn.call_full(m.as_str(), json!({}), None).await;
        let err = &resp["error"];
        match method_status(*m) {
            Status::NotYet(_) => {
                // Capability gating answers first for capability-gated methods the
                // server does not offer; otherwise the structured not-implemented error.
                assert_eq!(code(err), -32009, "{m}: {resp}");
                assert_eq!(kind(err), "unsupported_capability", "{m}");
                assert_eq!(
                    err["data"]["details"]["not_implemented"], true,
                    "{m}: {resp}"
                );
            }
            _ => {
                // Params are empty: methods are either satisfied or reject them as
                // invalid params / validation; never "method not found".
                assert_ne!(code(err), -32601, "{m} is registered but not dispatched");
                assert_ne!(code(err), -32603, "{m} crashed: {resp}");
            }
        }
        assert!(
            resp["meta"]["correlation_id"].is_string(),
            "{m}: correlation id echoed"
        );
    }
    ts.shutdown().await;
}

#[tokio::test]
async fn server_info_and_capabilities_are_accurate() {
    let ts = TestServer::start(Options::default()).await;
    let conn = ts.ws_client(&[]).await;
    let caps = conn.call("system.capabilities", json!({})).await.unwrap();
    let methods: Vec<&str> = caps["methods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap())
        .collect();
    for m in Method::ALL {
        let offered = methods.contains(&m.as_str());
        assert_eq!(
            offered,
            !matches!(method_status(*m), Status::NotYet(_)),
            "{m}"
        );
    }
    let transports: Vec<&str> = caps["transports"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap())
        .collect();
    for t in ["http", "websocket", "sse", "unix_socket"] {
        assert!(transports.contains(&t), "{t} in {transports:?}");
    }
    assert_eq!(caps["limits"]["max_frame_bytes"], 4 * 1024 * 1024);
    let v = conn.call("system.version", json!({})).await.unwrap();
    assert_eq!(v["current_protocol_version"], 1);
    let info = conn.call("system.info", json!({})).await.unwrap();
    assert_eq!(info["instance_id"].as_str().unwrap().len(), 32);
    ts.shutdown().await;
}

#[tokio::test]
async fn protocol_version_interop() {
    // AC-023: ranges that overlap negotiate the highest common version.
    let ts = TestServer::start(Options::default()).await;
    for (min, max, ok) in [
        (1, 1, true),
        (1, 9, true),
        (0, 1, true),
        (2, 3, false),
        (0, 0, false),
    ] {
        let c = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
        let r = c
            .call(
                "client.hello",
                json!({"client": {"client_type": "web", "version": "1"}, "protocol": {"min": min, "max": max}}),
            )
            .await;
        assert_eq!(r.is_ok(), ok, "[{min},{max}] -> {r:?}");
        if let Err(e) = r {
            assert_eq!(code(&e), -32011);
        }
    }
    ts.shutdown().await;
}

#[tokio::test]
async fn presence_registers_updates_and_never_touches_sessions() {
    let ts = TestServer::start(Options::default()).await;
    let a = ts.unix_client(&[]).await;
    let b = ts.unix_client(&["notifications"]).await;
    let list = a.call("client.list", json!({})).await.unwrap();
    assert_eq!(list["items"].as_array().unwrap().len(), 2);
    assert_eq!(ts.handle.shared().registry.len(), 2);
    // a's status change is pushed to b as presence.notify
    let upd = a
        .call("client.update_presence", json!({"status": "idle"}))
        .await
        .unwrap();
    assert_eq!(upd["presence"]["status"], "idle");
    let note = b.next_notification(Duration::from_secs(5)).await.unwrap();
    assert_eq!(note["method"], "presence.notify");
    // bye deregisters, closing a connection deregisters
    a.call("client.bye", json!({})).await.unwrap();
    assert_eq!(ts.handle.shared().registry.len(), 1);
    b.close();
    assert!(b.wait_closed(Duration::from_secs(5)).await);
    for _ in 0..100 {
        if ts.handle.shared().registry.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(ts.handle.shared().registry.is_empty());
    ts.shutdown().await;
}

#[tokio::test]
async fn server_initiated_requests_are_gated_answered_and_time_out() {
    let ts = TestServer::start(Options::default()).await;
    let capable = Arc::new(
        ts.ws_client(&["message.input", "interactive_approval"])
            .await,
    );
    let plain = ts.ws_client(&[]).await;
    let ctx = conn_of(&ts, 0);
    let ctxs = ts.handle.shared().connections.all();
    let (capable_ctx, plain_ctx) = {
        let c = ctxs
            .iter()
            .find(|c| c.capabilities().contains("message.input"))
            .unwrap()
            .clone();
        let p = ctxs
            .iter()
            .find(|c| !c.capabilities().contains("message.input"))
            .unwrap()
            .clone();
        (c, p)
    };
    drop(ctx);
    let input = || {
        ServerRequest::InputRequest(craft_protocol::events::InputRequestParams {
            session_id: "ses_x".parse().unwrap(),
            prompt: "name?".to_owned(),
            item_id: None,
        })
    };
    // capability gating
    assert_eq!(
        plain_ctx
            .request_client(input(), Duration::from_secs(1))
            .await
            .unwrap_err(),
        ClientCallError::CapabilityMissing
    );
    // answered
    let answerer = {
        let c = Arc::clone(&capable);
        tokio::spawn(async move {
            let req = c.next_server_request(Duration::from_secs(5)).await.unwrap();
            assert_eq!(req["method"], "input.request");
            c.respond(&req["id"], json!({"text": "craft", "cancelled": false}));
        })
    };
    let resp = capable_ctx
        .request_client(input(), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(resp.into_result().unwrap()["text"], "craft");
    answerer.await.unwrap();
    // timeout: no answer; the server cancels the request at the client
    let err = capable_ctx
        .request_client(input(), Duration::from_millis(100))
        .await
        .unwrap_err();
    assert_eq!(err, ClientCallError::TimedOut);
    let req = capable
        .next_server_request(Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(req["method"], "input.request");
    let mut cancel = capable
        .next_notification(Duration::from_secs(1))
        .await
        .unwrap();
    while cancel["method"] != "$/cancelRequest" {
        cancel = capable
            .next_notification(Duration::from_secs(1))
            .await
            .unwrap();
    }
    assert_eq!(cancel["params"]["id"], req["id"]);
    assert!(
        capable_ctx.server_calls().is_empty(),
        "no pending entry leaks"
    );
    // a late answer is ignored
    capable.respond(&req["id"], json!({"cancelled": true}));
    assert!(capable.call("system.health", json!({})).await.is_ok());
    // HTTP cannot carry server requests
    let http_ctx = ConnectionCtx::http(
        PeerInfo::remote("test"),
        &craft_server::Limits::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    assert_eq!(
        http_ctx
            .request_client(ServerRequest::Ping, Duration::from_millis(10))
            .await
            .unwrap_err(),
        ClientCallError::NotBidirectional
    );
    drop(plain);
    ts.shutdown().await;
}

#[tokio::test]
async fn latency_targets() {
    // PRD 26.2: health < 100 ms, session create < 200 ms, attach < 300 ms.
    let ts = TestServer::start(Options::default()).await;
    let client = reqwest::Client::new();
    let url = format!("{}/health", ts.http_base());
    let mut health = Vec::new();
    for _ in 0..20 {
        let t = Instant::now();
        assert!(client.get(&url).send().await.unwrap().status().is_success());
        health.push(t.elapsed());
    }
    let conn = ts.unix_client(&[]).await;
    let mut create = Vec::new();
    let mut attach = Vec::new();
    for i in 0..20 {
        let t = Instant::now();
        let s = conn
            .call(
                "session.create",
                json!({
                    "project_id": ts.harness.project.id.to_string(),
                    "workspace_id": ts.harness.workspace.id.to_string(),
                    "title": format!("lat-{i}"),
                }),
            )
            .await
            .unwrap();
        create.push(t.elapsed());
        let id = s["session"]["id"].as_str().unwrap().to_owned();
        let t = Instant::now();
        conn.call("session.attach", json!({"session_id": id}))
            .await
            .unwrap();
        attach.push(t.elapsed());
    }
    let p = |v: &mut Vec<Duration>| {
        v.sort();
        (v[v.len() / 2], *v.last().unwrap())
    };
    let (h50, hmax) = p(&mut health);
    let (c50, cmax) = p(&mut create);
    let (a50, amax) = p(&mut attach);
    eprintln!("LATENCY health p50={h50:?} max={hmax:?} (target 100ms)");
    eprintln!("LATENCY session.create p50={c50:?} max={cmax:?} (target 200ms)");
    eprintln!("LATENCY session.attach p50={a50:?} max={amax:?} (target 300ms)");
    assert!(h50 < Duration::from_millis(100), "health {h50:?}");
    assert!(c50 < Duration::from_millis(200), "create {c50:?}");
    assert!(a50 < Duration::from_millis(300), "attach {a50:?}");
    assert!(
        hmax < Duration::from_millis(500)
            && cmax < Duration::from_millis(1000)
            && amax < Duration::from_millis(1000)
    );
    ts.shutdown().await;
}

#[tokio::test]
async fn hello_is_available_to_clients_without_credentials_and_leaks_nothing() {
    let ts = TestServer::start(Options::default()).await;
    let c = Conn::websocket(&ts.ws_url(), None).await.unwrap();
    let h = hello(&c, &["streaming"]).await;
    assert_eq!(h["auth"]["required"], true);
    assert!(h["client_id"].as_str().unwrap().starts_with("cli_"));
    assert!(c.call("session.list", json!({})).await.is_err());
    ts.shutdown().await;
}

// ---- fuzzing ------------------------------------------------------------------------------------

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    /// Arbitrary bytes, and arbitrary JSON-shaped frames, never panic the
    /// parser or the dispatcher, and always produce a well-formed response.
    #[test]
    fn arbitrary_input_never_panics_the_dispatcher(
        bytes in proptest::collection::vec(any::<u8>(), 0..512),
        method in prop::sample::select(Method::ALL.iter().map(|m| m.as_str()).collect::<Vec<_>>()),
        garbage in "[ -~]{0,64}",
    ) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let ts = FuzzServer::get().await;
            let ctx = ConnectionCtx::http(
                PeerInfo::remote("fuzz"),
                &craft_server::Limits::default(),
                tokio_util::sync::CancellationToken::new(),
            );
            let owner = ts.dispatcher.shared().local_owner().await.unwrap();
            ctx.set_auth(Some(craft_server::AuthContext::local_owner(owner)));
            let frames: Vec<Vec<u8>> = vec![
                bytes,
                format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{{"session_id":"{garbage}","x":{garbage:?}}}}}"#).into_bytes(),
                format!(r#"{{"jsonrpc":"2.0","id":2,"method":{garbage:?},"params":null}}"#).into_bytes(),
            ];
            for frame in frames {
                if let Ok(craft_protocol::jsonrpc::Message::Request(r)) =
                    craft_protocol::jsonrpc::Message::parse_slice(&frame)
                {
                    let resp = ts.dispatcher.handle(&ctx, r).await;
                    let text = resp.to_json_string();
                    assert!(serde_json::from_str::<serde_json::Value>(&text).is_ok());
                }
            }
        });
    }
}

struct FuzzServer {
    dispatcher: craft_server::Dispatcher,
}

impl FuzzServer {
    async fn get() -> Self {
        let harness = craft_application::services::testing::Harness::new().await;
        let services = craft_application::services::Services::new(Arc::clone(&harness.ctx));
        let server = craft_server::Server::builder()
            .services(services)
            .config(craft_server::ServerConfig::loopback_ephemeral())
            .build()
            .unwrap();
        Self {
            dispatcher: server.dispatcher().clone(),
        }
    }
}
