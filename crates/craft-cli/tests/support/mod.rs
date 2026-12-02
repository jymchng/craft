//! A small in-process fake JSON-RPC server over a unix socket, for testing
//! the CLI as a pure protocol client. It is **not** the real daemon: it
//! answers the handshake, records every request and notification, keeps one
//! event log for subscriptions, and lets each test script the rest.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use craft_protocol::error::ErrorKind;
use craft_protocol::jsonrpc::RpcError;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedWriteHalf;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Notify, broadcast};

/// A token the fake accepts for `api_token` authentication.
pub const GOOD_TOKEN: &str = "test-token";

/// What a scripted handler answers. `None` falls through to the defaults.
pub type Handler = Arc<dyn Fn(&str, &Value) -> Option<Result<Value, RpcError>> + Send + Sync>;

/// One received request or notification.
#[derive(Debug, Clone)]
pub struct Call {
    pub method: String,
    pub params: Value,
    pub meta: Value,
    pub is_notification: bool,
}

/// State shared by all connections of one fake server.
pub struct ServerState {
    calls: Mutex<Vec<Call>>,
    handler: Handler,
    /// Reject `local_owner` credentials (to test authentication failures).
    pub reject_local_owner: AtomicBool,
    /// Answer `system.shutdown` but keep serving.
    pub ignore_shutdown: AtomicBool,
    events: Mutex<Vec<Value>>,
    live: broadcast::Sender<Value>,
    stream_live: broadcast::Sender<Value>,
    next_subscription: AtomicU64,
    /// Notified when `system.shutdown` was accepted.
    pub shutdown: Notify,
    pub shutdown_requested: AtomicBool,
}

impl ServerState {
    pub fn new(handler: Handler) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            handler,
            reject_local_owner: AtomicBool::new(false),
            ignore_shutdown: AtomicBool::new(false),
            events: Mutex::new(Vec::new()),
            live: broadcast::channel(256).0,
            stream_live: broadcast::channel(256).0,
            next_subscription: AtomicU64::new(1),
            shutdown: Notify::new(),
            shutdown_requested: AtomicBool::new(false),
        })
    }

    /// Every call received so far.
    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    /// The method names received so far, handshake included.
    pub fn methods(&self) -> Vec<String> {
        self.calls().into_iter().map(|c| c.method).collect()
    }

    /// The calls of one method.
    pub fn calls_of(&self, method: &str) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|c| c.method == method)
            .collect()
    }

    /// Appends an event to the session log without delivering it live
    /// (history present before a client subscribes).
    pub fn seed_event(&self, event_type: &str, turn_id: Option<&str>, payload: Value) -> u64 {
        let mut events = self.events.lock().unwrap();
        let sequence = events.len() as u64 + 1;
        events.push(event(sequence, event_type, turn_id, payload));
        sequence
    }

    /// Appends an event and delivers it to live subscribers.
    pub fn push_event(&self, event_type: &str, turn_id: Option<&str>, payload: Value) -> u64 {
        let sequence = self.seed_event(event_type, turn_id, payload);
        let event = self.events.lock().unwrap()[sequence as usize - 1].clone();
        let _ = self.live.send(event);
        sequence
    }

    /// Delivers a live-only `stream.notify` update (a `StreamUpdate` object)
    /// to every live subscriber; it is never stored or replayed.
    pub fn push_stream(&self, update: Value) {
        let _ = self.stream_live.send(update);
    }

    /// Waits until `method` was received `count` times.
    pub async fn wait_for(&self, method: &str, count: usize) {
        for _ in 0..500 {
            if self.calls_of(method).len() >= count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "fake server never received {count} x {method}; got {:?}",
            self.methods()
        );
    }
}

/// The session every fixture below belongs to.
pub const SESSION: &str = "ses_01JSESSION";

/// An event envelope.
pub fn event(sequence: u64, event_type: &str, turn_id: Option<&str>, payload: Value) -> Value {
    let mut event = json!({
        "event_id": format!("evt_{sequence:04}"),
        "event_type": event_type,
        "schema_version": 1,
        "sequence": sequence,
        "session_id": SESSION,
        "timestamp": "2026-12-01T10:00:00Z",
        "correlation_id": format!("cor-{sequence}"),
        "payload": payload,
    });
    if let Some(turn_id) = turn_id {
        event["turn_id"] = json!(turn_id);
    }
    event
}

/// A session DTO.
pub fn session(id: &str, status: &str) -> Value {
    json!({
        "schema_version": 1, "id": id, "owner_id": "usr_local", "title": "Fix flaky test",
        "status": status, "execution_mode": "background",
        "configuration": {"provider": "anthropic", "model": "claude-sonnet"},
        "tags": ["ci"], "last_event_sequence": 104, "attached_clients": 0, "revision": 7,
        "created_at": "2026-12-01T09:00:00Z", "updated_at": "2026-12-01T10:00:00Z",
        "last_activity_at": "2026-12-01T10:00:00Z"
    })
}

/// A turn DTO.
pub fn turn(id: &str, status: &str) -> Value {
    json!({
        "schema_version": 1, "id": id, "session_id": SESSION, "sequence": 3, "status": status,
        "created_at": "2026-12-01T09:59:58Z"
    })
}

/// An item DTO (a user message).
pub fn item(id: &str) -> Value {
    json!({
        "schema_version": 1, "id": id, "session_id": SESSION, "turn_id": "trn_01JTURN",
        "sequence": 1, "kind": "user_message", "status": "completed",
        "payload": {"text": "hello"}, "created_at": "2026-12-01T09:59:58Z"
    })
}

/// An approval request DTO.
pub fn approval(id: &str, status: &str) -> Value {
    json!({
        "schema_version": 1, "id": id, "session_id": SESSION,
        "action_description": "run `cargo test`", "risk_level": "medium",
        "requested_permissions": ["shell_execution"], "status": status,
        "created_at": "2026-12-01T10:00:00Z"
    })
}

fn hello_result(params: &Value) -> Value {
    json!({
        "client_id": "cli_01JCLI", "connection_id": "con_01JCONN", "protocol_version": 1,
        "capabilities": params["capabilities"].clone(),
        "server": {
            "protocol": {"min": 1, "max": 1}, "server_version": "9.9.9-fake",
            "features": params["capabilities"].clone(),
            "limits": {"max_page_size": 500, "max_event_batch": 500, "max_frame_bytes": 4194304}
        },
        "auth": {"required": true, "credential_types": ["api_token", "local_owner"]}
    })
}

fn default_reply(state: &ServerState, method: &str, params: &Value) -> Result<Value, RpcError> {
    match method {
        "client.hello" => Ok(hello_result(params)),
        "client.bye" => Ok(json!({})),
        "auth.authenticate" => {
            let credentials = &params["credentials"];
            let ok = match credentials["type"].as_str() {
                Some("local_owner") => !state.reject_local_owner.load(Ordering::SeqCst),
                Some("api_token") => credentials["token"] == GOOD_TOKEN,
                _ => false,
            };
            if ok {
                Ok(json!({"principal": {"user_id": "usr_local"}}))
            } else {
                Err(RpcError::from_kind(
                    ErrorKind::Authentication,
                    "bad credentials",
                ))
            }
        }
        "system.health" => Ok(json!({"status": "ok", "uptime_secs": 42})),
        "system.version" => Ok(json!({
            "server_version": "9.9.9-fake", "protocol": {"min": 1, "max": 1},
            "current_protocol_version": 1
        })),
        "system.shutdown" => {
            if !state.ignore_shutdown.load(Ordering::SeqCst) {
                state.shutdown_requested.store(true, Ordering::SeqCst);
                state.shutdown.notify_waiters();
            }
            Ok(json!({"accepted": true, "grace_period_ms": 1000}))
        }
        "session.list" => Ok(json!({"items": []})),
        "session.unsubscribe" => Ok(json!({"unsubscribed": true})),
        "session.detach" => Ok(json!({"detached": true})),
        other => Err(RpcError::method_not_found(other)),
    }
}

async fn send(writer: &tokio::sync::Mutex<OwnedWriteHalf>, message: &Value) {
    let mut line = message.to_string();
    line.push('\n');
    let _ = writer.lock().await.write_all(line.as_bytes()).await;
}

async fn notify_batch(
    writer: &tokio::sync::Mutex<OwnedWriteHalf>,
    subscription: &str,
    phase: &str,
    after: u64,
    through: u64,
    events: Vec<Value>,
) {
    let batch = json!({
        "subscription_id": subscription, "session_id": SESSION, "phase": phase,
        "after_sequence": after, "through_sequence": through, "events": events,
    });
    send(
        writer,
        &json!({"jsonrpc": "2.0", "method": "event.notify", "params": batch}),
    )
    .await;
}

/// Answers `session.subscribe`: the result, the replay batch, the live
/// marker, then live events as they are pushed.
async fn subscribe(
    state: &Arc<ServerState>,
    writer: &Arc<tokio::sync::Mutex<OwnedWriteHalf>>,
    id: Value,
    params: &Value,
) {
    // Subscribe to live delivery before reading the log so nothing is lost.
    let mut live = state.live.subscribe();
    let mut stream_live = state.stream_live.subscribe();
    let log = state.events.lock().unwrap().clone();
    let head = log.len() as u64;
    let after = params["after_sequence"].as_u64().unwrap_or(head);
    let subscription = format!(
        "sub_{:04}",
        state.next_subscription.fetch_add(1, Ordering::SeqCst)
    );
    send(
        writer,
        &json!({"jsonrpc": "2.0", "id": id, "result": {
            "subscription_id": subscription, "session_id": SESSION, "after_sequence": after,
            "replayed_through": head, "snapshot_recommended": false,
        }}),
    )
    .await;
    let replay: Vec<Value> = log
        .into_iter()
        .filter(|e| e["sequence"].as_u64().unwrap_or(0) > after)
        .collect();
    if !replay.is_empty() {
        notify_batch(writer, &subscription, "replay", after, head, replay).await;
    }
    notify_batch(writer, &subscription, "live", head, head, Vec::new()).await;

    let stream_writer = Arc::clone(writer);
    let stream_subscription = subscription.clone();
    tokio::spawn(async move {
        while let Ok(update) = stream_live.recv().await {
            let params = json!({
                "subscription_id": stream_subscription, "session_id": SESSION,
                "updates": [update],
            });
            send(
                &stream_writer,
                &json!({"jsonrpc": "2.0", "method": "stream.notify", "params": params}),
            )
            .await;
        }
    });
    let writer = Arc::clone(writer);
    tokio::spawn(async move {
        while let Ok(event) = live.recv().await {
            let sequence = event["sequence"].as_u64().unwrap_or(0);
            if sequence <= head {
                continue;
            }
            notify_batch(
                &writer,
                &subscription,
                "live",
                sequence - 1,
                sequence,
                vec![event],
            )
            .await;
        }
    });
}

async fn connection(state: Arc<ServerState>, stream: UnixStream) {
    let (reader, writer) = stream.into_split();
    let writer = Arc::new(tokio::sync::Mutex::new(writer));
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(method) = message["method"].as_str().map(str::to_owned) else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let id = message.get("id").cloned();
        state.calls.lock().unwrap().push(Call {
            method: method.clone(),
            params: params.clone(),
            meta: message.get("meta").cloned().unwrap_or(Value::Null),
            is_notification: id.is_none(),
        });
        let Some(id) = id else {
            continue;
        };
        let scripted = (state.handler)(&method, &params);
        if scripted.is_none() && method == "session.subscribe" {
            subscribe(&state, &writer, id, &params).await;
            continue;
        }
        let reply = scripted.unwrap_or_else(|| default_reply(&state, &method, &params));
        let response = match reply {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
        };
        send(&writer, &response).await;
    }
}

/// Accepts connections until the task is aborted.
pub async fn serve(listener: UnixListener, state: Arc<ServerState>) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        tokio::spawn(connection(Arc::clone(&state), stream));
    }
}

/// A handler that scripts nothing.
pub fn no_script() -> Handler {
    Arc::new(|_, _| None)
}

/// A handler answering the listed methods with fixed results.
pub fn script(replies: Vec<(&'static str, Result<Value, RpcError>)>) -> Handler {
    Arc::new(move |method, _| {
        replies
            .iter()
            .find(|(name, _)| *name == method)
            .map(|(_, reply)| reply.clone())
    })
}

/// A private (0700) directory under a fresh temp dir, as the runtime dir.
pub fn private_dir(root: &Path, name: &str) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

/// A running fake server in a temp directory.
pub struct FakeServer {
    pub state: Arc<ServerState>,
    pub socket: PathBuf,
    pub dir: tempfile::TempDir,
    task: tokio::task::JoinHandle<()>,
}

impl FakeServer {
    /// Binds `<tmp>/run/craft.sock` and serves `handler`.
    pub async fn start(handler: Handler) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = private_dir(dir.path(), "run").join("craft.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let state = ServerState::new(handler);
        let task = tokio::spawn(serve(listener, Arc::clone(&state)));
        Self {
            state,
            socket,
            dir,
            task,
        }
    }

    /// Stops accepting and removes nothing (the socket file stays).
    pub fn stop(&self) {
        self.task.abort();
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}
