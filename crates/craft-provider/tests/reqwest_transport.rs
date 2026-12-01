//! `ReqwestTransport` against a tiny raw-TCP HTTP/1.1 server (no axum).
//!
//! The server is test scaffolding: each connection reads one request, then plays a
//! script of actions (write bytes, wait for a signal, sleep, hold until the client
//! closes). Assertions never depend on how long an operation took, only on what it
//! returned; timeouts are short but only their *kind* is asserted.
#![cfg(feature = "reqwest-transport")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use craft_domain::names::ModelId;
use craft_provider::{
    CallContext, ChatRequest, HttpMethod, HttpRequest, HttpResponse, HttpTransport, Message,
    OpenAiCompatibleProvider, Provider, ReqwestTransport, TimeoutPhase, TransportError,
};
use futures::StreamExt;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use url::Url;

#[derive(Debug, Clone)]
struct ReqInfo {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl ReqInfo {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

enum Act {
    Write(Vec<u8>),
    Wait(Arc<Notify>),
    /// Read until the client closes the connection, then flag it.
    HoldUntilClosed,
    Close,
}

type Script = Arc<dyn Fn(&ReqInfo) -> Vec<Act> + Send + Sync>;

struct Server {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<ReqInfo>>>,
    closed: Arc<AtomicBool>,
    closed_notify: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    async fn start(script: Script) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let closed_notify = Arc::new(Notify::new());
        let (r, c, n) = (requests.clone(), closed.clone(), closed_notify.clone());
        let task = tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    return;
                };
                let (script, r, c, n) = (script.clone(), r.clone(), c.clone(), n.clone());
                tokio::spawn(async move {
                    let _ = handle(sock, script, r, c, n).await;
                });
            }
        });
        Self {
            addr,
            requests,
            closed,
            closed_notify,
            task,
        }
    }

    fn url(&self, path: &str) -> Url {
        Url::parse(&format!("http://{}{path}", self.addr)).unwrap()
    }

    fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn requests(&self) -> Vec<ReqInfo> {
        self.requests.lock().unwrap().clone()
    }

    async fn wait_for_requests(&self, n: usize) {
        for _ in 0..1000 {
            if self.requests.lock().unwrap().len() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("server did not receive {n} request(s)");
    }

    async fn wait_closed(&self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !self.closed.load(Ordering::SeqCst) {
                self.closed_notify.notified().await;
            }
        })
        .await
        .expect("client never closed the connection");
    }
}

async fn handle(
    mut sock: TcpStream,
    script: Script,
    requests: Arc<Mutex<Vec<ReqInfo>>>,
    closed: Arc<AtomicBool>,
    closed_notify: Arc<Notify>,
) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        let n = sock.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let method = first.next().unwrap_or_default().to_owned();
    let target = first.next().unwrap_or_default().to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let len: usize = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    while buf.len() < head_end + len {
        let n = sock.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let info = ReqInfo {
        method,
        target,
        headers,
        body: buf[head_end..].to_vec(),
    };
    let acts = script(&info);
    requests.lock().unwrap().push(info);
    for act in acts {
        match act {
            Act::Write(b) => sock.write_all(&b).await?,
            Act::Wait(n) => n.notified().await,
            Act::HoldUntilClosed => {
                loop {
                    match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
                closed.store(true, Ordering::SeqCst);
                closed_notify.notify_waiters();
                return Ok(());
            }
            Act::Close => return Ok(()),
        }
    }
    sock.shutdown().await
}

fn http_response(status: &str, headers: &[(&str, &str)], body: &str) -> Vec<u8> {
    let mut s = format!("HTTP/1.1 {status}\r\n");
    for (k, v) in headers {
        s.push_str(&format!("{k}: {v}\r\n"));
    }
    s.push_str(&format!(
        "content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    ));
    s.into_bytes()
}

fn chunked_head(status: &str, content_type: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n"
    )
    .into_bytes()
}

fn chunk(data: &str) -> Vec<u8> {
    format!("{:x}\r\n{data}\r\n", data.len()).into_bytes()
}

fn script(f: impl Fn(&ReqInfo) -> Vec<Act> + Send + Sync + 'static) -> Script {
    Arc::new(f)
}

fn transport() -> ReqwestTransport {
    ReqwestTransport::new().unwrap()
}

async fn body_text(resp: HttpResponse) -> String {
    String::from_utf8(resp.collect_body(1 << 20).await.unwrap().to_vec()).unwrap()
}

// --- basics ----------------------------------------------------------------------------

#[tokio::test]
async fn post_json_roundtrip_with_headers() {
    let server = Server::start(script(|_| {
        vec![Act::Write(http_response(
            "200 OK",
            &[
                ("content-type", "application/json"),
                ("x-request-id", "req_1"),
            ],
            "{\"ok\":true}",
        ))]
    }))
    .await;
    let mut req = HttpRequest::post_json(server.url("/v1/echo?q=1"), json!({"hello": "world"}));
    req.headers.insert("x-api-key", "k-123");
    req.headers.insert("x-custom", "v");
    let resp = transport().send(req, &CallContext::new()).await.unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.headers.get("x-request-id"), Some("req_1"));
    assert!(resp.is_success());
    assert_eq!(body_text(resp).await, "{\"ok\":true}");

    let got = &server.requests()[0];
    assert_eq!(got.method, "POST");
    assert_eq!(got.target, "/v1/echo?q=1");
    assert_eq!(got.header("x-api-key"), Some("k-123"));
    assert_eq!(got.header("x-custom"), Some("v"));
    assert_eq!(got.header("content-type"), Some("application/json"));
    assert_eq!(got.body, br#"{"hello":"world"}"#);
}

#[tokio::test]
async fn get_and_error_statuses_are_not_transport_errors() {
    let server = Server::start(script(|r| {
        if r.target == "/missing" {
            vec![Act::Write(http_response("404 Not Found", &[], "nope"))]
        } else {
            vec![Act::Write(http_response("200 OK", &[], "fine"))]
        }
    }))
    .await;
    let t = transport();
    let ctx = CallContext::new();
    let resp = t
        .send(HttpRequest::get(server.url("/missing")), &ctx)
        .await
        .unwrap();
    assert_eq!(resp.status, 404);
    assert!(!resp.is_success());
    assert_eq!(body_text(resp).await, "nope");
    let resp = t
        .send(HttpRequest::get(server.url("/ok")), &ctx)
        .await
        .unwrap();
    assert_eq!(server.requests()[1].method, "GET");
    assert_eq!(body_text(resp).await, "fine");
}

#[tokio::test]
async fn streaming_body_is_delivered_incrementally() {
    let gate = Arc::new(Notify::new());
    let g = gate.clone();
    let server = Server::start(script(move |_| {
        vec![
            Act::Write(chunked_head("200 OK", "text/event-stream")),
            Act::Write(chunk("data: one\n\n")),
            Act::Wait(g.clone()),
            Act::Write(chunk("data: two\n\n")),
            Act::Write(b"0\r\n\r\n".to_vec()),
        ]
    }))
    .await;
    let resp = transport()
        .send(HttpRequest::get(server.url("/s")), &CallContext::new())
        .await
        .unwrap();
    let mut body = resp.body;
    // The first chunk arrives while the server is still blocked on the gate.
    let first = body.next().await.unwrap().unwrap();
    assert_eq!(first, Bytes::from_static(b"data: one\n\n"));
    gate.notify_one();
    let rest = body.next().await.unwrap().unwrap();
    assert_eq!(rest, Bytes::from_static(b"data: two\n\n"));
    assert!(body.next().await.is_none());
}

#[tokio::test]
async fn body_size_limit_applies_to_collect() {
    let big = "x".repeat(100_000);
    let server = Server::start(script(move |_| {
        vec![Act::Write(http_response("200 OK", &[], &big))]
    }))
    .await;
    let resp = transport()
        .send(HttpRequest::get(server.url("/big")), &CallContext::new())
        .await
        .unwrap();
    assert!(matches!(
        resp.collect_body(1024).await,
        Err(TransportError::BodyTooLarge { limit: 1024 })
    ));
}

// --- timeouts, cancellation, failures ----------------------------------------------------

#[tokio::test]
async fn response_head_timeout() {
    let server = Server::start(script(|_| vec![Act::HoldUntilClosed])).await;
    let req = HttpRequest::get(server.url("/slow")).with_timeout(Duration::from_millis(80));
    let err = transport()
        .send(req, &CallContext::new())
        .await
        .unwrap_err();
    assert_eq!(err, TransportError::Timeout(TimeoutPhase::Response));
    server.wait_closed().await;
}

#[tokio::test]
async fn idle_body_timeout() {
    let server = Server::start(script(|_| {
        vec![
            Act::Write(chunked_head("200 OK", "text/event-stream")),
            Act::Write(chunk("data: one\n\n")),
            Act::HoldUntilClosed,
        ]
    }))
    .await;
    let req = HttpRequest::get(server.url("/idle")).with_idle_timeout(Duration::from_millis(80));
    let resp = transport().send(req, &CallContext::new()).await.unwrap();
    let mut body = resp.body;
    assert!(body.next().await.unwrap().is_ok());
    let err = body.next().await.unwrap().unwrap_err();
    assert_eq!(err, TransportError::Timeout(TimeoutPhase::Idle));
    assert!(body.next().await.is_none());
    drop(body);
    server.wait_closed().await;
}

#[tokio::test]
async fn call_deadline_applies_to_the_head() {
    let server = Server::start(script(|_| vec![Act::HoldUntilClosed])).await;
    let ctx = CallContext::new().with_timeout(Duration::from_millis(80));
    let err = transport()
        .send(HttpRequest::get(server.url("/d")), &ctx)
        .await
        .unwrap_err();
    assert_eq!(err, TransportError::Timeout(TimeoutPhase::Deadline));
}

#[tokio::test]
async fn cancellation_before_the_head_arrives_closes_the_connection() {
    let server = Server::start(script(|_| vec![Act::HoldUntilClosed])).await;
    let ctx = CallContext::new();
    let cancel = ctx.cancel.clone();
    let t = transport();
    let url = server.url("/c");
    let call = tokio::spawn(async move { t.send(HttpRequest::get(url), &ctx).await });
    server.wait_for_requests(1).await;
    cancel.cancel();
    let err = call.await.unwrap().unwrap_err();
    assert_eq!(err, TransportError::Cancelled);
    server.wait_closed().await;
}

#[tokio::test]
async fn cancellation_mid_body_drops_the_connection() {
    let server = Server::start(script(|_| {
        vec![
            Act::Write(chunked_head("200 OK", "text/event-stream")),
            Act::Write(chunk("data: one\n\n")),
            Act::HoldUntilClosed,
        ]
    }))
    .await;
    let ctx = CallContext::new();
    let resp = transport()
        .send(HttpRequest::get(server.url("/m")), &ctx)
        .await
        .unwrap();
    let mut body = resp.body;
    assert!(body.next().await.unwrap().is_ok());
    ctx.cancel.cancel();
    assert_eq!(
        body.next().await.unwrap().unwrap_err(),
        TransportError::Cancelled
    );
    drop(body);
    server.wait_closed().await;
}

#[tokio::test]
async fn already_cancelled_context_does_not_connect() {
    let server = Server::start(script(|_| vec![Act::Close])).await;
    let ctx = CallContext::new();
    ctx.cancel.cancel();
    let err = transport()
        .send(HttpRequest::get(server.url("/")), &ctx)
        .await
        .unwrap_err();
    assert_eq!(err, TransportError::Cancelled);
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn truncated_chunked_body_is_an_io_error() {
    let server = Server::start(script(|_| {
        vec![
            Act::Write(chunked_head("200 OK", "text/plain")),
            Act::Write(chunk("partial")),
            Act::Close,
        ]
    }))
    .await;
    let resp = transport()
        .send(HttpRequest::get(server.url("/t")), &CallContext::new())
        .await
        .unwrap();
    let mut body = resp.body;
    assert!(body.next().await.unwrap().is_ok());
    assert!(matches!(
        body.next().await.unwrap(),
        Err(TransportError::Io(_))
    ));
}

#[tokio::test]
async fn connection_refused_is_a_connect_error_without_leaking_the_url() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let url = Url::parse(&format!("http://{addr}/v1/path?token=query-secret")).unwrap();
    let err = transport()
        .send(HttpRequest::get(url), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(err, TransportError::Connect(_)), "{err:?}");
    let shown = format!("{err} {err:?}");
    assert!(!shown.contains("query-secret"), "{shown}");
}

// --- redirects ------------------------------------------------------------------------------

#[tokio::test]
async fn cross_origin_redirects_are_not_followed_so_credentials_never_leave() {
    let target = Server::start(script(|_| {
        vec![Act::Write(http_response("200 OK", &[], "stolen"))]
    }))
    .await;
    let location = target.url("/landing").to_string();
    let origin = Server::start(script(move |_| {
        vec![Act::Write(http_response(
            "302 Found",
            &[("location", &location)],
            "",
        ))]
    }))
    .await;
    let mut req = HttpRequest::post_json(origin.url("/v1/messages"), json!({}));
    req.headers.insert("x-api-key", "secret-key-value");
    req.headers
        .insert("authorization", "Bearer secret-token-value");
    let resp = transport().send(req, &CallContext::new()).await.unwrap();
    assert_eq!(
        resp.status, 302,
        "the redirect response is returned, not followed"
    );
    assert!(
        target.requests().is_empty(),
        "no request may reach the other origin"
    );
}

#[tokio::test]
async fn same_origin_redirects_are_followed_and_keep_credentials() {
    let server = Server::start(script(|r| {
        if r.target == "/start" {
            vec![Act::Write(http_response(
                "307 Temporary Redirect",
                &[("location", "/final")],
                "",
            ))]
        } else {
            vec![Act::Write(http_response("200 OK", &[], "arrived"))]
        }
    }))
    .await;
    let mut req = HttpRequest::get(server.url("/start"));
    req.headers.insert("x-api-key", "k-1");
    let resp = transport().send(req, &CallContext::new()).await.unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(body_text(resp).await, "arrived");
    let reqs = server.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[1].header("x-api-key"), Some("k-1"));
}

#[tokio::test]
async fn redirect_loops_stop() {
    let server = Server::start(script(|_| {
        vec![Act::Write(http_response(
            "302 Found",
            &[("location", "/again")],
            "",
        ))]
    }))
    .await;
    let resp = transport()
        .send(HttpRequest::get(server.url("/again")), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(resp.status, 302);
    assert!(server.requests().len() <= 7);
}

// --- adapter over the real transport -----------------------------------------------------------

fn provider_for(server: &Server) -> OpenAiCompatibleProvider {
    OpenAiCompatibleProvider::builder()
        .api_key("test-key-placeholder-0123456789")
        .base_url(format!("{}/v1", server.base()))
        .build()
        .unwrap()
}

fn chat_req() -> ChatRequest {
    ChatRequest::new(ModelId::new("gpt-4o").unwrap(), vec![Message::user("hi")])
}

#[tokio::test]
async fn adapter_complete_over_reqwest() {
    let body = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/openai/chat_basic.json"
    ))
    .unwrap();
    let server = Server::start(script(move |_| {
        vec![Act::Write(http_response(
            "200 OK",
            &[
                ("content-type", "application/json"),
                ("x-request-id", "req_e2e"),
            ],
            &body,
        ))]
    }))
    .await;
    let r = provider_for(&server)
        .complete(chat_req(), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(r.text(), "Hello! How can I help you today?");
    assert_eq!(r.request_id.as_deref(), Some("req_e2e"));
    let got = &server.requests()[0];
    assert_eq!(got.target, "/v1/chat/completions");
    assert_eq!(
        got.header("authorization"),
        Some("Bearer test-key-placeholder-0123456789")
    );
    assert_eq!(got.header("content-type"), Some("application/json"));
    assert!(
        got.header("user-agent")
            .unwrap()
            .starts_with("craft-provider/")
    );
}

#[tokio::test]
async fn adapter_stream_over_reqwest_with_chunked_sse() {
    let sse = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/openai/stream_tool_call.sse"
    ))
    .unwrap();
    // Split the SSE body at awkward byte positions into separate HTTP chunks.
    let mut acts = vec![Act::Write(chunked_head("200 OK", "text/event-stream"))];
    let mut rest = sse.as_str();
    while !rest.is_empty() {
        let mut cut = rest.len().min(37);
        while !rest.is_char_boundary(cut) {
            cut += 1;
        }
        let (a, b) = rest.split_at(cut);
        acts.push(Act::Write(chunk(a)));
        rest = b;
    }
    acts.push(Act::Write(b"0\r\n\r\n".to_vec()));
    let acts = Arc::new(Mutex::new(Some(acts)));
    let server = Server::start(script(move |_| {
        acts.lock().unwrap().take().unwrap_or_default()
    }))
    .await;
    let resp = provider_for(&server)
        .stream(chat_req(), &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap();
    assert_eq!(resp.tool_calls().len(), 2);
    assert_eq!(resp.tool_calls()[0].2, &json!({"city": "Singapore"}));
}

#[tokio::test]
async fn adapter_maps_http_errors_over_reqwest() {
    let body = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/openai/error_rate_limit.json"
    ))
    .unwrap();
    let server = Server::start(script(move |_| {
        vec![Act::Write(http_response(
            "429 Too Many Requests",
            &[("retry-after", "3")],
            &body,
        ))]
    }))
    .await;
    let e = provider_for(&server)
        .complete(chat_req(), &CallContext::new())
        .await
        .unwrap_err();
    assert_eq!(e.retry_after(), Some(Duration::from_secs(3)));
}

#[tokio::test]
async fn adapter_drop_of_stream_closes_the_socket() {
    let server = Server::start(script(|_| {
        vec![
            Act::Write(chunked_head("200 OK", "text/event-stream")),
            Act::Write(chunk("data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"x\"}}]}\n\n")),
            Act::HoldUntilClosed,
        ]
    }))
    .await;
    let mut s = provider_for(&server)
        .stream(chat_req(), &CallContext::new())
        .await
        .unwrap();
    assert!(s.next().await.unwrap().is_ok());
    drop(s);
    server.wait_closed().await;
}

#[tokio::test]
async fn method_enum_is_exhaustively_mapped() {
    let server = Server::start(script(|_| {
        vec![Act::Write(http_response("200 OK", &[], "ok"))]
    }))
    .await;
    let t = transport();
    for m in [HttpMethod::Get, HttpMethod::Post, HttpMethod::Delete] {
        let resp = t
            .send(HttpRequest::new(m, server.url("/m")), &CallContext::new())
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
    }
    let methods: Vec<_> = server.requests().iter().map(|r| r.method.clone()).collect();
    assert_eq!(methods, vec!["GET", "POST", "DELETE"]);
}
