//! The Streamable HTTP transport against an in-process fake (axum over the
//! same scriptable `FakeServer`): JSON and SSE responses, progress, session
//! ids, protocol version header, session expiry, stream resumption with
//! `Last-Event-ID`, credentials in headers and refused cross-origin
//! redirects.
#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use common::*;
use craft_mcp::testing::{Behavior, FakeScript, FakeServer, FakeTool, Out};
use craft_mcp::{CallOptions, HttpSpec, McpClient, McpError, NamedValue, TransportSpec};
use craft_observability::Secret;
use futures::stream::{self, Stream};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const SESSION: &str = "session-abc";

#[derive(Default)]
struct Seen {
    auth: std::sync::Mutex<Vec<String>>,
    versions: std::sync::Mutex<Vec<String>>,
    hits: AtomicUsize,
}

struct Fake {
    server: FakeServer,
    expire: AtomicBool,
    deletes: AtomicUsize,
    parked: std::sync::Mutex<Option<Value>>,
    seen: Seen,
}

type Shared = Arc<Fake>;

fn record(seen: &Seen, headers: &HeaderMap) {
    seen.hits.fetch_add(1, Ordering::SeqCst);
    if let Some(a) = headers.get(header::AUTHORIZATION) {
        seen.auth
            .lock()
            .unwrap()
            .push(a.to_str().unwrap_or_default().to_owned());
    }
    if let Some(v) = headers.get("mcp-protocol-version") {
        seen.versions
            .lock()
            .unwrap()
            .push(v.to_str().unwrap_or_default().to_owned());
    }
}

fn sse(events: impl Stream<Item = Result<Event, Infallible>> + Send + 'static) -> Response {
    Sse::new(events).into_response()
}

/// Forward the fake's output until the response to `id` (included).
fn until_response(
    rx: mpsc::Receiver<Out>,
    id: Value,
) -> impl Stream<Item = Result<Event, Infallible>> {
    stream::unfold((rx, false), move |(mut rx, done)| {
        let id = id.clone();
        async move {
            if done {
                return None;
            }
            match rx.recv().await? {
                Out::Json(v) => {
                    let last = v.get("id") == Some(&id) && v.get("method").is_none();
                    Some((Ok(Event::default().data(v.to_string())), (rx, last)))
                }
                Out::Raw(_) | Out::Exit(_) => None,
            }
        }
    })
}

async fn mcp_post(State(fake): State<Shared>, headers: HeaderMap, body: Bytes) -> Response {
    record(&fake.seen, &headers);
    let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let method = msg
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if method != "initialize" {
        if fake.expire.load(Ordering::SeqCst) {
            return StatusCode::NOT_FOUND.into_response();
        }
        if headers.get("mcp-session-id").and_then(|v| v.to_str().ok()) != Some(SESSION) {
            return StatusCode::BAD_REQUEST.into_response();
        }
    }
    let Some(id) = msg.get("id").cloned() else {
        let (tx, _rx) = mpsc::channel(8);
        fake.server.handle(msg, tx).await;
        return StatusCode::ACCEPTED.into_response();
    };
    let (tx, mut rx) = mpsc::channel(64);
    let tool = msg
        .pointer("/params/name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    {
        let fake = Arc::clone(&fake);
        tokio::spawn(async move { fake.server.handle(msg, tx).await });
    }
    if method == "tools/call" && tool == "parked" {
        // Answer later: prime the stream with an event id and close it.
        let mut response = None;
        while let Some(Out::Json(v)) = rx.recv().await {
            if v.get("id") == Some(&id) {
                response = Some(v);
                break;
            }
        }
        *fake.parked.lock().unwrap() = response;
        let events = stream::iter([Ok(Event::default()
            .id("ev1")
            .retry(Duration::from_millis(50))
            .comment("primed"))]);
        return sse(events);
    }
    if method == "tools/call" {
        return sse(until_response(rx, id));
    }
    while let Some(out) = rx.recv().await {
        if let Out::Json(v) = out
            && v.get("id") == Some(&id)
        {
            let mut resp = axum::Json(v).into_response();
            if method == "initialize" {
                resp.headers_mut()
                    .insert("mcp-session-id", SESSION.parse().unwrap());
            }
            return resp;
        }
    }
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

async fn mcp_get(State(fake): State<Shared>, headers: HeaderMap) -> Response {
    record(&fake.seen, &headers);
    let resuming = headers.get("last-event-id").and_then(|v| v.to_str().ok()) == Some("ev1");
    match fake.parked.lock().unwrap().take() {
        Some(v) if resuming => sse(stream::iter([Ok(Event::default()
            .id("ev2")
            .data(v.to_string()))])),
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
}

async fn mcp_delete(State(fake): State<Shared>) -> StatusCode {
    fake.deletes.fetch_add(1, Ordering::SeqCst);
    StatusCode::OK
}

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

async fn start(script: FakeScript) -> (Shared, String) {
    let fake = Arc::new(Fake {
        server: FakeServer::new(script),
        expire: AtomicBool::new(false),
        deletes: AtomicUsize::new(0),
        parked: std::sync::Mutex::new(None),
        seen: Seen::default(),
    });
    let router = Router::new()
        .route("/mcp", post(mcp_post).get(mcp_get).delete(mcp_delete))
        .with_state(Arc::clone(&fake));
    let base = serve(router).await;
    (fake, base)
}

fn spec(url: &str) -> TransportSpec {
    TransportSpec::Http(HttpSpec {
        url: url.parse().unwrap(),
        headers: vec![
            NamedValue::plain("X-Client", "craft-test"),
            NamedValue::secret(
                "Authorization",
                Secret::new("Bearer test-token-value".into()),
            ),
        ],
        connect_timeout: Duration::from_secs(5),
    })
}

async fn connect_http(url: &str) -> Result<McpClient, McpError> {
    let logs = logs();
    McpClient::connect(
        &spec(url),
        options(&logs, limits()),
        Duration::from_secs(10),
    )
    .await
}

fn opts() -> CallOptions {
    CallOptions {
        timeout: Duration::from_secs(10),
        cancel: CancellationToken::new(),
        progress: None,
    }
}

#[tokio::test]
async fn handshake_discovery_and_calls_over_json_and_sse() {
    let script = FakeScript {
        page_size: Some(1),
        ..FakeScript::with_tools(vec![
            FakeTool::new("echo", Behavior::Echo),
            FakeTool::new("work", Behavior::Progress { steps: 2 }),
        ])
    };
    let (fake, base) = start(script).await;
    let client = connect_http(&format!("{base}/mcp")).await.unwrap();
    assert_eq!(client.protocol_version(), "2025-11-25");
    let tools = client.list_tools().await.unwrap();
    assert_eq!(tools.len(), 2);

    let r = client
        .call_tool("echo", json!({"text": "over http"}), opts())
        .await
        .unwrap();
    assert_eq!(r.content[0]["text"], "over http");

    let (tx, mut rx) = mpsc::channel(8);
    let r = client
        .call_tool(
            "work",
            json!({}),
            CallOptions {
                progress: Some(tx),
                ..opts()
            },
        )
        .await
        .unwrap();
    assert_eq!(r.content[0]["text"], "done");
    assert!(rx.try_recv().is_ok(), "progress over SSE");

    // Credentials and the negotiated version travel in headers.
    assert!(
        fake.seen
            .auth
            .lock()
            .unwrap()
            .iter()
            .all(|a| a == "Bearer test-token-value")
    );
    assert!(!fake.seen.versions.lock().unwrap().is_empty());
    assert!(
        fake.seen
            .versions
            .lock()
            .unwrap()
            .iter()
            .all(|v| v == "2025-11-25")
    );

    client.close(Duration::from_secs(2)).await;
    assert_eq!(
        fake.deletes.load(Ordering::SeqCst),
        1,
        "session terminated with DELETE"
    );
}

#[tokio::test]
async fn an_interrupted_stream_is_resumed_with_last_event_id() {
    let (_fake, base) = start(FakeScript::with_tools(vec![FakeTool::new(
        "parked",
        Behavior::Echo,
    )]))
    .await;
    let client = connect_http(&format!("{base}/mcp")).await.unwrap();
    let r = client
        .call_tool("parked", json!({"text": "later"}), opts())
        .await
        .unwrap();
    assert_eq!(r.content[0]["text"], "later");
    client.close(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn an_expired_session_closes_the_connection() {
    let (fake, base) = start(FakeScript::default()).await;
    let client = connect_http(&format!("{base}/mcp")).await.unwrap();
    fake.expire.store(true, Ordering::SeqCst);
    let err = client
        .call_tool("echo", json!({"text": "x"}), opts())
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Closed(_)), "{err}");
    let reason = tokio::time::timeout(Duration::from_secs(5), client.closed())
        .await
        .unwrap();
    assert!(reason.contains("session"), "{reason}");
}

#[tokio::test]
async fn errors_are_reported_without_hanging() {
    // Nothing listens on this port.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let err = connect_http(&format!("http://{addr}/mcp"))
        .await
        .unwrap_err();
    assert!(matches!(err, McpError::Connect(_)), "{err}");
    // A 404 before any session is a plain failure.
    let (_fake, base) = start(FakeScript::default()).await;
    let err = connect_http(&format!("{base}/elsewhere"))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, McpError::Connect(m) if m.contains("404")),
        "{err}"
    );
}

#[tokio::test]
async fn redirects_to_another_origin_are_not_followed() {
    // The "other origin" records whether it ever received the credential.
    let other = Arc::new(Seen::default());
    let other_router = Router::new().route(
        "/mcp",
        post({
            let other = Arc::clone(&other);
            move |headers: HeaderMap| {
                let other = Arc::clone(&other);
                async move {
                    record(&other, &headers);
                    StatusCode::OK
                }
            }
        }),
    );
    let other_base = serve(other_router).await;
    let target = format!("{other_base}/mcp");
    let redirecting = Router::new().route(
        "/mcp",
        post(move || {
            let target = target.clone();
            async move { (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, target)]) }
        })
        .get(|| async { StatusCode::METHOD_NOT_ALLOWED }),
    );
    let base = serve(redirecting).await;
    let err = connect_http(&format!("{base}/mcp")).await.unwrap_err();
    assert!(
        matches!(&err, McpError::Connect(m) if m.contains("redirect")),
        "{err}"
    );
    assert_eq!(
        other.hits.load(Ordering::SeqCst),
        0,
        "the redirect was followed"
    );
    assert!(other.auth.lock().unwrap().is_empty());
    // The error text never contains the credential.
    assert!(!err.to_string().contains("test-token-value"));
}

#[tokio::test]
async fn same_origin_routes_still_work_with_get_unsupported() {
    // GET returns 405: the optional listening stream is skipped silently.
    let (fake, base) = start(FakeScript::default()).await;
    let client = connect_http(&format!("{base}/mcp")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    client.ping().await.unwrap();
    assert!(fake.seen.hits.load(Ordering::SeqCst) >= 3);
    client.close(Duration::from_secs(1)).await;
}
