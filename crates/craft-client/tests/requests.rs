//! Request multiplexing, timeouts, cancellation, idempotency and retries.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use craft_client::{CallOptions, Client, ClientError, CorrelationIdGenerator, RetryPolicy};
use craft_protocol::error::{ErrorData, ErrorKind};
use craft_protocol::ids::{CorrelationId, IdempotencyKey};
use craft_protocol::jsonrpc::RpcError;
use craft_protocol::methods::{
    Empty, Request, SessionCreateParams, SessionGetParams, SessionIdParams,
};
use serde_json::json;
use std::future::IntoFuture;
use support::{Action, FakeServer, eventually, fast_options, snapshot_json, within};

fn session_json(id: &str) -> serde_json::Value {
    let mut session = snapshot_json(0)["session"].clone();
    session["id"] = json!(id);
    json!({ "session": session })
}

async fn connect(options: craft_client::ConnectOptions) -> Client {
    within(5, Client::connect(options)).await.unwrap()
}

#[tokio::test]
async fn sixty_four_concurrent_requests_correlate_despite_reordering() {
    let (server, endpoint) = FakeServer::memory();
    // Later requests are answered first: the delay shrinks as the index grows.
    server.on("session.get", |req| {
        let id = req.params.as_ref().unwrap()["session_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let n: u64 = id.trim_start_matches("ses_").parse().unwrap();
        Action::After(
            Duration::from_millis(80 - n),
            Box::new(Action::Reply(session_json(&id))),
        )
    });
    let client = connect(fast_options(endpoint)).await;
    let mut handles = Vec::new();
    for n in 0..64u64 {
        let client = client.clone();
        handles.push(tokio::spawn(async move {
            let params: SessionGetParams =
                serde_json::from_value(json!({"session_id": format!("ses_{n}")})).unwrap();
            let result = client.sessions().get(params).await.unwrap();
            (n, result.session.id.to_string())
        }));
    }
    for handle in handles {
        let (n, id) = within(10, handle).await.unwrap();
        assert_eq!(
            id,
            format!("ses_{n}"),
            "response must match its own request"
        );
    }
    assert_eq!(client.stats().pending_requests, 0, "no pending entry leaks");
    client.close().await;
}

#[tokio::test]
async fn request_timeout_cancels_and_frees_the_slot() {
    let (server, endpoint) = FakeServer::memory();
    server.on("system.health", |_| Action::Silence);
    let options = fast_options(endpoint)
        .with_request_timeout(Duration::from_millis(100))
        .with_retry(RetryPolicy::none());
    let client = connect(options).await;
    let error = within(5, client.system().health()).await.unwrap_err();
    assert!(error.is_timeout(), "{error:?}");
    assert_eq!(client.stats().pending_requests, 0);
    // The server was told to stop working on it.
    let id = server.requests("system.health")[0].id.clone();
    assert!(
        eventually(Duration::from_secs(2), || {
            server
                .notifications("$/cancelRequest")
                .iter()
                .any(|n| n.params.as_ref().unwrap()["id"] == serde_json::to_value(&id).unwrap())
        })
        .await
    );
    client.close().await;
}

#[tokio::test]
async fn dropping_the_request_future_sends_cancel_and_frees_the_slot() {
    let (server, endpoint) = FakeServer::memory();
    server.on("system.health", |_| Action::Silence);
    let client = connect(fast_options(endpoint)).await;
    {
        let call = client.system().health();
        let abandoned = tokio::time::timeout(Duration::from_millis(50), call.into_future()).await;
        assert!(abandoned.is_err(), "the server never answers");
    }
    assert_eq!(client.stats().pending_requests, 0);
    assert!(
        eventually(Duration::from_secs(2), || {
            !server.notifications("$/cancelRequest").is_empty()
        })
        .await
    );
    client.close().await;
}

#[tokio::test]
async fn explicit_cancel_sends_cancel_request_and_ignores_late_answer() {
    let (server, endpoint) = FakeServer::memory();
    server.on("system.health", |_| {
        Action::After(
            Duration::from_millis(150),
            Box::new(Action::Reply(json!({"status": "ok", "uptime_secs": 9}))),
        )
    });
    let client = connect(fast_options(endpoint)).await;
    let pending = within(
        5,
        client.start(Request::SystemHealth(Empty {}), CallOptions::default()),
    )
    .await
    .unwrap();
    let id = pending.id().clone();
    assert_eq!(client.stats().pending_requests, 1);
    pending.cancel();
    assert_eq!(client.stats().pending_requests, 0);
    assert!(
        eventually(Duration::from_secs(2), || {
            server
                .notifications("$/cancelRequest")
                .iter()
                .any(|n| n.params.as_ref().unwrap()["id"] == serde_json::to_value(&id).unwrap())
        })
        .await
    );
    // The late response is ignored and the connection keeps working.
    tokio::time::sleep(Duration::from_millis(200)).await;
    server.on("system.health", |_| Action::Default);
    assert_eq!(client.system().health().await.unwrap().uptime_secs, 1);
    client.close().await;
}

#[tokio::test]
async fn keyed_retry_reuses_the_idempotency_key() {
    let (server, endpoint) = FakeServer::memory();
    let attempts = Arc::new(AtomicUsize::new(0));
    let counter = attempts.clone();
    server.on("session.create", move |_| {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            Action::Fail(RpcError::from_kind(ErrorKind::Unavailable, "starting up"))
        } else {
            Action::Reply(session_json("ses_created"))
        }
    });
    let client = connect(fast_options(endpoint)).await;
    let done = within(
        5,
        client.call_detailed(
            Request::SessionCreate(SessionCreateParams::default()),
            CallOptions::default(),
        ),
    )
    .await
    .unwrap();
    assert_eq!(done.attempts, 2);
    let requests = server.requests("session.create");
    assert_eq!(requests.len(), 2);
    let keys: Vec<_> = requests
        .iter()
        .map(|r| r.meta.as_ref().unwrap().idempotency_key.clone())
        .collect();
    assert!(keys[0].is_some(), "keyed methods get a generated key");
    assert_eq!(keys[0], keys[1], "the SAME key is reused on retry");
    assert_eq!(keys[0], done.idempotency_key);
    // Different logical calls get different keys.
    let _ = client
        .sessions()
        .create(SessionCreateParams::default())
        .await;
    let last = server.requests("session.create").pop().unwrap();
    assert_ne!(last.meta.unwrap().idempotency_key, keys[0]);
    client.close().await;
}

#[tokio::test]
async fn caller_supplied_idempotency_key_is_used_verbatim() {
    let (server, endpoint) = FakeServer::memory();
    server.on("session.create", |_| {
        Action::Reply(session_json("ses_created"))
    });
    let client = connect(fast_options(endpoint)).await;
    let key = IdempotencyKey::new("my-key-1").unwrap();
    let correlation = CorrelationId::new("my-correlation").unwrap();
    client
        .sessions()
        .create(SessionCreateParams::default())
        .idempotency_key(key.clone())
        .correlation_id(correlation.clone())
        .await
        .unwrap();
    let meta = server.requests("session.create")[0].meta.clone().unwrap();
    assert_eq!(meta.idempotency_key, Some(key));
    assert_eq!(meta.correlation_id, Some(correlation));
    client.close().await;
}

#[tokio::test]
async fn keyed_calls_without_a_key_are_never_retried() {
    let (server, endpoint) = FakeServer::memory();
    server.on("session.create", |_| {
        Action::Fail(RpcError::from_kind(ErrorKind::Unavailable, "overloaded"))
    });
    let options = fast_options(endpoint).with_auto_idempotency_keys(false);
    let client = connect(options).await;
    let error = client
        .sessions()
        .create(SessionCreateParams::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), Some(ErrorKind::Unavailable));
    assert_eq!(
        server.requests("session.create").len(),
        1,
        "a non-idempotent call without a key must not be retried"
    );
    assert!(
        server.requests("session.create")[0]
            .meta
            .as_ref()
            .unwrap()
            .idempotency_key
            .is_none()
    );
    client.close().await;
}

#[tokio::test]
async fn read_only_and_natural_calls_retry_transient_errors() {
    let (server, endpoint) = FakeServer::memory();
    let reads = Arc::new(AtomicUsize::new(0));
    let r = reads.clone();
    server.on("system.health", move |_| {
        if r.fetch_add(1, Ordering::SeqCst) < 2 {
            Action::Fail(RpcError::from_kind(ErrorKind::DatabaseFailure, "locked"))
        } else {
            Action::Reply(json!({"status": "ok", "uptime_secs": 5}))
        }
    });
    let natural = Arc::new(AtomicUsize::new(0));
    let n = natural.clone();
    server.on("session.archive", move |_| {
        if n.fetch_add(1, Ordering::SeqCst) == 0 {
            Action::Fail(RpcError::from_kind(ErrorKind::Unavailable, "draining"))
        } else {
            Action::Reply(session_json("ses_1"))
        }
    });
    let client = connect(fast_options(endpoint)).await;
    assert_eq!(client.system().health().await.unwrap().uptime_secs, 5);
    assert_eq!(server.requests("system.health").len(), 3);
    let archived = client
        .sessions()
        .archive(SessionIdParams {
            session_id: "ses_1".parse().unwrap(),
        })
        .await
        .unwrap();
    assert_eq!(archived.session.id.as_str(), "ses_1");
    assert_eq!(server.requests("session.archive").len(), 2);
    client.close().await;
}

#[tokio::test]
async fn permanent_and_dangerous_errors_are_not_retried() {
    let (server, endpoint) = FakeServer::memory();
    server.on("system.health", |_| {
        Action::Fail(RpcError::from_kind(ErrorKind::Validation, "bad"))
    });
    // A server that (wrongly) flags a tool failure as retryable: the SDK
    // still refuses, because tool failures may be destructive to repeat.
    server.on("system.info", |_| {
        Action::Fail(
            RpcError::from_kind(ErrorKind::ToolFailure, "tool exploded").with_retryable(true),
        )
    });
    let client = connect(fast_options(endpoint)).await;
    assert!(client.system().health().await.is_err());
    assert_eq!(server.requests("system.health").len(), 1);
    assert!(client.system().info().await.is_err());
    assert_eq!(server.requests("system.info").len(), 1);
    client.close().await;
}

#[tokio::test]
async fn retry_after_is_honoured_as_a_minimum_delay() {
    let (server, endpoint) = FakeServer::memory();
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    server.on("system.health", move |_| {
        if h.fetch_add(1, Ordering::SeqCst) == 0 {
            let error = RpcError::from_kind(ErrorKind::RateLimited, "slow down");
            let data = ErrorData::new(ErrorKind::RateLimited).with_retry_after_ms(150);
            Action::Fail(error.with_error_data(&data))
        } else {
            Action::Reply(json!({"status": "ok", "uptime_secs": 1}))
        }
    });
    let client = connect(fast_options(endpoint)).await;
    let started = tokio::time::Instant::now();
    client.system().health().await.unwrap();
    assert!(started.elapsed() >= Duration::from_millis(150));
    client.close().await;
}

#[tokio::test]
async fn structured_server_errors_are_never_flattened() {
    let (server, endpoint) = FakeServer::memory();
    server.on("session.get", |_| {
        Action::Fail(
            RpcError::from_kind(ErrorKind::NotFound, "no such session")
                .with_details(json!({"resource": "session", "id": "ses_x"})),
        )
    });
    let client = connect(fast_options(endpoint)).await;
    let error = client
        .sessions()
        .get(serde_json::from_value::<SessionGetParams>(json!({"session_id": "ses_x"})).unwrap())
        .await
        .unwrap_err();
    let ClientError::Rpc(rpc) = &error else {
        panic!("expected Rpc, got {error:?}");
    };
    assert_eq!(rpc.code.as_i64(), -32004);
    assert_eq!(rpc.kind(), ErrorKind::NotFound);
    assert!(!rpc.is_retryable());
    assert_eq!(
        rpc.error_data().unwrap().details.unwrap(),
        json!({"resource": "session", "id": "ses_x"})
    );
    client.close().await;
}

#[tokio::test]
async fn result_that_violates_the_schema_is_a_protocol_error() {
    let (server, endpoint) = FakeServer::memory();
    server.on("system.health", |_| {
        Action::Reply(json!({"unexpected": true}))
    });
    let client = connect(fast_options(endpoint)).await;
    let error = client.system().health().await.unwrap_err();
    assert!(matches!(error, ClientError::Protocol(_)), "{error:?}");
    client.close().await;
}

#[tokio::test]
async fn custom_correlation_id_generator_is_used() {
    let (server, endpoint) = FakeServer::memory();
    let counter = Arc::new(AtomicUsize::new(0));
    let c = counter.clone();
    let generator = CorrelationIdGenerator::new(move || {
        CorrelationId::new(format!("cor-{}", c.fetch_add(1, Ordering::SeqCst))).unwrap()
    });
    let client = connect(fast_options(endpoint).with_correlation_ids(generator)).await;
    client.system().health().await.unwrap();
    let id = server.requests("system.health")[0]
        .meta
        .as_ref()
        .unwrap()
        .correlation_id
        .clone()
        .unwrap();
    assert!(id.as_str().starts_with("cor-"));
    client.close().await;
}

#[tokio::test]
async fn in_flight_requests_fail_when_the_connection_drops() {
    let (server, endpoint) = FakeServer::memory();
    server.on("system.health", |_| Action::Disconnect);
    let options = fast_options(endpoint).with_retry(RetryPolicy::none());
    let client = connect(options).await;
    let error = within(5, client.system().health()).await.unwrap_err();
    assert!(matches!(error, ClientError::Transport(_)), "{error:?}");
    assert!(error.is_retryable());
    assert_eq!(client.stats().pending_requests, 0);
    client.close().await;
}

#[tokio::test]
async fn calls_wait_for_reconnection_and_then_succeed() {
    let (server, endpoint) = FakeServer::memory();
    let client = connect(fast_options(endpoint)).await;
    server.drop_connections();
    // Issued while (or just before) the client reconnects.
    let health = within(5, client.system().health()).await.unwrap();
    assert_eq!(health.uptime_secs, 1);
    assert_eq!(server.connection_count(), 2);
    client.close().await;
}

#[tokio::test]
async fn api_call_builder_applies_timeout() {
    let (server, endpoint) = FakeServer::memory();
    server.on("system.health", |_| Action::Silence);
    let client = connect(fast_options(endpoint).with_retry(RetryPolicy::none())).await;
    let started = tokio::time::Instant::now();
    let error = client
        .system()
        .health()
        .timeout(Duration::from_millis(80))
        .await
        .unwrap_err();
    assert!(error.is_timeout());
    assert!(started.elapsed() < Duration::from_secs(2));
    client.close().await;
}
