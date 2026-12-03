//! In-process fake JSON-RPC server for the SDK tests.
//!
//! This is NOT the real craft server; it speaks just enough of the protocol
//! (hello, auth, session subscribe/replay/snapshot/ack, scripted methods,
//! server-initiated requests) to exercise the client over every transport,
//! with fault injection (dropped connections, duplicate or out-of-order
//! batches, delayed or unanswered requests).

// Test helpers may unwrap: failing loudly is the point. Not every test binary
// uses every helper.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::type_complexity
)]

use std::collections::HashMap;
use std::future::IntoFuture;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use craft_client::transport::{MemoryAcceptor, MemoryPeer, memory_pair};
use craft_client::{ConnectOptions, Endpoint, Jitter, ReconnectPolicy, RetryPolicy};
use craft_protocol::capabilities::CapabilitySet;
use craft_protocol::error::ErrorKind;
use craft_protocol::events::{
    CursorExpiredDetails, CursorInvalidDetails, EventBatch, EventEnvelope, ReplayParams,
    ReplayResult, SubscribeParams, SubscribeResult, SubscriptionPhase, cursor_expired_error,
    cursor_invalid_error,
};
use craft_protocol::ids::{SessionId, SubscriptionId};
use craft_protocol::jsonrpc::{
    Message, Notification, Request as RpcRequest, RequestId, Response as RpcResponse, RpcError,
};
use craft_protocol::version::{VersionRange, negotiate};
use serde_json::{Value, json};
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio_tungstenite::tungstenite::Message as WsMessage;

pub const SESSION: &str = "ses_01JTEST";

pub fn session_id() -> SessionId {
    SESSION.parse().unwrap()
}

/// What the fake does with a request.
pub enum Action {
    /// Success with this result.
    Reply(Value),
    /// JSON-RPC error.
    Fail(RpcError),
    /// Answer after a delay.
    After(Duration, Box<Action>),
    /// Never answer.
    Silence,
    /// Drop the connection without answering.
    Disconnect,
    /// Use the built-in behavior.
    Default,
}

pub type Handler = Arc<dyn Fn(&RpcRequest) -> Action + Send + Sync>;

enum Command {
    Send(String),
    Drop,
}

#[derive(Default)]
struct ConnState {
    subscribed: Vec<SubscriptionId>,
}

struct Conn {
    id: usize,
    tx: mpsc::UnboundedSender<Command>,
    state: Mutex<ConnState>,
}

/// Tunable behavior of the fake.
#[derive(Clone)]
pub struct Config {
    pub protocol: VersionRange,
    pub features: Vec<String>,
    pub auth_required: bool,
    pub replay_batch_size: usize,
    /// Cap on the number of events returned by one `event.replay`.
    pub replay_limit: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            protocol: VersionRange::current(),
            features: ["session.subscribe", "session.attach", "streaming"]
                .map(String::from)
                .to_vec(),
            auth_required: false,
            replay_batch_size: 100,
            replay_limit: 1000,
        }
    }
}

struct State {
    cfg: Config,
    handlers: HashMap<String, Handler>,
    received: Vec<Message>,
    conns: Vec<Arc<Conn>>,
    connection_count: usize,
    events: Vec<EventEnvelope>,
    earliest_available: u64,
    next_sub: u64,
    waiters: HashMap<RequestId, oneshot::Sender<RpcResponse>>,
    acks: Vec<u64>,
}

pub struct Shared {
    state: Mutex<State>,
    next_server_req: AtomicU64,
    connects: AtomicUsize,
}

pub struct FakeServer {
    pub shared: Arc<Shared>,
    tasks: JoinSet<()>,
    pub kind: &'static str,
    uds_path: Option<PathBuf>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn envelope(sequence: u64) -> EventEnvelope {
    serde_json::from_value(json!({
        "event_id": format!("evt_{sequence:08}"),
        "event_type": "item.created",
        "sequence": sequence,
        "session_id": SESSION,
        "timestamp": "2026-12-01T10:00:00Z",
        "correlation_id": "cor-test",
        "payload": {"n": sequence},
    }))
    .unwrap()
}

pub fn batch(phase: SubscriptionPhase, after: u64, through: u64, sequences: &[u64]) -> EventBatch {
    EventBatch {
        subscription_id: None,
        session_id: session_id(),
        phase,
        after_sequence: after,
        through_sequence: through,
        events: sequences.iter().map(|s| envelope(*s)).collect(),
    }
}

impl FakeServer {
    // ----- construction ---------------------------------------------------------

    fn new(kind: &'static str) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    cfg: Config::default(),
                    handlers: HashMap::new(),
                    received: Vec::new(),
                    conns: Vec::new(),
                    connection_count: 0,
                    events: Vec::new(),
                    earliest_available: 1,
                    next_sub: 1,
                    waiters: HashMap::new(),
                    acks: Vec::new(),
                }),
                next_server_req: AtomicU64::new(1),
                connects: AtomicUsize::new(0),
            }),
            tasks: JoinSet::new(),
            kind,
            uds_path: None,
        }
    }

    pub fn configure(&self, f: impl FnOnce(&mut Config)) {
        f(&mut lock(&self.shared.state).cfg);
    }

    /// An in-memory fake and the endpoint to reach it.
    pub fn memory() -> (Self, Endpoint) {
        let mut server = Self::new("memory");
        let (connector, mut acceptor): (_, MemoryAcceptor) = memory_pair();
        let shared = server.shared.clone();
        server.tasks.spawn(async move {
            let mut conns = JoinSet::new();
            while let Some(peer) = acceptor.accept().await {
                let shared = shared.clone();
                conns.spawn(serve(shared, Box::new(MemoryIo(peer))));
            }
        });
        (server, Endpoint::Memory(connector))
    }

    /// A WebSocket fake on an ephemeral loopback port.
    pub async fn websocket() -> (Self, Endpoint) {
        let mut server = Self::new("websocket");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = server.shared.clone();
        server.tasks.spawn(async move {
            let mut conns = JoinSet::new();
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let shared = shared.clone();
                conns.spawn(async move {
                    let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                        return;
                    };
                    serve(shared, Box::new(WsIo(ws))).await;
                });
            }
        });
        let endpoint = Endpoint::parse(&format!("ws://{addr}/rpc")).unwrap();
        (server, endpoint)
    }

    /// A Unix socket fake in a temp directory.
    pub async fn unix(dir: &std::path::Path) -> (Self, Endpoint) {
        let mut server = Self::new("unix");
        let path = dir.join("craft.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let shared = server.shared.clone();
        server.tasks.spawn(async move {
            let mut conns = JoinSet::new();
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let shared = shared.clone();
                conns.spawn(async move {
                    let (r, w) = stream.into_split();
                    serve(
                        shared,
                        Box::new(LineIo {
                            reader: tokio::io::BufReader::new(r),
                            writer: w,
                        }),
                    )
                    .await;
                });
            }
        });
        server.uds_path = Some(path.clone());
        (server, Endpoint::Unix(path))
    }

    // ----- scripting --------------------------------------------------------------

    /// Overrides the behavior of one method.
    pub fn on(
        &self,
        method: &str,
        handler: impl Fn(&RpcRequest) -> Action + Send + Sync + 'static,
    ) {
        lock(&self.shared.state)
            .handlers
            .insert(method.to_owned(), Arc::new(handler));
    }

    pub fn clear_handler(&self, method: &str) {
        lock(&self.shared.state).handlers.remove(method);
    }

    /// Every message received so far.
    pub fn received(&self) -> Vec<Message> {
        lock(&self.shared.state).received.clone()
    }

    pub fn requests(&self, method: &str) -> Vec<RpcRequest> {
        self.received()
            .into_iter()
            .filter_map(|m| match m {
                Message::Request(r) if r.method == method => Some(r),
                _ => None,
            })
            .collect()
    }

    pub fn notifications(&self, method: &str) -> Vec<Notification> {
        self.received()
            .into_iter()
            .filter_map(|m| match m {
                Message::Notification(n) if n.method == method => Some(n),
                _ => None,
            })
            .collect()
    }

    /// Connections currently open.
    pub fn connected(&self) -> usize {
        lock(&self.shared.state).conns.len()
    }

    pub fn connection_count(&self) -> usize {
        self.shared.connects.load(Ordering::SeqCst)
    }

    pub fn acks(&self) -> Vec<u64> {
        lock(&self.shared.state).acks.clone()
    }

    // ----- the session log ----------------------------------------------------------

    pub fn head(&self) -> u64 {
        lock(&self.shared.state).events.len() as u64
    }

    /// Appends `n` events to the durable log WITHOUT pushing them.
    pub fn append_silent(&self, n: u64) -> (u64, u64) {
        let mut st = lock(&self.shared.state);
        let before = st.events.len() as u64;
        for i in 1..=n {
            st.events.push(envelope(before + i));
        }
        (before, before + n)
    }

    /// Appends `n` events and pushes them as one live batch to subscribers.
    pub fn append_live(&self, n: u64) -> (u64, u64) {
        let (before, after) = self.append_silent(n);
        let seqs: Vec<u64> = (before + 1..=after).collect();
        self.push_batch_to_subscribers(&batch(SubscriptionPhase::Live, before, after, &seqs));
        (before, after)
    }

    /// Simulates compaction: history before `earliest` is unavailable.
    pub fn compact_before(&self, earliest: u64) {
        lock(&self.shared.state).earliest_available = earliest;
    }

    // ----- pushing frames ---------------------------------------------------------------

    fn subscribers(&self) -> Vec<Arc<Conn>> {
        lock(&self.shared.state)
            .conns
            .iter()
            .filter(|c| !lock(&c.state).subscribed.is_empty())
            .cloned()
            .collect()
    }

    fn all_conns(&self) -> Vec<Arc<Conn>> {
        lock(&self.shared.state).conns.clone()
    }

    /// Pushes a batch (stamped with each connection's subscription id) to
    /// every subscribed connection.
    pub fn push_batch_to_subscribers(&self, b: &EventBatch) {
        for conn in self.subscribers() {
            let ids = lock(&conn.state).subscribed.clone();
            for id in ids {
                let mut b = b.clone();
                b.subscription_id = Some(id);
                let _ = conn.tx.send(Command::Send(
                    Notification::new("event.notify", Some(serde_json::to_value(&b).unwrap()))
                        .pipe_json(),
                ));
            }
        }
    }

    /// Pushes a batch exactly as given (no subscription id is added).
    pub fn push_raw_batch(&self, b: &EventBatch) {
        for conn in self.subscribers() {
            let _ = conn.tx.send(Command::Send(
                Notification::new("event.notify", Some(serde_json::to_value(b).unwrap()))
                    .pipe_json(),
            ));
        }
    }

    pub fn push_text(&self, text: &str) {
        for conn in self.all_conns() {
            let _ = conn.tx.send(Command::Send(text.to_owned()));
        }
    }

    /// Closes every connection from the server side.
    pub fn drop_connections(&self) {
        for conn in self.all_conns() {
            let _ = conn.tx.send(Command::Drop);
        }
    }

    /// Sends a server-initiated request to the newest connection and waits for
    /// the client's answer.
    pub async fn server_request(&self, method: &str, params: Value) -> RpcResponse {
        let id = RequestId::String(format!(
            "srv-{}",
            self.shared.next_server_req.fetch_add(1, Ordering::SeqCst)
        ));
        let (tx, rx) = oneshot::channel();
        lock(&self.shared.state).waiters.insert(id.clone(), tx);
        let conn = self
            .all_conns()
            .last()
            .cloned()
            .expect("a connected client");
        let _ = conn.tx.send(Command::Send(
            Message::Request(RpcRequest::new(id, method, Some(params))).to_json_string(),
        ));
        tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .expect("client answered the server request")
            .expect("waiter alive")
    }

    /// Sends a server request and returns without waiting.
    pub fn server_request_nowait(&self, id: &str, method: &str, params: Value) {
        let conn = self
            .all_conns()
            .last()
            .cloned()
            .expect("a connected client");
        let _ = conn.tx.send(Command::Send(
            Message::Request(RpcRequest::new(id, method, Some(params))).to_json_string(),
        ));
    }

    pub fn push_notification(&self, method: &str, params: Value) {
        self.push_text(&Notification::new(method, Some(params)).pipe_json());
    }
}

trait PipeJson {
    fn pipe_json(self) -> String;
}

impl PipeJson for Notification {
    fn pipe_json(self) -> String {
        Message::Notification(self).to_json_string()
    }
}

// ----- connection I/O ------------------------------------------------------------------

#[async_trait]
trait PeerIo: Send {
    async fn send_text(&mut self, text: String) -> bool;
    async fn recv_text(&mut self) -> Option<String>;
}

struct MemoryIo(MemoryPeer);

#[async_trait]
impl PeerIo for MemoryIo {
    async fn send_text(&mut self, text: String) -> bool {
        self.0.send_text(text).await.is_ok()
    }
    async fn recv_text(&mut self) -> Option<String> {
        self.0.recv_text().await
    }
}

struct WsIo(tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>);

#[async_trait]
impl PeerIo for WsIo {
    async fn send_text(&mut self, text: String) -> bool {
        use futures::SinkExt;
        self.0.send(WsMessage::text(text)).await.is_ok()
    }
    async fn recv_text(&mut self) -> Option<String> {
        use futures::StreamExt;
        loop {
            match self.0.next().await? {
                Ok(WsMessage::Text(t)) => return Some(t.as_str().to_owned()),
                Ok(WsMessage::Close(_)) | Err(_) => return None,
                Ok(_) => {}
            }
        }
    }
}

struct LineIo {
    reader: tokio::io::BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: tokio::net::unix::OwnedWriteHalf,
}

#[async_trait]
impl PeerIo for LineIo {
    async fn send_text(&mut self, text: String) -> bool {
        use tokio::io::AsyncWriteExt;
        assert!(!text.contains('\n'), "framing: no raw newline in a message");
        let mut line = text.into_bytes();
        line.push(b'\n');
        self.writer.write_all(&line).await.is_ok()
    }
    async fn recv_text(&mut self) -> Option<String> {
        use tokio::io::AsyncBufReadExt;
        let mut line = String::new();
        match self.reader.read_line(&mut line).await {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim_end().to_owned()),
        }
    }
}

// ----- the per-connection loop ------------------------------------------------------------

async fn serve(shared: Arc<Shared>, mut io: Box<dyn PeerIo>) {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let conn = {
        let mut st = lock(&shared.state);
        st.connection_count += 1;
        let conn = Arc::new(Conn {
            id: st.connection_count,
            tx: cmd_tx.clone(),
            state: Mutex::new(ConnState::default()),
        });
        st.conns.push(conn.clone());
        conn
    };
    shared.connects.fetch_add(1, Ordering::SeqCst);
    let mut helpers = JoinSet::new();
    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => match cmd {
                Some(Command::Send(text)) => { if !io.send_text(text).await { break; } }
                Some(Command::Drop) | None => break,
            },
            text = io.recv_text() => {
                let Some(text) = text else { break };
                let Ok(message) = Message::parse(&text) else { continue };
                if !handle(&shared, &conn, message, &mut helpers) { break; }
            }
        }
    }
    let mut st = lock(&shared.state);
    st.conns.retain(|c| c.id != conn.id);
}

/// Returns false when the connection must be dropped.
fn handle(
    shared: &Arc<Shared>,
    conn: &Arc<Conn>,
    message: Message,
    helpers: &mut JoinSet<()>,
) -> bool {
    {
        lock(&shared.state).received.push(message.clone());
    }
    match message {
        Message::Request(request) => {
            let handler = lock(&shared.state).handlers.get(&request.method).cloned();
            let action = handler.map_or(Action::Default, |h| h(&request));
            run_action(shared, conn, request, action, helpers)
        }
        Message::Response(response) => {
            if let Some(id) = response.id.clone()
                && let Some(waiter) = lock(&shared.state).waiters.remove(&id)
            {
                let _ = waiter.send(response);
            }
            true
        }
        Message::Notification(n) => {
            if n.method == "event.ack"
                && let Some(seq) = n
                    .params
                    .as_ref()
                    .and_then(|p| p.get("sequence"))
                    .and_then(Value::as_u64)
            {
                lock(&shared.state).acks.push(seq);
            }
            true
        }
    }
}

fn respond(conn: &Conn, id: RequestId, outcome: Result<Value, RpcError>) {
    let response = match outcome {
        Ok(v) => RpcResponse::success(id, v),
        Err(e) => RpcResponse::failure(id, e),
    };
    let _ = conn
        .tx
        .send(Command::Send(Message::Response(response).to_json_string()));
}

fn run_action(
    shared: &Arc<Shared>,
    conn: &Arc<Conn>,
    request: RpcRequest,
    action: Action,
    helpers: &mut JoinSet<()>,
) -> bool {
    match action {
        Action::Reply(v) => respond(conn, request.id, Ok(v)),
        Action::Fail(e) => respond(conn, request.id, Err(e)),
        Action::Silence => {}
        Action::Disconnect => return false,
        Action::After(delay, inner) => {
            let tx = conn.tx.clone();
            let id = request.id.clone();
            let inner = *inner;
            helpers.spawn(async move {
                tokio::time::sleep(delay).await;
                let response = match inner {
                    Action::Reply(v) => RpcResponse::success(id, v),
                    Action::Fail(e) => RpcResponse::failure(id, e),
                    _ => return,
                };
                let _ = tx.send(Command::Send(Message::Response(response).to_json_string()));
            });
        }
        Action::Default => default_behavior(shared, conn, request),
    }
    true
}

fn default_behavior(shared: &Arc<Shared>, conn: &Arc<Conn>, request: RpcRequest) {
    let params = request.params.clone().unwrap_or(Value::Null);
    let id = request.id.clone();
    match request.method.as_str() {
        "client.hello" => {
            let outcome = hello(shared, &params);
            respond(conn, id, outcome);
        }
        "auth.authenticate" => {
            let creds = &params["credentials"];
            let ok = match creds["type"].as_str() {
                Some("local_owner") => true,
                Some("api_token") => creds["token"] == "test-token",
                Some("session") => creds["token"] == "sess-1",
                _ => false,
            };
            if ok {
                respond(
                    conn,
                    id,
                    Ok(json!({"principal": {"user_id": "usr_owner"}, "session_token": "sess-1"})),
                );
            } else {
                respond(
                    conn,
                    id,
                    Err(RpcError::from_kind(
                        ErrorKind::Authentication,
                        "bad credentials",
                    )),
                );
            }
        }
        "client.bye" => respond(conn, id, Ok(json!({}))),
        "system.health" => respond(conn, id, Ok(json!({"status": "ok", "uptime_secs": 1}))),
        "session.subscribe" => subscribe(shared, conn, id, &params),
        "session.unsubscribe" => {
            match params["subscription_id"].as_str() {
                Some(sub) => lock(&conn.state).subscribed.retain(|s| s.as_str() != sub),
                None => lock(&conn.state).subscribed.clear(),
            }
            respond(conn, id, Ok(json!({"unsubscribed": true})));
        }
        "event.replay" => {
            let outcome = replay(shared, &params);
            respond(conn, id, outcome);
        }
        "event.snapshot" => {
            let head = lock(&shared.state).events.len() as u64;
            respond(conn, id, Ok(json!({"snapshot": snapshot_json(head)})));
        }
        "event.ack" => {
            let seq = params["sequence"].as_u64().unwrap_or(0);
            lock(&shared.state).acks.push(seq);
            respond(
                conn,
                id,
                Ok(json!({"session_id": SESSION, "last_acknowledged_sequence": seq})),
            );
        }
        other => respond(conn, id, Err(RpcError::method_not_found(other))),
    }
}

pub fn snapshot_json(head: u64) -> Value {
    json!({
        "session": {
            "id": SESSION, "owner_id": "usr_owner", "title": "test", "status": "running",
            "execution_mode": "foreground", "created_at": "2026-12-01T10:00:00Z",
            "updated_at": "2026-12-01T10:00:00Z", "last_event_sequence": head
        },
        "last_event_sequence": head,
        "generated_at": "2026-12-01T10:00:00Z"
    })
}

fn hello(shared: &Arc<Shared>, params: &Value) -> Result<Value, RpcError> {
    let cfg = lock(&shared.state).cfg.clone();
    let client_range: VersionRange = serde_json::from_value(params["protocol"].clone())
        .map_err(|e| RpcError::invalid_params(e.to_string()))?;
    let version = negotiate(client_range, cfg.protocol).map_err(|e| e.into_rpc_error())?;
    let client_caps: CapabilitySet = serde_json::from_value(params["capabilities"].clone())
        .map_err(|e| RpcError::invalid_params(e.to_string()))?;
    let required: CapabilitySet = serde_json::from_value(
        params
            .get("required_server_capabilities")
            .cloned()
            .unwrap_or(json!([])),
    )
    .map_err(|e| RpcError::invalid_params(e.to_string()))?;
    let server_caps = CapabilitySet::try_from_names(cfg.features.clone()).unwrap();
    let missing = server_caps.missing(&required);
    if !missing.is_empty() {
        let names: Vec<String> = missing.iter().map(ToString::to_string).collect();
        return Err(RpcError::from_kind(
            ErrorKind::UnsupportedCapability,
            "missing server capabilities",
        )
        .with_details(json!({"capability": names[0], "missing": names})));
    }
    let negotiated = client_caps.intersection(&server_caps);
    Ok(json!({
        "client_id": params.get("resume_client_id").cloned().unwrap_or(json!("cli_fake")),
        "connection_id": "con_fake",
        "protocol_version": version,
        "capabilities": negotiated,
        "server": {
            "protocol": cfg.protocol,
            "server_version": "fake-0",
            "features": server_caps,
            "limits": {"max_page_size": 500, "max_event_batch": 500, "max_frame_bytes": 4194304}
        },
        "auth": {"required": cfg.auth_required, "credential_types": ["api_token", "local_owner"]}
    }))
}

fn subscribe(shared: &Arc<Shared>, conn: &Arc<Conn>, id: RequestId, params: &Value) {
    let p: SubscribeParams = match serde_json::from_value(params.clone()) {
        Ok(p) => p,
        Err(e) => return respond(conn, id, Err(RpcError::invalid_params(e.to_string()))),
    };
    let mut st = lock(&shared.state);
    let head = st.events.len() as u64;
    let after = p.after_sequence.unwrap_or(head);
    if after > head {
        let err = cursor_invalid_error(&CursorInvalidDetails {
            reason: "cursor is beyond the session head".into(),
            head_sequence: Some(head),
        });
        drop(st);
        return respond(conn, id, Err(err));
    }
    if after + 1 < st.earliest_available {
        let err = cursor_expired_error(&CursorExpiredDetails {
            session_id: session_id(),
            requested_after_sequence: after,
            earliest_available_sequence: st.earliest_available,
            head_sequence: head,
            snapshot_required: true,
        });
        drop(st);
        return respond(conn, id, Err(err));
    }
    let sub_id: SubscriptionId = format!("sub_{}", st.next_sub).parse().unwrap();
    st.next_sub += 1;
    let size = st.cfg.replay_batch_size.max(1);
    let result = SubscribeResult {
        subscription_id: sub_id.clone(),
        session_id: session_id(),
        after_sequence: after,
        replayed_through: head,
        snapshot_recommended: false,
        attachment: None,
    };
    let mut frames = vec![
        Message::Response(RpcResponse::success(
            id,
            serde_json::to_value(&result).unwrap(),
        ))
        .to_json_string(),
    ];
    let mut cursor = after;
    while cursor < head {
        let through = (cursor + size as u64).min(head);
        let events: Vec<EventEnvelope> = st.events[cursor as usize..through as usize].to_vec();
        let b = EventBatch {
            subscription_id: Some(sub_id.clone()),
            session_id: session_id(),
            phase: SubscriptionPhase::Replay,
            after_sequence: cursor,
            through_sequence: through,
            events,
        };
        frames.push(
            Message::Notification(Notification::new(
                "event.notify",
                serde_json::to_value(&b).ok(),
            ))
            .to_json_string(),
        );
        cursor = through;
    }
    let marker = EventBatch {
        subscription_id: Some(sub_id.clone()),
        session_id: session_id(),
        phase: SubscriptionPhase::Live,
        after_sequence: head,
        through_sequence: head,
        events: vec![],
    };
    frames.push(
        Message::Notification(Notification::new(
            "event.notify",
            serde_json::to_value(&marker).ok(),
        ))
        .to_json_string(),
    );
    // Register for live pushes in the same critical section as reading the
    // head: nothing can be lost between replay and live.
    lock(&conn.state).subscribed.push(sub_id);
    drop(st);
    for frame in frames {
        let _ = conn.tx.send(Command::Send(frame));
    }
}

fn replay(shared: &Arc<Shared>, params: &Value) -> Result<Value, RpcError> {
    let p: ReplayParams = serde_json::from_value(params.clone())
        .map_err(|e| RpcError::invalid_params(e.to_string()))?;
    let st = lock(&shared.state);
    let head = st.events.len() as u64;
    if p.after_sequence > head {
        return Err(cursor_invalid_error(&CursorInvalidDetails {
            reason: "cursor is beyond the session head".into(),
            head_sequence: Some(head),
        }));
    }
    if p.after_sequence + 1 < st.earliest_available {
        return Err(cursor_expired_error(&CursorExpiredDetails {
            session_id: session_id(),
            requested_after_sequence: p.after_sequence,
            earliest_available_sequence: st.earliest_available,
            head_sequence: head,
            snapshot_required: true,
        }));
    }
    let limit = p.limit.map_or(st.cfg.replay_limit, |l| {
        (l as usize).min(st.cfg.replay_limit)
    });
    let through = (p.after_sequence + limit as u64).min(head);
    let events = st.events[p.after_sequence as usize..through as usize].to_vec();
    Ok(serde_json::to_value(ReplayResult {
        session_id: session_id(),
        after_sequence: p.after_sequence,
        through_sequence: through,
        events,
        head_sequence: head,
        has_more: through < head,
    })
    .unwrap())
}

// ----- helpers for tests ----------------------------------------------------------------------

/// Options tuned for fast tests: quick reconnects, deterministic backoff.
pub fn fast_options(endpoint: Endpoint) -> ConnectOptions {
    ConnectOptions::new(endpoint)
        .with_request_timeout(Duration::from_secs(5))
        .with_reconnect(ReconnectPolicy {
            initial_backoff: Duration::from_millis(5),
            max_backoff: Duration::from_millis(40),
            jitter: Jitter::None,
            ..ReconnectPolicy::default()
        })
        .with_retry(RetryPolicy {
            max_attempts: 3,
            initial_backoff: Duration::from_millis(5),
            max_backoff: Duration::from_millis(20),
            jitter: Jitter::None,
            ..RetryPolicy::default()
        })
}

/// Polls `condition` until it holds or `within` elapses.
pub async fn eventually(within: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        if condition() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Fails the test instead of hanging.
pub async fn within<F: IntoFuture>(secs: u64, future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(secs), future.into_future())
        .await
        .expect("operation completed within the deadline")
}
