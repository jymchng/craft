//! The HTTP side of the server: accept loop, connections, request conversion and
//! response playback.
//!
//! # Task ownership
//!
//! * One **supervisor** task owns the listener and a [`JoinSet`] with one task per
//!   connection. Nothing else is ever spawned: response bodies are polled by hyper inside
//!   the connection task, scripted delays are plain `tokio::time` waits.
//! * `stop` (graceful) makes the supervisor drop the listener (releasing the port) and
//!   every connection call `graceful_shutdown` (idle keep-alive connections close,
//!   in-flight exchanges finish).
//! * `hard` (forceful) cancels every scripted wait and aborts the remaining connection
//!   tasks.
//! * Dropping the supervisor's `JoinHandle` is not enough to stop it; the handle
//!   ([`MockedProviderServer`](super::MockedProviderServer)) aborts it explicitly, and a
//!   `JoinSet` aborts its tasks when it is dropped.
//!
//! # Request flow
//!
//! 1. Read the full request body (bounded). *Arrival order* is the order in which complete
//!    requests reach the engine's single critical section.
//! 2. [`MockEngine::handle`](crate::common::MockEngine::handle) records, matches and
//!    selects the response (no `.await` inside).
//! 3. Play the [`ResponseSpec`]: head delay, failure, buffered body or streamed body.

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use bytes::Bytes;
use craft_provider::Headers;
use futures::stream;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::state::{ExchangeGuard, ExchangeLog, ExchangeOutcome, TaskMonitor};
use crate::common::{
    Handled, IncomingRequest, MockEngine, MockError, PlayContext, Played, ResponseBody,
    ResponseKind, StepPlayer, StreamGuard, wait_for_head,
};

/// State shared by the supervisor, the connections and the public handle.
pub(crate) struct Shared {
    pub engine: MockEngine,
    pub log: Arc<ExchangeLog>,
    pub tasks: TaskMonitor,
    pub addr: SocketAddr,
    pub stop: CancellationToken,
    pub hard: CancellationToken,
    pub max_request_body: usize,
    pub unmatched_status: u16,
    pub accept_errors: AtomicUsize,
    /// TCP connections accepted so far.
    pub connections_accepted: AtomicUsize,
}

/// What the supervisor observed while it ran.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SupervisorReport {
    /// Connection tasks that had to be aborted at the end of the grace period.
    pub connections_aborted: usize,
    /// Connection tasks that panicked (a panicking response function).
    pub connection_panics: usize,
    /// `accept()` failures (for example file-descriptor exhaustion).
    pub accept_errors: usize,
}

impl SupervisorReport {
    fn note(&mut self, joined: Result<(), tokio::task::JoinError>) {
        if let Err(e) = joined {
            if e.is_panic() {
                self.connection_panics += 1;
            } else {
                self.connections_aborted += 1;
            }
        }
    }
}

/// The service error that makes hyper close the connection without a response.
#[derive(Debug)]
pub(crate) struct Aborted;

impl fmt::Display for Aborted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("connection aborted by the mock server script")
    }
}

impl std::error::Error for Aborted {}

/// Accepts connections until `stop`/`hard`, then drains. See the module docs.
pub(crate) async fn supervise(listener: TcpListener, shared: Arc<Shared>) -> SupervisorReport {
    let _alive = shared.tasks.token();
    let mut set: JoinSet<()> = JoinSet::new();
    let mut report = SupervisorReport::default();
    loop {
        tokio::select! {
            biased;
            () = shared.hard.cancelled() => break,
            () = shared.stop.cancelled() => break,
            Some(joined) = set.join_next(), if !set.is_empty() => report.note(joined),
            accepted = listener.accept() => match accepted {
                Ok((stream, _peer)) => {
                    shared.connections_accepted.fetch_add(1, Ordering::SeqCst);
                    let alive = shared.tasks.token();
                    let shared = Arc::clone(&shared);
                    set.spawn(async move {
                        let _alive = alive;
                        connection(stream, shared).await;
                    });
                }
                Err(_) => {
                    report.accept_errors += 1;
                    shared.accept_errors.fetch_add(1, Ordering::SeqCst);
                    // Do not spin on a persistent failure; stay responsive to shutdown.
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_millis(10)) => {}
                        () = shared.stop.cancelled() => {}
                        () = shared.hard.cancelled() => {}
                    }
                }
            },
        }
    }
    // The port is released as soon as we stop accepting.
    drop(listener);
    loop {
        tokio::select! {
            biased;
            () = shared.hard.cancelled() => {
                set.abort_all();
                break;
            }
            joined = set.join_next() => match joined {
                Some(j) => report.note(j),
                None => return report,
            },
        }
    }
    while let Some(j) = set.join_next().await {
        report.note(j);
    }
    report
}

async fn connection(stream: TcpStream, shared: Arc<Shared>) {
    let _ = stream.set_nodelay(true);
    let io = TokioIo::new(stream);
    let svc = {
        let shared = Arc::clone(&shared);
        service_fn(move |req: Request<Incoming>| handle(Arc::clone(&shared), req))
    };
    let conn = http1::Builder::new()
        .keep_alive(true)
        .serve_connection(io, svc);
    tokio::pin!(conn);
    tokio::select! {
        // The connection ended by itself (client closed, scripted abort, error).
        _ = conn.as_mut() => return,
        () = shared.stop.cancelled() => conn.as_mut().graceful_shutdown(),
    }
    // Let in-flight exchanges finish; `hard` aborts this task if that takes too long.
    let _ = conn.await;
}

fn json_response(status: u16, extra: &[(&str, &str)], body: &Value) -> Response<Body> {
    let mut builder = Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
        .header(header::CONTENT_TYPE, "application/json");
    for (k, v) in extra {
        builder = builder.header(*k, *v);
    }
    builder
        .body(Body::from(serde_json::to_vec(body).unwrap_or_default()))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn mock_error_kind(e: &MockError) -> &'static str {
    match e {
        MockError::UnexpectedRequest { .. } => "unexpected_request",
        MockError::SequenceExhausted { .. } => "sequence_exhausted",
        MockError::OutOfSequence { .. } => "out_of_sequence",
        _ => "mock_error",
    }
}

fn to_incoming(
    parts: &hyper::http::request::Parts,
    body: Bytes,
    addr: SocketAddr,
) -> Result<IncomingRequest, url::ParseError> {
    let target = parts.uri.path_and_query().map_or("/", |p| p.as_str());
    let url = Url::parse(&format!("http://{addr}{target}"))?;
    let mut headers = Headers::new();
    for (name, value) in &parts.headers {
        headers.append(name.as_str(), String::from_utf8_lossy(value.as_bytes()));
    }
    Ok(IncomingRequest::new(parts.method.as_str(), url)
        .with_headers(headers)
        .with_body(body))
}

async fn handle(shared: Arc<Shared>, req: Request<Incoming>) -> Result<Response<Body>, Aborted> {
    let (parts, body) = req.into_parts();
    let declared = parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|n| n > shared.max_request_body) {
        return Ok(json_response(
            413,
            &[],
            &json!({"mock_error": {"kind": "request_too_large",
                "message": "request body exceeds the mock server's limit"}}),
        ));
    }
    let bytes = to_bytes(Body::new(body), shared.max_request_body)
        .await
        .map_err(|_| Aborted)?;
    let Ok(incoming) = to_incoming(&parts, bytes, shared.addr) else {
        return Ok(json_response(
            400,
            &[],
            &json!({"mock_error": {"kind": "invalid_request_target",
                "message": "the request target is not a valid URL path"}}),
        ));
    };
    // No `.await` between `handle` and the guard: the exchange is always tracked.
    let Handled { request, outcome } = shared.engine.handle(incoming);
    let sequence = request.sequence();
    let mut exchange = ExchangeGuard::new(Arc::clone(&shared.log), sequence, shared.hard.clone());
    let spec = match outcome {
        Ok(spec) => spec,
        Err(e) => {
            let status = shared.unmatched_status;
            let message = shared
                .engine
                .diagnostics()
                .redact(&e.summary())
                .into_owned();
            exchange.set_status(status);
            exchange.finish(ExchangeOutcome::MockError);
            return Ok(json_response(
                status,
                &[("x-mock-error", mock_error_kind(&e))],
                &json!({"mock_error": {
                    "kind": mock_error_kind(&e),
                    "request_sequence": sequence,
                    "message": message,
                    "hint": "inspect MockedProviderServer::mock_errors() for the full diagnostic",
                }}),
            ));
        }
    };
    play(&shared, sequence, exchange, spec).await
}

async fn play(
    shared: &Arc<Shared>,
    sequence: u64,
    mut exchange: ExchangeGuard,
    spec: crate::common::ResponseSpec,
) -> Result<Response<Body>, Aborted> {
    let ctx = PlayContext::new(shared.hard.child_token());
    if wait_for_head(spec.delay(), &ctx).await.is_err() {
        // Only cancellation can end the wait early: the server is stopping hard.
        exchange.finish(ExchangeOutcome::ServerShutdown);
        return Err(Aborted);
    }
    let (status, headers, body) = match spec.kind().clone() {
        ResponseKind::Fail(_) => {
            exchange.finish(ExchangeOutcome::ScriptedAbort);
            return Err(Aborted);
        }
        ResponseKind::Reply {
            status,
            headers,
            body,
        } => (status, headers, body),
    };
    let built = build_head(status, &headers);
    let Some(mut builder) = built else {
        exchange.set_status(500);
        exchange.finish(ExchangeOutcome::MockError);
        return Ok(json_response(
            500,
            &[("x-mock-error", "invalid_response_spec")],
            &json!({"mock_error": {"kind": "invalid_response_spec", "request_sequence": sequence,
                "message": "the scripted response has an invalid status, header name or header value"}}),
        ));
    };
    let is_sse = headers
        .get("content-type")
        .is_some_and(|c| c.trim_start().starts_with("text/event-stream"));
    if is_sse && !headers.contains("cache-control") {
        builder = builder.header(header::CACHE_CONTROL, "no-cache");
    }
    exchange.set_status(status);
    let body = match body {
        ResponseBody::Empty => {
            exchange.finish(ExchangeOutcome::Completed);
            Body::empty()
        }
        ResponseBody::Bytes(b) => {
            exchange.finish(ExchangeOutcome::Completed);
            Body::from(b)
        }
        ResponseBody::Stream(steps) => {
            let state = BodyState {
                player: StepPlayer::new(steps),
                ctx,
                guard: shared.engine.track_stream(sequence),
                exchange,
                flush_before_next: false,
                done: false,
            };
            Body::from_stream(body_stream(state))
        }
    };
    builder.body(body).map_err(|_| Aborted)
}

/// A response builder with status and headers applied, or `None` when the script holds
/// something HTTP cannot carry.
fn build_head(status: u16, headers: &Headers) -> Option<hyper::http::response::Builder> {
    let mut builder = Response::builder().status(StatusCode::from_u16(status).ok()?);
    for (name, value) in headers.iter() {
        let name = HeaderName::from_bytes(name.as_bytes()).ok()?;
        let value = HeaderValue::from_str(value).ok()?;
        builder = builder.header(name, value);
    }
    Some(builder)
}

struct BodyState {
    player: StepPlayer,
    ctx: PlayContext,
    guard: StreamGuard,
    exchange: ExchangeGuard,
    flush_before_next: bool,
    done: bool,
}

/// The streamed body: pulls from the [`StepPlayer`] only when hyper asks for more, so
/// nothing is buffered ahead and a client that stops reading stops the script.
///
/// After every chunk the stream yields once to the scheduler before producing the next
/// one. That lets hyper flush the chunk to the socket instead of coalescing consecutive
/// ready chunks into one write, which is what makes scripted chunk boundaries (for
/// example an SSE event split in two) observable on the wire.
fn body_stream(
    state: BodyState,
) -> impl futures::Stream<Item = Result<Bytes, io::Error>> + Send + 'static {
    stream::unfold(state, |mut st| async move {
        if st.done {
            return None;
        }
        if st.flush_before_next {
            tokio::task::yield_now().await;
            st.flush_before_next = false;
        }
        match st.player.next(&st.ctx).await {
            Played::Chunk(b) => {
                if st.player.is_drained() {
                    st.guard.finish();
                    st.exchange.finish(ExchangeOutcome::Completed);
                }
                st.flush_before_next = true;
                Some((Ok(b), st))
            }
            Played::Failed(f) => {
                st.guard.finish();
                st.done = true;
                let outcome = if st.ctx.cancel.is_cancelled() {
                    ExchangeOutcome::ServerShutdown
                } else {
                    ExchangeOutcome::ScriptedAbort
                };
                st.exchange.finish(outcome);
                Some((Err(io::Error::other(f.to_string())), st))
            }
            Played::End => {
                st.guard.finish();
                st.exchange.finish(ExchangeOutcome::Completed);
                None
            }
        }
    })
}
