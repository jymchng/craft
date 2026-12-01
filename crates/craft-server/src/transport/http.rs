//! The TCP listener: HTTP JSON-RPC, WebSocket, SSE, health and metrics.
//!
//! | Route | Purpose |
//! |---|---|
//! | `POST /rpc` | One JSON-RPC request or notification per body; stateless. |
//! | `GET /ws` | WebSocket, one JSON-RPC message per text frame; bidirectional. |
//! | `GET /sse/sessions/{id}/events` | Server-sent `event.notify` batches; `Last-Event-ID` (or `?after=`) is the sequence to resume after. With the `streaming` capability (`?capabilities=streaming` or `X-Craft-Capabilities`), live-only `stream.notify` updates arrive as `event: stream` without an `id:`. |
//! | `GET /health` | Liveness probe, public, no dispatch. |
//! | `GET /metrics` | Prometheus text; requires an administrator. |
//!
//! Browser protections: a request that carries an `Origin` header not listed in
//! `allowed_origins` is refused (403), and when the server is bound to a
//! loopback address the `Host` header must name a loopback host (defeats DNS
//! rebinding). Native clients send neither.
//!
//! Authentication: `Authorization: Bearer <token>` authenticates the request
//! (HTTP) or the connection (WebSocket, SSE) up front. Without it the
//! connection is anonymous unless the policy is
//! [`AuthPolicy::LocalOwnerOnly`] and the peer is on loopback, in which case it
//! is the local owner. A bearer token that fails verification is answered with
//! `401` after the uniform failure delay and never reaches the dispatcher.

#![allow(clippy::result_large_err)] // `Err` is the ready-to-send HTTP response

use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use craft_protocol::capabilities::{CapabilitySet, Transport, names};
use craft_protocol::dto::{ClientInfo, ClientType};
use craft_protocol::error::ErrorKind;
use craft_protocol::jsonrpc::{self, Message, Request, RequestId, ResponsePayload, RpcError};
use craft_protocol::methods::Method;
use craft_protocol::version::PROTOCOL_VERSION;
use futures::stream::{self, Stream};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::TransportEnv;
use crate::auth::AuthContext;
use crate::config::AuthPolicy;
use crate::connection::{
    CloseReason, ConnectionCtx, HelloState, OutboundRx, PeerInfo, json_depth_exceeds,
    outbound_channel, supervisor::spawn_supervisor,
};
use crate::error_map::authentication_error;

#[derive(Clone)]
struct HttpState {
    env: TransportEnv,
    loopback_bound: bool,
}

/// Builds the router of the TCP listener.
pub(crate) fn router(env: TransportEnv, bound: SocketAddr) -> Router {
    let limit = env.shared.config.limits.max_frame_bytes;
    let state = HttpState {
        env,
        loopback_bound: bound.ip().is_loopback(),
    };
    Router::new()
        .route("/rpc", post(rpc))
        .route("/ws", get(ws))
        .route("/sse/sessions/{id}/events", get(sse))
        .route("/health", get(health))
        .route("/metrics", get(metrics))
        .layer(DefaultBodyLimit::max(limit))
        .with_state(state)
}

// ---- shared helpers ---------------------------------------------------------

fn json_response(status: StatusCode, body: &jsonrpc::Response) -> Response {
    let mut resp = (status, body.to_json_string()).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    resp
}

fn error_response(status: StatusCode, error: RpcError) -> Response {
    json_response(status, &jsonrpc::Response::failure_without_id(error))
}

/// HTTP status for a JSON-RPC response: the body is always the JSON-RPC
/// response, the status only helps generic HTTP tooling.
fn status_of(response: &jsonrpc::Response) -> StatusCode {
    match &response.payload {
        ResponsePayload::Result(_) => StatusCode::OK,
        ResponsePayload::Error(e) => match e.kind() {
            ErrorKind::Authentication => StatusCode::UNAUTHORIZED,
            ErrorKind::Authorization | ErrorKind::RawPayloadAccessDenied => StatusCode::FORBIDDEN,
            ErrorKind::NotFound => StatusCode::NOT_FOUND,
            ErrorKind::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            ErrorKind::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            ErrorKind::SessionConflict | ErrorKind::IdempotencyConflict => StatusCode::CONFLICT,
            ErrorKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::OK,
        },
    }
}

fn with_status_headers(mut resp: Response, response: &jsonrpc::Response) -> Response {
    if let ResponsePayload::Error(e) = &response.payload {
        if e.kind() == ErrorKind::Authentication {
            resp.headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        if let Some(ms) = e.error_data().and_then(|d| d.retry_after_ms)
            && let Ok(v) = HeaderValue::from_str(&ms.div_ceil(1000).max(1).to_string())
        {
            resp.headers_mut().insert(header::RETRY_AFTER, v);
        }
    }
    resp
}

fn host_name(host: &str) -> &str {
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    host.rsplit_once(':').map_or(host, |(h, port)| {
        if port.bytes().all(|b| b.is_ascii_digit()) {
            h
        } else {
            host
        }
    })
}

/// Browser cross-site protections. `Err` is the response to send.
fn guard(state: &HttpState, headers: &HeaderMap) -> Result<(), Response> {
    let cfg = &state.env.shared.config;
    if let Some(origin) = headers.get(header::ORIGIN) {
        let ok = origin
            .to_str()
            .is_ok_and(|o| cfg.allowed_origins.iter().any(|a| a == o));
        if !ok {
            state.env.shared.metrics.rejected_frame("origin");
            return Err(error_response(
                StatusCode::FORBIDDEN,
                crate::error_map::authorization_error("allowed origin"),
            ));
        }
    }
    if state.loopback_bound
        && let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok())
    {
        let name = host_name(host);
        let loopback = name.eq_ignore_ascii_case("localhost")
            || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        if !loopback {
            state.env.shared.metrics.rejected_frame("host");
            return Err(error_response(
                StatusCode::FORBIDDEN,
                crate::error_map::authorization_error("loopback host"),
            ));
        }
    }
    Ok(())
}

fn peer_info(state: &HttpState, peer: SocketAddr) -> PeerInfo {
    PeerInfo {
        description: peer.to_string(),
        uid: None,
        local_owner_eligible: state.env.shared.config.auth == AuthPolicy::LocalOwnerOnly
            && peer.ip().is_loopback(),
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = value.split_once(char::is_whitespace).unwrap_or((value, ""));
    // `Bearer` without a token is a (failing) credential, not anonymous access.
    scheme
        .eq_ignore_ascii_case("bearer")
        .then_some(token.trim())
}

/// Authenticates a request from its headers. `Err` is the 401 to send.
async fn authenticate(
    state: &HttpState,
    headers: &HeaderMap,
    peer: &PeerInfo,
    transport: &str,
) -> Result<Option<AuthContext>, Response> {
    let shared = &state.env.shared;
    if let Some(token) = bearer(headers) {
        return match shared.tokens.verify(token, shared.now()).await {
            Ok(info) => Ok(Some(AuthContext::from_token(&info))),
            Err(e) => {
                shared
                    .audit
                    .failure(transport, &peer.description, e.label());
                shared.metrics.auth_failure(e.label());
                tokio::time::sleep(shared.config.limits.auth_failure_delay).await;
                let body = jsonrpc::Response::failure_without_id(authentication_error(
                    "invalid_credentials",
                ));
                Err(with_status_headers(
                    json_response(StatusCode::UNAUTHORIZED, &body),
                    &body,
                ))
            }
        };
    }
    if peer.local_owner_eligible {
        return match shared.local_owner().await {
            Ok(user) => Ok(Some(AuthContext::local_owner(user))),
            Err(e) => Err(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                crate::error_map::internal_error(&e.to_string(), None),
            )),
        };
    }
    Ok(None)
}

fn capabilities_from(headers: &HeaderMap, query: Option<&str>, always: &[&str]) -> CapabilitySet {
    let mut names_list: Vec<String> = always.iter().map(|s| (*s).to_owned()).collect();
    let raw = headers
        .get("x-craft-capabilities")
        .and_then(|v| v.to_str().ok())
        .or(query);
    if let Some(raw) = raw {
        names_list.extend(
            raw.split(',')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
        );
    }
    CapabilitySet::try_from_names(names_list)
        .map(|c| c.intersection(&crate::state::offered_features()))
        .unwrap_or_default()
}

/// A hello for transports that have no `client.hello` step (HTTP, SSE): the
/// negotiated capabilities come from `X-Craft-Capabilities`.
fn synthetic_hello(caps: CapabilitySet, conn_id: &str, headers: &HeaderMap) -> HelloState {
    let client_id = headers
        .get("x-craft-client-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or_default();
    HelloState {
        client_id,
        connection_id: conn_id.to_owned(),
        protocol: PROTOCOL_VERSION,
        capabilities: caps,
        info: ClientInfo {
            client_type: ClientType::Sdk,
            name: Some("http".to_owned()),
            version: "0".to_owned(),
        },
        registered: true,
        resume: false,
    }
}

// ---- POST /rpc ------------------------------------------------------------------

async fn rpc(
    State(state): State<HttpState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(r) = guard(&state, &headers) {
        return r;
    }
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.trim_start()
                .to_ascii_lowercase()
                .starts_with("application/json")
        });
    if !is_json {
        return error_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            RpcError::invalid_request("Content-Type must be application/json"),
        );
    }
    let shared = &state.env.shared;
    if shared.lifecycle.is_draining() {
        let e = crate::error_map::unavailable_error("serverShuttingDown", 1000);
        let resp = jsonrpc::Response::failure_without_id(e);
        return with_status_headers(json_response(StatusCode::SERVICE_UNAVAILABLE, &resp), &resp);
    }
    if let Ok(text) = std::str::from_utf8(&body)
        && json_depth_exceeds(text, shared.config.limits.max_json_depth)
    {
        shared.metrics.rejected_frame("too_deep");
        return error_response(
            StatusCode::OK,
            RpcError::invalid_request("JSON nesting is too deep"),
        );
    }
    let message = match Message::parse_slice(&body) {
        Ok(m) => m,
        Err(failure) => {
            shared.metrics.rejected_frame("malformed");
            return json_response(StatusCode::OK, &failure.into_response());
        }
    };
    let peer = peer_info(&state, peer);
    let auth = match authenticate(&state, &headers, &peer, "http").await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let ctx = ConnectionCtx::http(
        peer,
        &shared.config.limits,
        tokio_util::sync::CancellationToken::new(),
    );
    ctx.set_auth(auth);
    if headers.contains_key("x-craft-capabilities") || headers.contains_key("x-craft-client-id") {
        let caps = capabilities_from(&headers, None, &[]);
        ctx.set_hello(Some(synthetic_hello(caps, ctx.id(), &headers)));
    }
    match message {
        Message::Request(request) => {
            let response = state.env.dispatcher.handle(&ctx, request).await;
            let status = status_of(&response);
            with_status_headers(json_response(status, &response), &response)
        }
        Message::Notification(n) => {
            if Method::ALL.iter().any(|m| m.as_str() == n.method) {
                let request = Request {
                    jsonrpc: jsonrpc::JsonRpcVersion,
                    id: RequestId::String("notification".to_owned()),
                    method: n.method,
                    params: n.params,
                    meta: n.meta,
                };
                let _ = state.env.dispatcher.handle(&ctx, request).await;
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Message::Response(_) => error_response(
            StatusCode::BAD_REQUEST,
            RpcError::invalid_request(
                "HTTP carries no server-initiated requests: responses are not accepted",
            ),
        ),
    }
}

// ---- GET /ws ----------------------------------------------------------------------

async fn ws(
    State(state): State<HttpState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if let Err(r) = guard(&state, &headers) {
        return r;
    }
    let shared = state.env.shared.clone();
    if shared.lifecycle.is_draining() || state.env.accept.is_cancelled() {
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::error_map::unavailable_error("serverShuttingDown", 1000),
        );
    }
    let peer = peer_info(&state, peer);
    let auth = match authenticate(&state, &headers, &peer, "websocket").await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let limits = shared.config.limits.clone();
    let (outbound, outbound_rx) =
        outbound_channel(limits.outbound_queue_messages, limits.outbound_queue_bytes);
    let ctx = ConnectionCtx::new(
        Transport::Websocket,
        true,
        peer,
        &limits,
        outbound,
        tokio_util::sync::CancellationToken::new(),
    );
    ctx.set_auth(auth);
    if !shared.connections.try_track(&ctx) {
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::error_map::unavailable_error("too_many_connections", 1000),
        );
    }
    let env = state.env.clone();
    upgrade
        .max_message_size(limits.max_frame_bytes)
        .max_frame_size(limits.max_frame_bytes)
        .on_upgrade(move |socket| async move {
            let (reader, writer) = super::ws::split(socket);
            spawn_supervisor(
                &env.shared,
                env.dispatcher.clone(),
                ctx,
                outbound_rx,
                reader,
                writer,
            );
        })
}

// ---- GET /sse/sessions/{id}/events ----------------------------------------------------

#[derive(Debug, Deserialize)]
struct SseQuery {
    after: Option<u64>,
    capabilities: Option<String>,
}

async fn sse(
    State(state): State<HttpState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(session_id): Path<String>,
    Query(query): Query<SseQuery>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = guard(&state, &headers) {
        return r;
    }
    let shared = state.env.shared.clone();
    let limits = shared.config.limits.clone();
    let peer = peer_info(&state, peer);
    let auth = match authenticate(&state, &headers, &peer, "sse").await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let after = match headers.get("last-event-id").and_then(|v| v.to_str().ok()) {
        Some(v) => match v.trim().parse::<u64>() {
            Ok(n) => Some(n),
            Err(_) => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    craft_protocol::events::cursor_invalid_error(
                        &craft_protocol::events::CursorInvalidDetails {
                            reason: "Last-Event-ID must be an event sequence number".to_owned(),
                            head_sequence: None,
                        },
                    ),
                );
            }
        },
        None => query.after,
    };
    let (outbound, outbound_rx) =
        outbound_channel(limits.outbound_queue_messages, limits.outbound_queue_bytes);
    let ctx = ConnectionCtx::new(
        Transport::Sse,
        true,
        peer,
        &limits,
        outbound,
        tokio_util::sync::CancellationToken::new(),
    );
    ctx.set_auth(auth);
    if !shared.connections.try_track(&ctx) {
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::error_map::unavailable_error("too_many_connections", 1000),
        );
    }
    shared.metrics.connection_opened("sse");
    let caps = capabilities_from(
        &headers,
        query.capabilities.as_deref(),
        &[names::SESSION_SUBSCRIBE],
    );
    ctx.set_hello(Some(synthetic_hello(caps, ctx.id(), &headers)));
    let request = Request::new(
        "sse-subscribe",
        "session.subscribe",
        Some(json!({ "session_id": session_id, "after_sequence": after })),
    );
    let response = state.env.dispatcher.handle(&ctx, request.clone()).await;
    ctx.open_gate(&request.id);
    let result: Value = match response.payload.clone() {
        ResponsePayload::Result(v) => v,
        ResponsePayload::Error(_) => {
            let status = status_of(&response);
            let out = with_status_headers(json_response(status, &response), &response);
            end_sse(&shared, &ctx);
            return out;
        }
    };
    let keep = limits.ping_interval;
    let guard = SseGuard {
        ctx: ctx.clone(),
        shared,
    };
    let stream = sse_stream(guard, outbound_rx, result);
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(keep).text("keepalive"))
        .into_response()
}

fn end_sse(shared: &std::sync::Arc<crate::state::ServerShared>, ctx: &ConnectionCtx) {
    ctx.close(CloseReason::PeerGone);
    shared.connections.untrack(ctx.id());
    let ctx = ctx.clone();
    let shared = shared.clone();
    shared.clone().tasks.spawn(async move {
        ctx.shutdown_tasks(Duration::from_secs(2)).await;
        shared.metrics.connection_closed("sse");
    });
}

/// Cleans up the connection when the SSE response body is dropped.
struct SseGuard {
    ctx: ConnectionCtx,
    shared: std::sync::Arc<crate::state::ServerShared>,
}

impl Drop for SseGuard {
    fn drop(&mut self) {
        end_sse(&self.shared, &self.ctx);
    }
}

struct SseState {
    /// Held for its `Drop`: ends the connection when the body is dropped.
    _guard: SseGuard,
    rx: OutboundRx,
    first: Option<Value>,
    cancel: CancellationToken,
}

fn sse_stream(
    guard: SseGuard,
    rx: OutboundRx,
    subscribed: Value,
) -> impl Stream<Item = Result<Event, Infallible>> {
    let cancel = guard.ctx.token().clone();
    let state = SseState {
        _guard: guard,
        rx,
        first: Some(subscribed),
        cancel,
    };
    stream::unfold(state, |mut st| async move {
        if let Some(v) = st.first.take() {
            let ev = Event::default().event("subscribed").data(v.to_string());
            return Some((Ok(ev), st));
        }
        loop {
            let frame = tokio::select! {
                f = st.rx.recv() => f,
                () = st.cancel.cancelled() => st.rx.try_recv(),
            };
            let frame = frame?;
            let Ok(value) = serde_json::from_str::<Value>(&frame.text) else {
                continue;
            };
            let params = value.get("params").cloned().unwrap_or(Value::Null);
            match value.get("method").and_then(Value::as_str) {
                Some("event.notify") => {
                    let id = params
                        .get("through_sequence")
                        .and_then(Value::as_u64)
                        .map(|n| n.to_string());
                    let mut ev = Event::default().data(params.to_string());
                    if let Some(id) = id {
                        ev = ev.id(id);
                    }
                    return Some((Ok(ev), st));
                }
                // Live-only stream updates: a distinct event name and **no**
                // `id:` line, so `Last-Event-ID` always stays a durable
                // sequence number.
                Some("stream.notify") => {
                    let ev = Event::default().event("stream").data(params.to_string());
                    return Some((Ok(ev), st));
                }
                Some("system.notice") => {
                    let ev = Event::default().event("notice").data(params.to_string());
                    return Some((Ok(ev), st));
                }
                _ => {}
            }
        }
    })
}

// ---- GET /health, GET /metrics -----------------------------------------------------------

async fn health(State(state): State<HttpState>) -> Response {
    let shared = &state.env.shared;
    let draining = shared.lifecycle.is_draining();
    let body = json!({
        "status": if draining { "draining" } else { "ok" },
        "uptime_secs": shared.lifecycle.uptime().as_secs(),
    });
    let status = if draining {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    (status, axum::Json(body)).into_response()
}

async fn metrics(
    State(state): State<HttpState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = guard(&state, &headers) {
        return r;
    }
    let peer = peer_info(&state, peer);
    let auth = match authenticate(&state, &headers, &peer, "http").await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(auth) = auth else {
        let body = jsonrpc::Response::failure_without_id(authentication_error("not_authenticated"));
        return with_status_headers(json_response(StatusCode::UNAUTHORIZED, &body), &body);
    };
    if !auth.is_admin() {
        return error_response(
            StatusCode::FORBIDDEN,
            crate::error_map::authorization_error("admin"),
        );
    }
    let text = state.env.shared.metrics.registry().render_prometheus();
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        text,
    )
        .into_response()
}
