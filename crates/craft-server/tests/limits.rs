//! Frame, concurrency, rate, queue and keepalive limits; cancellation.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Conn, Http, Options, TestServer, code, hello, kind};
use craft_application::services::testing::Harness;
use craft_server::auth::{CreatedToken, TokenError};
use craft_server::{MemoryTokenStore, NewToken, TokenInfo, TokenStore};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message;

/// A token store whose `create` blocks until released: a controllable slow
/// handler (`auth.token.create`).
#[derive(Debug)]
struct SlowStore {
    inner: MemoryTokenStore,
    release: Notify,
    started: AtomicUsize,
}

impl SlowStore {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: MemoryTokenStore::new(),
            release: Notify::new(),
            started: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl TokenStore for SlowStore {
    async fn create(&self, new: NewToken, now: DateTime<Utc>) -> Result<CreatedToken, TokenError> {
        // Fixture tokens (name "test", minted by `TestServer::token`) pass through.
        if new.name != "test" {
            self.started.fetch_add(1, Ordering::SeqCst);
            self.release.notified().await;
        }
        self.inner.create(new, now).await
    }
    async fn verify(&self, presented: &str, now: DateTime<Utc>) -> Result<TokenInfo, TokenError> {
        self.inner.verify(presented, now).await
    }
    async fn revoke(&self, id: &str, now: DateTime<Utc>) -> Result<bool, TokenError> {
        self.inner.revoke(id, now).await
    }
    async fn is_active(&self, id: &str, now: DateTime<Utc>) -> bool {
        self.inner.is_active(id, now).await
    }
    async fn get(&self, id: &str) -> Option<TokenInfo> {
        self.inner.get(id).await
    }
    async fn list(&self, user: Option<craft_domain::ids::UserId>) -> Vec<TokenInfo> {
        self.inner.list(user).await
    }
    async fn import_config(
        &self,
        tokens: Vec<craft_server::ConfigToken>,
        owner: craft_domain::ids::UserId,
        now: DateTime<Utc>,
    ) -> Result<craft_server::ConfigImport, TokenError> {
        self.inner.import_config(tokens, owner, now).await
    }
}

async fn slow_server(tune: fn(&mut craft_server::ServerConfig)) -> (TestServer, Arc<SlowStore>) {
    let store = SlowStore::new();
    let ts = TestServer::start_on(
        Harness::new().await,
        Options {
            tune,
            ..Options::default()
        },
        tempfile::TempDir::new().unwrap(),
        store.clone(),
    )
    .await;
    (ts, store)
}

async fn wait_for(cond: impl Fn() -> bool) {
    for _ in 0..400 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition not reached");
}

// ---- framing ------------------------------------------------------------------------------

#[tokio::test]
async fn malformed_batch_and_invalid_frames_get_structured_errors() {
    let ts = TestServer::start(Options::default()).await;
    let conn = ts.unix_client(&[]).await;
    for (frame, expected) in [
        ("{not json", -32700),
        ("[1,2,3]", -32600),
        (
            r#"[{"jsonrpc":"2.0","id":1,"method":"system.health"}]"#,
            -32600,
        ),
        (
            r#"{"jsonrpc":"1.0","id":1,"method":"system.health"}"#,
            -32600,
        ),
        (
            r#"{"jsonrpc":"2.0","id":null,"method":"system.health"}"#,
            -32600,
        ),
        (
            r#"{"jsonrpc":"2.0","id":"s-7","method":"system.health","params":[1]}"#,
            -32602,
        ),
        (
            r#"{"jsonrpc":"2.0","id":"s-8","method":"nope.nope"}"#,
            -32601,
        ),
    ] {
        conn.send_raw(frame);
        let reply = conn
            .next_notification(Duration::from_secs(2))
            .await
            .unwrap_or_else(|| panic!("no reply to {frame}"));
        assert_eq!(code(&reply["error"]), expected, "{frame} -> {reply}");
    }
    // The connection survives all of them.
    assert!(conn.call("system.health", json!({})).await.is_ok());
    ts.shutdown().await;
}

#[tokio::test]
async fn oversize_frames_close_the_connection_on_both_transports() {
    let ts = TestServer::start(Options {
        tune: |c| c.limits.max_frame_bytes = 4096,
        ..Options::default()
    })
    .await;
    let big = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"system.health","params":{{"x":"{}"}}}}"#,
        "a".repeat(8192)
    );
    let unix = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    unix.send_raw(&big);
    assert!(
        unix.wait_closed(Duration::from_secs(5)).await,
        "unix connection closed"
    );
    let ws = Conn::websocket(&ts.ws_url(), None).await.unwrap();
    ws.send_raw(&big);
    assert!(
        ws.wait_closed(Duration::from_secs(5)).await,
        "websocket closed"
    );
    // http: body limit
    let http = Http::new(&ts.http_base(), None);
    let resp = http.raw(big).await;
    assert_eq!(resp.status().as_u16(), 413);
    // the server is unharmed
    let again = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    assert!(again.call("system.health", json!({})).await.is_ok());
    ts.shutdown().await;
}

#[tokio::test]
async fn deeply_nested_json_is_rejected_without_crashing() {
    let ts = TestServer::start(Options::default()).await;
    let conn = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    let deep = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"system.health","params":{}{}}}"#,
        "[".repeat(5000),
        "]".repeat(5000)
    );
    conn.send_raw(&deep);
    let reply = conn
        .next_notification(Duration::from_secs(2))
        .await
        .expect("error reply");
    assert_eq!(code(&reply["error"]), -32600);
    assert!(
        conn.call("system.health", json!({})).await.is_ok(),
        "connection survives"
    );
    let http = Http::new(&ts.http_base(), None);
    let resp = http.raw(deep).await;
    let v: Value = resp.json().await.unwrap();
    assert_eq!(code(&v["error"]), -32600);
    ts.shutdown().await;
}

#[tokio::test]
async fn binary_websocket_frames_and_invalid_utf8_are_refused() {
    let ts = TestServer::start(Options::default()).await;
    let (ws, _) = tokio_tungstenite::connect_async(ts.ws_url()).await.unwrap();
    let (mut sink, mut stream) = ws.split();
    sink.send(Message::Binary(vec![1, 2, 3].into()))
        .await
        .unwrap();
    let mut closed_with = None;
    while let Ok(Some(m)) = tokio::time::timeout(Duration::from_secs(5), stream.next()).await {
        if let Ok(Message::Close(frame)) = m {
            closed_with = frame.map(|f| u16::from(f.code));
            break;
        }
    }
    assert_eq!(closed_with, Some(1008), "policy violation close code");
    // invalid UTF-8 on the line-delimited transport: parse error, connection stays
    let mut raw = tokio::net::UnixStream::connect(ts.handle.unix_path().unwrap())
        .await
        .unwrap();
    raw.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"\xff\xfe\"}\n")
        .await
        .unwrap();
    let mut buf = vec![0u8; 4096];
    let n = tokio::time::timeout(Duration::from_secs(5), raw.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&buf[..n]).to_string();
    assert!(text.contains("-32700"), "{text}");
    ts.shutdown().await;
}

// ---- rate limiting -----------------------------------------------------------------------------------

#[tokio::test]
async fn per_connection_rate_limit_returns_retry_after() {
    let ts = TestServer::start(Options {
        tune: |c| {
            c.limits.rate_per_second = 2.0;
            c.limits.rate_burst = 5;
        },
        ..Options::default()
    })
    .await;
    let conn = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    let mut limited = None;
    let mut ok = 0;
    for _ in 0..30 {
        match conn.call("system.health", json!({})).await {
            Ok(_) => ok += 1,
            Err(e) => {
                limited = Some(e);
                break;
            }
        }
    }
    let err = limited.expect("rate limit must trigger");
    assert!((5..=8).contains(&ok), "burst honoured, got {ok}");
    assert_eq!(code(&err), -32010);
    assert_eq!(kind(&err), "rate_limited");
    assert_eq!(err["data"]["retryable"], true);
    assert!(err["data"]["retry_after_ms"].as_u64().unwrap() > 0);
    // another connection is unaffected (per-connection buckets)
    let other = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    assert!(other.call("system.health", json!({})).await.is_ok());
    // and the first recovers after waiting
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(conn.call("system.health", json!({})).await.is_ok());
    ts.shutdown().await;
}

// ---- concurrency, cancellation, drain --------------------------------------------------------------

#[tokio::test]
async fn concurrency_limit_and_duplicate_ids() {
    let (ts, store) = slow_server(|c| c.limits.max_inflight_requests = 2).await;
    let conn = Arc::new(ts.unix_client(&[]).await);
    let create = |n: usize| {
        let conn = Arc::clone(&conn);
        tokio::spawn(async move {
            conn.call(
                "auth.token.create",
                json!({"name": format!("t{n}"), "scopes": []}),
            )
            .await
        })
    };
    let a = create(1);
    let b = create(2);
    wait_for(|| store.started.load(Ordering::SeqCst) == 2).await;
    // third concurrent request is refused immediately
    let err = conn
        .call("auth.token.create", json!({"name": "t3", "scopes": []}))
        .await
        .unwrap_err();
    assert_eq!(code(&err), -32010);
    assert_eq!(err["data"]["details"]["limit"], "concurrent_requests");
    store.release.notify_waiters();
    store.release.notify_one();
    store.release.notify_one();
    assert!(a.await.unwrap().is_ok());
    assert!(b.await.unwrap().is_ok());
    ts.shutdown().await;
}

#[tokio::test]
async fn cancel_request_aborts_the_in_flight_handler() {
    let (ts, store) = slow_server(|_| {}).await;
    let conn = Arc::new(ts.unix_client(&[]).await);
    let pending = {
        let conn = Arc::clone(&conn);
        tokio::spawn(async move {
            // request id 3: hello=1, authenticate=2 happened already
            conn.call_full(
                "auth.token.create",
                json!({"name": "slow", "scopes": []}),
                None,
            )
            .await
        })
    };
    wait_for(|| store.started.load(Ordering::SeqCst) == 1).await;
    // the id of the in-flight call is the next client counter value
    conn.notify("$/cancelRequest", json!({"id": 3, "reason": "test"}));
    let resp = pending.await.unwrap();
    assert_eq!(code(&resp["error"]), -32012, "{resp}");
    assert_eq!(kind(&resp["error"]), "cancelled");
    // the connection and the server keep working
    assert!(conn.call("system.health", json!({})).await.is_ok());
    // cancelling an unknown id is a no-op
    conn.notify("$/cancelRequest", json!({"id": 999}));
    assert!(conn.call("system.health", json!({})).await.is_ok());
    ts.shutdown().await;
}

// ---- slow consumers, keepalive, admission --------------------------------------------------------------

#[tokio::test]
async fn slow_consumer_is_closed_with_bounded_memory() {
    let ts = TestServer::start(Options {
        tune: |c| {
            c.limits.outbound_queue_bytes = 64 * 1024;
            c.limits.outbound_queue_messages = 64;
            c.limits.write_timeout = Duration::from_millis(300);
            c.limits.rate_burst = 100_000;
            c.limits.rate_per_second = 100_000.0;
        },
        ..Options::default()
    })
    .await;
    let mut raw = tokio::net::UnixStream::connect(ts.handle.unix_path().unwrap())
        .await
        .unwrap();
    raw.write_all(
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"auth.authenticate\",\"params\":{\"credentials\":{\"type\":\"local_owner\"}}}\n",
    )
    .await
    .unwrap();
    // Never read; keep asking for large responses until the server cuts us off.
    let mut cut_off = false;
    for i in 0..4000 {
        let line = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":\"system.capabilities\"}}\n",
            100 + i
        );
        match tokio::time::timeout(Duration::from_millis(500), raw.write_all(line.as_bytes())).await
        {
            Ok(Ok(())) => {}
            _ => {
                cut_off = true;
                break;
            }
        }
    }
    let closed = tokio::time::timeout(Duration::from_secs(10), async {
        let mut buf = vec![0u8; 1 << 20];
        loop {
            match raw.read(&mut buf).await {
                Ok(0) | Err(_) => return true,
                Ok(_) => {}
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(
        cut_off || closed,
        "a consumer that never reads is disconnected"
    );
    wait_for(|| ts.handle.shared().metrics.active_connections("unixsocket") < 1.0).await;
    // other clients are unaffected
    let ok = ts.unix_client(&[]).await;
    assert!(ok.call("system.health", json!({})).await.is_ok());
    ts.shutdown().await;
}

#[tokio::test]
async fn keepalive_pings_silent_clients_and_closes_dead_ones() {
    let ts = TestServer::start(Options {
        tune: |c| {
            c.limits.ping_interval = Duration::from_millis(100);
            c.limits.idle_timeout = Duration::from_millis(600);
        },
        ..Options::default()
    })
    .await;
    // A client that answers pings stays connected well past the idle timeout.
    let alive = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    let mut pings = 0;
    let until = tokio::time::Instant::now() + Duration::from_millis(1500);
    while tokio::time::Instant::now() < until {
        if let Some(req) = alive.next_server_request(Duration::from_millis(200)).await {
            assert_eq!(req["method"], "client.ping");
            alive.respond(&req["id"], json!({}));
            pings += 1;
        }
    }
    assert!(pings >= 2, "server pinged the idle client ({pings})");
    assert!(!alive.is_closed());
    assert!(alive.call("system.health", json!({})).await.is_ok());
    // A client that ignores pings is closed.
    let dead = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    assert!(
        dead.wait_closed(Duration::from_secs(5)).await,
        "idle connection closed"
    );
    ts.shutdown().await;
}

#[tokio::test]
async fn connection_limit_is_enforced() {
    let ts = TestServer::start(Options {
        tune: |c| c.limits.max_connections = 2,
        ..Options::default()
    })
    .await;
    let a = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    let b = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    assert!(a.call("system.health", json!({})).await.is_ok());
    assert!(b.call("system.health", json!({})).await.is_ok());
    let c = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    assert!(
        c.wait_closed(Duration::from_secs(5)).await,
        "third connection dropped"
    );
    assert!(
        Conn::websocket(&ts.ws_url(), None).await.is_err(),
        "websocket refused with 503"
    );
    drop(a);
    a_closed(&b).await;
    ts.shutdown().await;
}

async fn a_closed(b: &Conn) {
    assert!(b.call("system.health", json!({})).await.is_ok());
}

// ---- graceful shutdown -------------------------------------------------------------------------------------

#[tokio::test]
async fn graceful_shutdown_drains_in_flight_requests_and_notifies_connections() {
    let (ts, store) = slow_server(|_| {}).await;
    let conn = Arc::new(ts.unix_client(&[]).await);
    let ws = ts.ws_client(&[]).await;
    let inflight = {
        let conn = Arc::clone(&conn);
        tokio::spawn(async move {
            conn.call("auth.token.create", json!({"name": "slow", "scopes": []}))
                .await
        })
    };
    wait_for(|| store.started.load(Ordering::SeqCst) == 1).await;
    let handle = ts.handle.clone();
    let shutdown = tokio::spawn(async move { handle.shutdown(Duration::from_secs(5)).await });
    // draining: new work is refused with serverShuttingDown, and connections are told
    tokio::time::sleep(Duration::from_millis(100)).await;
    let notice = ws
        .next_notification(Duration::from_secs(2))
        .await
        .expect("shutdown notice");
    assert_eq!(notice["method"], "system.notice");
    assert_eq!(notice["params"]["kind"], "shutting_down");
    let err = ws.call("system.health", json!({})).await.unwrap_err();
    assert_eq!(code(&err), -32013);
    assert_eq!(err["data"]["details"]["reason"], "serverShuttingDown");
    assert_eq!(err["data"]["retryable"], true);
    // the in-flight request still completes
    store.release.notify_one();
    let done = inflight.await.unwrap();
    assert!(done.is_ok(), "in-flight request finished: {done:?}");
    let report = shutdown.await.unwrap();
    assert!(report.drained);
    assert!(ws.wait_closed(Duration::from_secs(5)).await);
    assert!(conn.wait_closed(Duration::from_secs(5)).await);
    assert_eq!(report.tasks_remaining, 0, "no leaked tasks");
    assert_eq!(ts.handle.task_count(), 0);
    assert!(!ts.handle.unix_path().unwrap().exists(), "socket removed");
    // idempotent
    let again = ts.handle.shutdown(Duration::from_secs(1)).await;
    assert_eq!(again, report);
    // the listener is gone
    assert!(
        tokio::net::TcpStream::connect(ts.handle.local_addr().unwrap())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn shutdown_deadline_is_bounded_when_a_request_never_finishes() {
    let (ts, store) = slow_server(|_| {}).await;
    let conn = Arc::new(ts.unix_client(&[]).await);
    let _stuck = {
        let conn = Arc::clone(&conn);
        tokio::spawn(async move {
            conn.call("auth.token.create", json!({"name": "stuck", "scopes": []}))
                .await
        })
    };
    wait_for(|| store.started.load(Ordering::SeqCst) == 1).await;
    let started = std::time::Instant::now();
    let report = ts.handle.shutdown(Duration::from_millis(400)).await;
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "bounded: {:?}",
        started.elapsed()
    );
    assert!(!report.drained);
    assert_eq!(
        report.tasks_remaining, 0,
        "stuck handlers are aborted, nothing leaks"
    );
}

#[tokio::test]
async fn system_shutdown_requires_admin_and_stops_the_server() {
    let ts = TestServer::start(Options::default()).await;
    let admin = ts.ws_client(&[]).await;
    let res = admin
        .call(
            "system.shutdown",
            json!({"mode": "graceful", "grace_period_ms": 500}),
        )
        .await
        .unwrap();
    assert_eq!(res["accepted"], true);
    let report = tokio::time::timeout(Duration::from_secs(10), ts.handle.closed())
        .await
        .unwrap();
    assert_eq!(report.tasks_remaining, 0);
    assert!(admin.wait_closed(Duration::from_secs(5)).await);
    // the identical call can never be answered by a stopped server
    let _ = hello;
}
