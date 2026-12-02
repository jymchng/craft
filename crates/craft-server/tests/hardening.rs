//! Server hardening: the two shutdown phases, managed shutdown, configured
//! tokens, `auth.token.list`, and the per-connection authentication failure
//! cap.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{Conn, Options, TestServer, code, hello};
use craft_application::services::testing::Harness;
use craft_application::services::{Services, SessionPatch};
use craft_domain::ids::SessionId;
use craft_observability::Secret;
use craft_server::{ConfigToken, MemoryTokenStore, Server, ServerConfig, TokenStore};
use serde_json::{Value, json};

/// A fake configured token (never a real credential shape).
const CONFIGURED: &str = "test-token-configured-in-the-server-test";

/// Emits `n` durable events on the session (`session.updated`).
async fn bump(ts: &TestServer, session: &SessionId, n: usize, tag: &str) {
    for i in 0..n {
        ts.services
            .sessions
            .update(
                &ts.harness.owner,
                session,
                SessionPatch {
                    title: Some(format!("{tag}-{i}")),
                    ..SessionPatch::default()
                },
            )
            .await
            .unwrap();
    }
}

async fn head_of(ts: &TestServer, session: &SessionId) -> u64 {
    ts.harness
        .ctx
        .ports
        .events
        .last_sequence(session)
        .await
        .unwrap()
        .unwrap()
        .get()
}

/// Highest `through_sequence` of the batches received within `wait`.
async fn covered(conn: &Conn, wait: Duration) -> u64 {
    let mut through = 0;
    while let Some(b) = conn.next_batch(wait).await {
        through = through.max(b["through_sequence"].as_u64().unwrap());
    }
    through
}

#[tokio::test]
async fn subscriptions_keep_delivering_while_draining_and_flush_before_close() {
    let ts = TestServer::start(Options::default()).await;
    let session = ts.harness.seed_session("drain").await.id;
    let conn = ts.unix_client(&[]).await;
    conn.call(
        "session.subscribe",
        json!({"session_id": session.to_string()}),
    )
    .await
    .unwrap();
    assert!(covered(&conn, Duration::from_millis(200)).await >= 1);

    // Phase one: nothing new is accepted, the client is told.
    let drain = ts.handle.begin_drain();
    assert_eq!(drain.connections_notified, 1);
    assert_eq!(ts.handle.begin_drain(), drain, "idempotent");
    assert!(ts.handle.is_draining());
    let err = conn.call("system.health", json!({})).await.unwrap_err();
    assert_eq!(code(&err), -32013);

    // Events committed while draining are still delivered live (the relay
    // polls the outbox on its own schedule: allow it a few seconds).
    bump(&ts, &session, 3, "draining").await;
    let head = head_of(&ts, &session).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut seen = 0;
    while seen < head && tokio::time::Instant::now() < deadline {
        if let Some(b) = conn.next_batch(Duration::from_millis(200)).await {
            seen = seen.max(b["through_sequence"].as_u64().unwrap());
        }
    }
    assert_eq!(
        seen, head,
        "the subscription keeps delivering while the server drains"
    );
    assert!(!conn.is_closed());

    // Events committed right before the close reach the client before its
    // connection closes: the relay is drained and the bridge flushes.
    bump(&ts, &session, 5, "final").await;
    let report = ts.handle.close(Duration::from_secs(5)).await;
    assert!(report.subscriptions_flushed, "{report:?}");
    assert_eq!(report.tasks_remaining, 0);
    assert!(conn.wait_closed(Duration::from_secs(5)).await);
    let head = head_of(&ts, &session).await;
    assert_eq!(
        covered(&conn, Duration::from_millis(200)).await,
        head,
        "every committed event was delivered before the connection closed"
    );
    // Idempotent, and `shutdown` after `close` returns the same report.
    assert_eq!(ts.handle.close(Duration::from_secs(1)).await, report);
    assert_eq!(ts.handle.shutdown(Duration::from_secs(1)).await, report);
}

#[tokio::test]
async fn a_managed_shutdown_only_drains_until_the_embedder_closes() {
    let harness = Harness::new().await;
    let dir = tempfile::TempDir::new().unwrap();
    let services = Services::new(Arc::clone(&harness.ctx));
    let mut config =
        ServerConfig::loopback_ephemeral().with_unix(dir.path().join("sock").join("craft.sock"));
    config.limits.auth_failure_delay = Duration::from_millis(20);
    let handle = Server::builder()
        .services(services)
        .config(config)
        .managed_shutdown(true)
        .build()
        .unwrap()
        .serve()
        .await
        .unwrap();
    let conn = Conn::unix(handle.unix_path().unwrap()).await.unwrap();
    hello(&conn, &[]).await;
    conn.call(
        "auth.authenticate",
        json!({"credentials": {"type": "local_owner"}}),
    )
    .await
    .unwrap();
    let res = conn
        .call("system.shutdown", json!({"grace_period_ms": 500}))
        .await
        .unwrap();
    assert_eq!(res["accepted"], true);
    let grace = tokio::time::timeout(Duration::from_secs(5), handle.shutdown_requested())
        .await
        .expect("the embedder is told");
    assert_eq!(grace, Duration::from_millis(500));
    // Drained but not closed: the embedder decides when.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(handle.is_draining());
    assert!(!conn.is_closed());
    let report = handle.close(Duration::from_secs(5)).await;
    assert_eq!(report.tasks_remaining, 0);
    assert!(conn.wait_closed(Duration::from_secs(5)).await);
    assert!(!handle.unix_path().unwrap().exists());
}

#[tokio::test]
async fn configured_tokens_authenticate_as_the_owner_and_listing_shows_metadata_only() {
    let harness = Harness::new().await;
    let tokens: Arc<dyn TokenStore> = Arc::new(MemoryTokenStore::new());
    let services = Services::new(Arc::clone(&harness.ctx));
    let handle = Server::builder()
        .services(services)
        .config(ServerConfig::loopback_ephemeral())
        .token_store(Arc::clone(&tokens))
        .config_tokens(vec![ConfigToken {
            reference: "server.auth.token".to_owned(),
            secret: Secret::new(CONFIGURED.to_owned()),
        }])
        .build()
        .unwrap()
        .serve()
        .await
        .unwrap();
    let ws = format!("ws://{}/ws", handle.local_addr().unwrap());
    let admin = Conn::websocket(&ws, Some(CONFIGURED)).await.unwrap();
    hello(&admin, &[]).await;
    let minted = admin
        .call(
            "auth.token.create",
            json!({"name": "reader", "scopes": ["transcript.read"]}),
        )
        .await
        .unwrap();
    let secret = minted["token"].as_str().unwrap().to_owned();

    let listed = admin.call("auth.token.list", json!({})).await.unwrap();
    let all: &Vec<Value> = listed["tokens"].as_array().unwrap();
    assert_eq!(all.len(), 2, "{listed}");
    let sources: Vec<&str> = all.iter().map(|t| t["source"].as_str().unwrap()).collect();
    assert!(sources.contains(&"config") && sources.contains(&"api"));
    let text = listed.to_string();
    assert!(
        !text.contains(CONFIGURED) && !text.contains(&secret),
        "{text}"
    );
    assert!(!text.contains("digest") && !text.contains("salt"), "{text}");

    // A non-admin token sees only its user's tokens (here: the same owner),
    // and another user's filter shows nothing.
    let reader = Conn::websocket(&ws, Some(&secret)).await.unwrap();
    hello(&reader, &[]).await;
    let own = reader.call("auth.token.list", json!({})).await.unwrap();
    assert_eq!(own["tokens"].as_array().unwrap().len(), 2);
    let other = reader
        .call(
            "auth.token.list",
            json!({"user_id": craft_domain::ids::UserId::new().to_string()}),
        )
        .await
        .unwrap();
    assert!(other["tokens"].as_array().unwrap().is_empty());

    // Revoked tokens are listed only on request.
    let token_id = minted["token_id"].clone();
    admin
        .call("auth.token.revoke", json!({"token_id": token_id}))
        .await
        .unwrap();
    assert!(reader.wait_closed(Duration::from_secs(5)).await);
    let active = admin.call("auth.token.list", json!({})).await.unwrap();
    assert_eq!(active["tokens"].as_array().unwrap().len(), 1);
    let everything = admin
        .call("auth.token.list", json!({"include_inactive": true}))
        .await
        .unwrap();
    let revoked = everything["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["token_id"] == token_id)
        .unwrap();
    assert!(revoked["revoked_at"].is_string());
    handle.shutdown(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn a_connection_that_keeps_failing_to_authenticate_is_closed() {
    let ts = TestServer::start(Options::default()).await;
    let conn = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    let limit = ts
        .handle
        .shared()
        .config
        .limits
        .max_auth_failures_per_connection;
    for _ in 0..limit {
        let err = conn
            .call(
                "auth.authenticate",
                json!({"credentials": {"type": "api_token", "token": "test-token-wrong"}}),
            )
            .await
            .unwrap_err();
        assert_eq!(code(&err), -32001);
        assert!(!conn.is_closed(), "within the budget the connection stays");
    }
    let _ = conn
        .call(
            "auth.authenticate",
            json!({"credentials": {"type": "api_token", "token": "test-token-wrong"}}),
        )
        .await;
    assert!(
        conn.wait_closed(Duration::from_secs(5)).await,
        "one failure too many closes the connection"
    );
    // A fresh connection may authenticate normally.
    let ok = ts.unix_client(&[]).await;
    assert!(ok.call("system.health", json!({})).await.is_ok());
    ts.shutdown().await;
}
