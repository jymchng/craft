//! Authentication, authorization boundaries and transport access control.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use common::{Conn, Http, Options, TestServer, code, hello, kind};
use craft_protocol::methods::Method;
use craft_server::{AuthPolicy, Server, ServerConfig};
use serde_json::json;

/// Methods that need authentication, one per namespace.
const PROTECTED: &[&str] = &[
    "system.info",
    "system.capabilities",
    "project.list",
    "session.list",
    "auth.token.create",
    "client.list",
    "runtime.list",
];

#[tokio::test]
async fn unauthenticated_access_is_refused_on_every_transport() {
    let ts = TestServer::start(Options::default()).await;
    // unix socket (peer uid is fine, but no auth.authenticate yet)
    let unix = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    // websocket without a token
    let ws = Conn::websocket(&ts.ws_url(), None).await.unwrap();
    // http without a token
    let http = Http::new(&ts.http_base(), None);
    for method in PROTECTED {
        for conn in [&unix, &ws] {
            let err = conn.call(method, json!({})).await.unwrap_err();
            assert_eq!(code(&err), -32001, "{method}");
            assert_eq!(kind(&err), "authentication");
        }
        let (status, body) = http.call_full(method, json!({}), None).await;
        assert_eq!(status, 401, "{method}");
        assert_eq!(code(&body["error"]), -32001);
    }
    // every non-public registry method is refused, whatever its namespace
    for m in Method::ALL {
        if m.spec().requires_auth() {
            let err = unix.call(m.as_str(), json!({})).await.unwrap_err();
            assert_eq!(code(&err), -32001, "{m}");
        }
    }
    // SSE and metrics need credentials too
    let client = reqwest::Client::new();
    let sse = client
        .get(format!("{}/sse/sessions/ses_x/events", ts.http_base()))
        .send()
        .await
        .unwrap();
    assert_eq!(sse.status(), 401);
    let metrics = client
        .get(format!("{}/metrics", ts.http_base()))
        .send()
        .await
        .unwrap();
    assert_eq!(metrics.status(), 401);
    // public endpoints stay open
    let health = client
        .get(format!("{}/health", ts.http_base()))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), 200);
    ts.shutdown().await;
}

#[tokio::test]
async fn bad_tokens_fail_uniformly_and_without_echo() {
    let ts = TestServer::start(Options::default()).await;
    let unknown = format!("ctk_{}_{}", "0".repeat(32), "1".repeat(64));
    let good = ts.token(&[]).await;
    let mut wrong_secret = good.clone();
    wrong_secret.pop();
    wrong_secret.push(if good.ends_with('0') { '1' } else { '0' });
    for bad in [unknown.as_str(), wrong_secret.as_str(), "not-a-token", "x"] {
        // websocket upgrade is refused with 401
        let err = Conn::websocket(&ts.ws_url(), Some(bad)).await.err();
        assert!(err.is_some(), "upgrade with a bad bearer must fail: {bad}");
        // http: 401 with the generic error
        let http = Http::new(&ts.http_base(), Some(bad));
        let started = Instant::now();
        let (status, body) = http.call_full("system.info", json!({}), None).await;
        assert!(
            started.elapsed() >= Duration::from_millis(15),
            "uniform failure delay"
        );
        assert_eq!(status, 401);
        assert_eq!(
            body["error"]["data"]["details"]["reason"],
            "invalid_credentials"
        );
        assert!(
            !body.to_string().contains(bad) || bad.is_empty(),
            "token must not be echoed"
        );
        // in-band
        let conn = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
        let err = conn
            .call(
                "auth.authenticate",
                json!({"credentials": {"type": "api_token", "token": bad}}),
            )
            .await
            .unwrap_err();
        assert_eq!(code(&err), -32001);
        assert!(!err.to_string().contains(bad) || bad.is_empty());
    }
    assert!(ts.handle.shared().audit.total_failures() >= 8);
    ts.shutdown().await;
}

#[tokio::test]
async fn api_token_lifecycle_creation_scopes_and_revocation_mid_connection() {
    let ts = TestServer::start(Options::default()).await;
    let admin = ts.ws_client(&[]).await;
    let created = admin
        .call(
            "auth.token.create",
            json!({"name": "ci", "scopes": ["transcript.read"], "expires_at": null}),
        )
        .await
        .unwrap();
    let secret = created["token"].as_str().unwrap().to_owned();
    assert!(secret.starts_with("ctk_"));
    let token_id = created["token_id"].as_str().unwrap().to_owned();
    assert!(token_id.starts_with("tok_"));
    // the secret is not retrievable again anywhere in the API surface
    assert!(
        !admin
            .call("system.info", json!({}))
            .await
            .unwrap()
            .to_string()
            .contains(&secret)
    );

    // the new token works over websocket and http
    let limited = Conn::websocket(&ts.ws_url(), Some(&secret)).await.unwrap();
    assert!(limited.call("system.info", json!({})).await.is_ok());
    // no privilege escalation: a transcript.read token cannot mint an admin token
    let err = limited
        .call(
            "auth.token.create",
            json!({"name": "x", "scopes": ["admin"]}),
        )
        .await
        .unwrap_err();
    assert_eq!(kind(&err), "authorization");
    // unknown scopes are validation errors
    let err = admin
        .call(
            "auth.token.create",
            json!({"name": "x", "scopes": ["root"]}),
        )
        .await
        .unwrap_err();
    assert_eq!(kind(&err), "validation");
    // a limited token is not an administrator
    let err = limited
        .call("system.shutdown", json!({}))
        .await
        .unwrap_err();
    assert_eq!(kind(&err), "authorization");
    let err = limited
        .call("diagnostics.run", json!({}))
        .await
        .unwrap_err();
    assert_eq!(kind(&err), "authorization");

    // revoke while `limited` is connected
    let res = admin
        .call("auth.token.revoke", json!({"token_id": token_id}))
        .await
        .unwrap();
    assert_eq!(res["revoked"], true);
    assert!(
        limited.wait_closed(Duration::from_secs(5)).await,
        "connection closed on revocation"
    );
    assert!(
        Conn::websocket(&ts.ws_url(), Some(&secret)).await.is_err(),
        "revoked token cannot reconnect"
    );
    let again = admin
        .call("auth.token.revoke", json!({"token_id": token_id}))
        .await
        .unwrap();
    assert_eq!(again["revoked"], false, "revocation is idempotent");
    ts.shutdown().await;
}

#[tokio::test]
async fn expired_tokens_are_rejected() {
    use chrono::Duration as D;
    let ts = TestServer::start(Options::default()).await;
    let owner = ts.handle.shared().local_owner().await.unwrap();
    let now = ts.handle.shared().now();
    let created = craft_server::TokenStore::create(
        ts.tokens.as_ref(),
        craft_server::NewToken {
            user_id: owner,
            name: "short".into(),
            scopes: Default::default(),
            expires_at: Some(now + D::seconds(60)),
        },
        now,
    )
    .await
    .unwrap();
    let token = created.token.expose().clone();
    let http = Http::new(&ts.http_base(), Some(&token));
    assert!(http.call("system.info", json!({})).await.is_ok());
    ts.harness.clock.advance(chrono::Duration::seconds(61));
    let (status, _) = http.call_full("system.info", json!({}), None).await;
    assert_eq!(status, 401, "expired token");
    ts.shutdown().await;
}

#[tokio::test]
async fn local_owner_credential_needs_a_trusted_peer() {
    // Required policy: TCP peers (even loopback) can only use tokens.
    let ts = TestServer::start(Options::default()).await;
    let ws = Conn::websocket(&ts.ws_url(), None).await.unwrap();
    let err = ws
        .call(
            "auth.authenticate",
            json!({"credentials": {"type": "local_owner"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(code(&err), -32001);
    // the unix socket peer is the daemon's own uid: allowed
    let unix = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    assert!(
        unix.call(
            "auth.authenticate",
            json!({"credentials": {"type": "local_owner"}})
        )
        .await
        .is_ok()
    );
    ts.shutdown().await;

    // LocalOwnerOnly policy: loopback is trusted too, including plain HTTP.
    let ts = TestServer::start(Options {
        auth: AuthPolicy::LocalOwnerOnly,
        ..Options::default()
    })
    .await;
    let ws = Conn::websocket(&ts.ws_url(), None).await.unwrap();
    assert!(
        ws.call(
            "auth.authenticate",
            json!({"credentials": {"type": "local_owner"}})
        )
        .await
        .is_ok()
    );
    let http = Http::new(&ts.http_base(), None);
    assert!(http.call("system.info", json!({})).await.is_ok());
    ts.shutdown().await;
}

#[tokio::test]
async fn session_credentials_are_not_accepted_yet() {
    let ts = TestServer::start(Options::default()).await;
    let unix = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    let err = unix
        .call(
            "auth.authenticate",
            json!({"credentials": {"type": "session", "token": "whatever"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(code(&err), -32001);
    ts.shutdown().await;
}

// ---- configuration safety ---------------------------------------------------------------

#[tokio::test]
async fn non_loopback_bind_requires_explicit_opt_in_and_authentication() {
    let services = craft_application::services::Services::new(
        craft_application::services::testing::Harness::new()
            .await
            .ctx,
    );
    let all_interfaces = "0.0.0.0:0".parse().unwrap();
    // 1. no opt-in
    let cfg = ServerConfig::without_listeners().with_tcp(all_interfaces);
    assert!(
        Server::builder()
            .services(services.clone())
            .config(cfg)
            .build()
            .is_err()
    );
    // 2. opt-in but authentication disabled
    let mut cfg = ServerConfig::without_listeners().with_tcp(all_interfaces);
    cfg.allow_remote = true;
    cfg.auth = AuthPolicy::LocalOwnerOnly;
    let err = Server::builder()
        .services(services.clone())
        .config(cfg)
        .build()
        .unwrap_err();
    assert!(err.to_string().contains("without authentication"), "{err}");
    // 3. opt-in and authentication: accepted
    let mut cfg = ServerConfig::without_listeners().with_tcp(all_interfaces);
    cfg.allow_remote = true;
    let server = Server::builder()
        .services(services)
        .config(cfg)
        .build()
        .unwrap();
    let handle = server.serve().await.unwrap();
    handle.shutdown(Duration::from_secs(2)).await;
}

#[tokio::test]
async fn unix_socket_permissions_and_lifecycle() {
    let ts = TestServer::start(Options::default()).await;
    let path = ts.handle.unix_path().unwrap().to_owned();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "socket file mode");
    let parent_mode = std::fs::metadata(path.parent().unwrap())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(parent_mode, 0o700, "created parent directory mode");
    // a second server on the same live path refuses to start
    let services = ts.services.clone();
    let cfg = ServerConfig::without_listeners().with_unix(&path);
    let second = Server::builder()
        .services(services)
        .config(cfg)
        .build()
        .unwrap();
    let err = second.serve().await.unwrap_err();
    assert!(err.to_string().contains("in use"), "{err}");
    ts.shutdown().await;
    assert!(!path.exists(), "socket file removed on shutdown");
}

#[tokio::test]
async fn unix_socket_rejects_unsafe_locations_and_replaces_stale_sockets() {
    let ts = TestServer::start(Options {
        unix: false,
        ..Options::default()
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let services = ts.services.clone();
    let serve = |path: std::path::PathBuf| {
        let services = services.clone();
        async move {
            Server::builder()
                .services(services)
                .config(ServerConfig::without_listeners().with_unix(path))
                .build()
                .unwrap()
                .serve()
                .await
        }
    };
    // group/other-accessible parent directory
    let open_dir = dir.path().join("open");
    std::fs::create_dir(&open_dir).unwrap();
    std::fs::set_permissions(&open_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let err = serve(open_dir.join("s.sock")).await.unwrap_err();
    assert!(err.to_string().contains("must not be accessible"), "{err}");
    // a regular file is never replaced
    let private = dir.path().join("private");
    std::fs::create_dir(&private).unwrap();
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
    let file = private.join("not-a-socket");
    std::fs::write(&file, b"precious").unwrap();
    let err = serve(file.clone()).await.unwrap_err();
    assert!(err.to_string().contains("not a socket"), "{err}");
    assert_eq!(std::fs::read(&file).unwrap(), b"precious");
    // a stale socket (listener gone) is replaced
    let stale = private.join("stale.sock");
    drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
    assert!(stale.exists());
    let handle = serve(stale.clone()).await.unwrap();
    let conn = Conn::unix(&stale).await.unwrap();
    assert!(conn.call("system.health", json!({})).await.is_ok());
    handle.shutdown(Duration::from_secs(2)).await;
    assert!(!stale.exists());
    ts.shutdown().await;
}

// ---- browser protections ------------------------------------------------------------------

#[tokio::test]
async fn cross_origin_and_rebinding_requests_are_refused() {
    let ts = TestServer::start(Options {
        auth: AuthPolicy::LocalOwnerOnly,
        ..Options::default()
    })
    .await;
    let client = reqwest::Client::new();
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"system.health"}"#;
    let post = |origin: Option<&str>, host: Option<&str>| {
        let mut r = client
            .post(format!("{}/rpc", ts.http_base()))
            .header("content-type", "application/json")
            .body(body);
        if let Some(o) = origin {
            r = r.header("origin", o);
        }
        if let Some(h) = host {
            r = r.header("host", h);
        }
        r.send()
    };
    assert_eq!(post(None, None).await.unwrap().status(), 200);
    assert_eq!(
        post(Some("https://evil.example"), None)
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        post(None, Some("evil.example")).await.unwrap().status(),
        403
    );
    assert_eq!(
        post(None, Some("localhost:1234")).await.unwrap().status(),
        200
    );
    // wrong content type (a CORS-simple request a page could forge)
    let r = client
        .post(format!("{}/rpc", ts.http_base()))
        .header("content-type", "text/plain")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 415);
    ts.shutdown().await;
}

#[tokio::test]
async fn metrics_endpoint_needs_an_administrator() {
    let ts = TestServer::start(Options::default()).await;
    let client = reqwest::Client::new();
    let url = format!("{}/metrics", ts.http_base());
    // generate some series: a connection and an authentication failure
    let probe = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    let _ = probe
        .call(
            "auth.authenticate",
            json!({"credentials": {"type": "api_token", "token": "nope"}}),
        )
        .await;
    let plain = ts.token(&["transcript.read"]).await;
    let r = client.get(&url).bearer_auth(&plain).send().await.unwrap();
    assert_eq!(r.status(), 403);
    let admin = ts.token(&["admin"]).await;
    let r = client.get(&url).bearer_auth(&admin).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let text = r.text().await.unwrap();
    assert!(text.contains("craft_server_connections_total"), "{text}");
    assert!(text.contains("craft_server_auth_failures_total"), "{text}");
    ts.shutdown().await;
}

#[tokio::test]
async fn hello_negotiates_version_and_capabilities() {
    let ts = TestServer::start(Options::default()).await;
    let conn = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    // incompatible version ranges
    let err = conn
        .call(
            "client.hello",
            json!({"client": {"client_type": "web", "version": "9"}, "protocol": {"min": 2, "max": 3}}),
        )
        .await
        .unwrap_err();
    assert_eq!(code(&err), -32011);
    assert_eq!(kind(&err), "unsupported_protocol_version");
    assert!(err["data"]["details"]["server"]["max"].is_number());
    // a range containing ours negotiates down to it
    let ok = conn
        .call(
            "client.hello",
            json!({
                "client": {"client_type": "web", "version": "9"},
                "protocol": {"min": 1, "max": 5},
                "capabilities": ["streaming", "no.such.capability", "artifact.read"],
            }),
        )
        .await
        .unwrap();
    assert_eq!(ok["protocol_version"], 1);
    let caps: Vec<&str> = ok["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c.as_str())
        .collect();
    assert_eq!(
        caps,
        vec!["streaming"],
        "intersection with the server's offer: {caps:?}"
    );
    assert!(ok["server"]["methods"].as_array().unwrap().len() > 50);
    // required server capabilities that are not offered
    let err = conn
        .call(
            "client.hello",
            json!({
                "client": {"client_type": "web", "version": "9"},
                "protocol": {"min": 1, "max": 1},
                "required_server_capabilities": ["artifact.read"],
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(code(&err), -32009);
    // the request meta must agree with the negotiated version
    let resp = conn
        .call_meta("system.health", json!({}), json!({"protocol_version": 2}))
        .await;
    assert_eq!(code(&resp["error"]), -32011);
    ts.shutdown().await;
}

#[tokio::test]
async fn capability_and_grant_gating() {
    let ts = TestServer::start(Options::default()).await;
    // Admin token but capability not negotiated: -32009.
    let conn = ts.ws_client(&[]).await;
    let err = conn
        .call("transcript.get", json!({"session_id": "ses_x"}))
        .await
        .unwrap_err();
    assert_eq!(code(&err), -32009, "capability not negotiated");
    assert_eq!(err["data"]["details"]["capability"], "transcript.read");
    // Capability negotiated but the token lacks the grant: -32002.
    let token = ts.token(&[]).await;
    let narrow = Conn::websocket(&ts.ws_url(), Some(&token)).await.unwrap();
    hello(&narrow, &["transcript.read"]).await;
    let err = narrow
        .call("transcript.get", json!({"session_id": "ses_x"}))
        .await
        .unwrap_err();
    assert_eq!(code(&err), -32002, "grant missing");
    // Methods without a backing service answer the structured not-implemented error.
    let conn2 = ts.ws_client(&["trace.read", "replay.create"]).await;
    let err = conn2
        .call("artifact.get", json!({"artifact_id": "art_x"}))
        .await
        .unwrap_err();
    assert_eq!(code(&err), -32009);
    assert_eq!(err["data"]["details"]["not_implemented"], true);
    ts.shutdown().await;
}
