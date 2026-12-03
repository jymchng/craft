//! A minimal JSON-RPC test client over WebSocket, unix socket and HTTP.
//!
//! Deliberately independent of `craft-client`: raw `serde_json::Value`s over
//! real sockets, so the tests exercise the documented wire protocol only.

#![allow(dead_code)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

pub const TIMEOUT: Duration = Duration::from_secs(10);

type Pending = Arc<std::sync::Mutex<HashMap<i64, oneshot::Sender<Value>>>>;

/// A bidirectional JSON-RPC connection (WebSocket or unix socket).
pub struct Conn {
    tx: mpsc::UnboundedSender<Option<String>>,
    pending: Pending,
    notifications: Mutex<mpsc::UnboundedReceiver<Value>>,
    server_requests: Mutex<mpsc::UnboundedReceiver<Value>>,
    closed: Arc<std::sync::atomic::AtomicBool>,
    close_info: Arc<std::sync::Mutex<Option<String>>>,
    next: AtomicI64,
}

impl Conn {
    fn start(
        tx: mpsc::UnboundedSender<Option<String>>,
        mut incoming: mpsc::UnboundedReceiver<Result<String, String>>,
    ) -> Self {
        let pending: Pending = Arc::default();
        let (note_tx, note_rx) = mpsc::unbounded_channel();
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let close_info = Arc::new(std::sync::Mutex::new(None));
        let p = Arc::clone(&pending);
        let c = Arc::clone(&closed);
        let ci = Arc::clone(&close_info);
        tokio::spawn(async move {
            while let Some(msg) = incoming.recv().await {
                match msg {
                    Ok(text) => {
                        let Ok(v) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        let has_outcome = v.get("result").is_some() || v.get("error").is_some();
                        if has_outcome {
                            let waiter = v
                                .get("id")
                                .and_then(Value::as_i64)
                                .and_then(|id| p.lock().unwrap().remove(&id));
                            match waiter {
                                Some(tx) => {
                                    let _ = tx.send(v);
                                }
                                // Unmatched responses (errors with a null id) are
                                // surfaced like notifications.
                                None => {
                                    let _ = note_tx.send(v);
                                }
                            }
                        } else if v.get("id").is_some() {
                            let _ = req_tx.send(v);
                        } else {
                            let _ = note_tx.send(v);
                        }
                    }
                    Err(info) => {
                        *ci.lock().unwrap() = Some(info);
                        break;
                    }
                }
            }
            c.store(true, Ordering::SeqCst);
            p.lock().unwrap().clear();
        });
        Self {
            tx,
            pending,
            notifications: Mutex::new(note_rx),
            server_requests: Mutex::new(req_rx),
            closed,
            close_info,
            next: AtomicI64::new(1),
        }
    }

    pub async fn websocket(url: &str, bearer: Option<&str>) -> Result<Self, String> {
        let mut request = url.into_client_request().map_err(|e| e.to_string())?;
        if let Some(t) = bearer {
            request
                .headers_mut()
                .insert("authorization", format!("Bearer {t}").parse().unwrap());
        }
        let (ws, _) = tokio_tungstenite::connect_async(request)
            .await
            .map_err(|e| e.to_string())?;
        let (mut sink, mut stream) = ws.split();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Option<String>>();
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(m) = out_rx.recv().await {
                match m {
                    Some(t) => {
                        if sink.send(Message::Text(t.into())).await.is_err() {
                            break;
                        }
                    }
                    None => {
                        let _ = sink.close().await;
                        break;
                    }
                }
            }
        });
        tokio::spawn(async move {
            while let Some(m) = stream.next().await {
                match m {
                    Ok(Message::Text(t)) => {
                        let _ = in_tx.send(Ok(t.as_str().to_owned()));
                    }
                    Ok(Message::Close(frame)) => {
                        let info = frame.map_or("closed".to_owned(), |f| {
                            format!("{} {}", u16::from(f.code), f.reason)
                        });
                        let _ = in_tx.send(Err(info));
                        return;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        let _ = in_tx.send(Err(e.to_string()));
                        return;
                    }
                }
            }
            let _ = in_tx.send(Err("eof".to_owned()));
        });
        Ok(Self::start(out_tx, in_rx))
    }

    pub async fn unix(path: &Path) -> std::io::Result<Self> {
        let stream = tokio::net::UnixStream::connect(path).await?;
        let (read, mut write) = stream.into_split();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Option<String>>();
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(m) = out_rx.recv().await {
                match m {
                    Some(t) => {
                        if write.write_all(format!("{t}\n").as_bytes()).await.is_err() {
                            break;
                        }
                    }
                    None => {
                        let _ = write.shutdown().await;
                        break;
                    }
                }
            }
        });
        tokio::spawn(async move {
            let mut lines = BufReader::new(read).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(l)) => {
                        let _ = in_tx.send(Ok(l));
                    }
                    Ok(None) => {
                        let _ = in_tx.send(Err("eof".to_owned()));
                        return;
                    }
                    Err(e) => {
                        let _ = in_tx.send(Err(e.to_string()));
                        return;
                    }
                }
            }
        });
        Ok(Self::start(out_tx, in_rx))
    }

    /// Sends a raw frame as is.
    pub fn send_raw(&self, text: &str) {
        let _ = self.tx.send(Some(text.to_owned()));
    }

    /// Calls a method and returns the whole JSON-RPC response object.
    pub async fn call_full(&self, method: &str, params: Value, meta: Option<Value>) -> Value {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let mut msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if let Some(m) = meta {
            msg["meta"] = m;
        }
        self.send_raw(&msg.to_string());
        match tokio::time::timeout(TIMEOUT, rx).await {
            Ok(Ok(v)) => v,
            Ok(Err(_)) => json!({"error": {"code": 0, "message": "connection closed"}}),
            Err(_) => json!({"error": {"code": 0, "message": "timeout"}}),
        }
    }

    /// Calls a method; `Ok(result)` or `Err(error object)`.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, Value> {
        into_result(self.call_full(method, params, None).await)
    }

    /// Calls with request metadata (idempotency key, correlation id).
    pub async fn call_meta(&self, method: &str, params: Value, meta: Value) -> Value {
        self.call_full(method, params, Some(meta)).await
    }

    /// Sends a notification.
    pub fn notify(&self, method: &str, params: Value) {
        self.send_raw(&json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string());
    }

    /// Answers a server-initiated request.
    pub fn respond(&self, id: &Value, result: Value) {
        self.send_raw(&json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string());
    }

    /// Next notification (any method), with timeout.
    pub async fn next_notification(&self, timeout: Duration) -> Option<Value> {
        tokio::time::timeout(timeout, self.notifications.lock().await.recv())
            .await
            .ok()
            .flatten()
    }

    /// Next `event.notify` params, skipping other notifications.
    pub async fn next_batch(&self, timeout: Duration) -> Option<Value> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let n = self.next_notification(left).await?;
            if n["method"] == "event.notify" {
                return Some(n["params"].clone());
            }
        }
    }

    /// Next server-initiated request.
    pub async fn next_server_request(&self, timeout: Duration) -> Option<Value> {
        tokio::time::timeout(timeout, self.server_requests.lock().await.recv())
            .await
            .ok()
            .flatten()
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn close_info(&self) -> Option<String> {
        self.close_info.lock().unwrap().clone()
    }

    /// Waits until the connection is closed by the peer.
    pub async fn wait_closed(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        while tokio::time::Instant::now() < deadline {
            if self.is_closed() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        self.is_closed()
    }

    pub fn close(&self) {
        let _ = self.tx.send(None);
    }
}

/// `Ok(result)` or `Err(error)` of a response object.
pub fn into_result(v: Value) -> Result<Value, Value> {
    if let Some(e) = v.get("error") {
        Err(e.clone())
    } else {
        Ok(v["result"].clone())
    }
}

/// The craft error kind of an error object.
pub fn kind(err: &Value) -> &str {
    err["data"]["kind"].as_str().unwrap_or("")
}

/// The JSON-RPC code of an error object.
pub fn code(err: &Value) -> i64 {
    err["code"].as_i64().unwrap_or(0)
}

/// POST /rpc helper.
pub struct Http {
    pub base: String,
    pub client: reqwest::Client,
    pub bearer: Option<String>,
    next: AtomicI64,
}

impl Http {
    pub fn new(base: &str, bearer: Option<&str>) -> Self {
        Self {
            base: base.to_owned(),
            client: reqwest::Client::new(),
            bearer: bearer.map(str::to_owned),
            next: AtomicI64::new(1),
        }
    }

    pub async fn raw(&self, body: String) -> reqwest::Response {
        let mut req = self
            .client
            .post(format!("{}/rpc", self.base))
            .header("content-type", "application/json")
            .body(body);
        if let Some(t) = &self.bearer {
            req = req.bearer_auth(t);
        }
        req.send().await.unwrap()
    }

    /// Returns (HTTP status, JSON-RPC response).
    pub async fn call_full(
        &self,
        method: &str,
        params: Value,
        meta: Option<Value>,
    ) -> (u16, Value) {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let mut msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if let Some(m) = meta {
            msg["meta"] = m;
        }
        let resp = self.raw(msg.to_string()).await;
        let status = resp.status().as_u16();
        let v = resp.json::<Value>().await.unwrap_or(Value::Null);
        (status, v)
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value, Value> {
        into_result(self.call_full(method, params, None).await.1)
    }
}
