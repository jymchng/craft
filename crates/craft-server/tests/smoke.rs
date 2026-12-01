//! Smoke test of the foundation: real sockets, hello, authentication.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{Conn, Http, Options, TestServer, code, hello, kind};
use serde_json::json;

#[tokio::test]
async fn unix_socket_hello_authenticate_health() {
    let ts = TestServer::start(Options::default()).await;
    let conn = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    let h = conn.call("system.health", json!({})).await.unwrap();
    assert_eq!(h["status"], "ok");
    // Before authentication only public methods work.
    let err = conn.call("system.info", json!({})).await.unwrap_err();
    assert_eq!(code(&err), -32001);
    let hello = hello(&conn, &["streaming"]).await;
    assert_eq!(hello["protocol_version"], 1);
    let auth = conn
        .call(
            "auth.authenticate",
            json!({"credentials": {"type": "local_owner"}}),
        )
        .await
        .unwrap();
    assert!(
        auth["principal"]["user_id"]
            .as_str()
            .unwrap()
            .starts_with("usr_")
    );
    let info = conn.call("system.info", json!({})).await.unwrap();
    assert_eq!(info["server_name"], "craft");
    ts.shutdown().await;
}

#[tokio::test]
async fn http_requires_token_and_websocket_works() {
    let ts = TestServer::start(Options::default()).await;
    let anon = Http::new(&ts.http_base(), None);
    assert!(anon.call("system.health", json!({})).await.is_ok());
    let (status, body) = anon.call_full("system.info", json!({}), None).await;
    assert_eq!(status, 401);
    assert_eq!(kind(&body["error"]), "authentication");
    let token = ts.token(&["admin"]).await;
    let authed = Http::new(&ts.http_base(), Some(&token));
    assert!(authed.call("system.info", json!({})).await.is_ok());
    let ws = ts.ws_client(&["streaming"]).await;
    assert!(ws.call("system.info", json!({})).await.is_ok());
    ts.shutdown().await;
}
