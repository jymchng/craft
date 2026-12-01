//! [`McpClient`]: one initialized connection to one MCP server.
//!
//! A client owns its transport and a dispatcher task that routes everything
//! the server sends:
//!
//! * responses complete the matching pending request;
//! * `notifications/progress` go to the caller that asked for progress;
//! * `notifications/*/list_changed` become [`ServerNotice`]s (coalescable
//!   hints on a small bounded channel);
//! * `notifications/message` and other log output go to the server's
//!   [`LogRing`];
//! * server requests: `ping` is answered, everything else (`sampling`,
//!   `roots`, `elicitation`, ...) is refused with "method not found" because
//!   this client declares none of those capabilities.
//!
//! Every request has a timeout. A request that times out or is cancelled by
//! its caller is followed by `notifications/cancelled` (never for
//! `initialize`, as the specification requires). When the transport closes,
//! every pending request fails at once.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::error::McpError;
use crate::jsonrpc::{self, Incoming, codes};
use crate::limits::McpLimits;
use crate::log::LogRing;
use crate::protocol::{
    CallToolResult, InitializeResult, LATEST_PROTOCOL_VERSION, McpPrompt, McpPromptResult,
    McpResource, McpResourceContents, McpToolInfo, is_supported_version, methods,
};
use crate::sanitize::one_line;
use crate::transport::http::HttpTransport;
use crate::transport::stdio::StdioTransport;
use crate::transport::{Inbound, OutKind, Outgoing, Transport, TransportSpec};

/// Capacity of the transport-to-dispatcher channel.
const INBOUND_CAPACITY: usize = 256;
/// Answers to server requests waiting to be sent.
const REPLY_CAPACITY: usize = 16;
/// Capacity of the notice channel (notices are coalescable hints).
const NOTICE_CAPACITY: usize = 8;
/// Bound on sending a `notifications/cancelled` or a reply to the server.
const SIDE_SEND_TIMEOUT: Duration = Duration::from_secs(2);

/// A progress notification for one request.
#[derive(Debug, Clone, PartialEq)]
pub struct McpProgress {
    /// Progress so far.
    pub progress: f64,
    /// Total, if known.
    pub total: Option<f64>,
    /// Sanitized message.
    pub message: Option<String>,
}

/// Something changed on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerNotice {
    /// `notifications/tools/list_changed`.
    ToolsChanged,
    /// `notifications/resources/list_changed`.
    ResourcesChanged,
    /// `notifications/prompts/list_changed`.
    PromptsChanged,
}

/// Options of a client.
#[derive(Debug, Clone)]
pub struct ClientOptions {
    /// Name of the server (logs and errors).
    pub server: String,
    /// Bounds.
    pub limits: McpLimits,
    /// Default timeout of requests other than tool calls.
    pub request_timeout: Duration,
    /// Where server log output goes.
    pub logs: Arc<LogRing>,
}

/// Per-call options of [`McpClient::call_tool`].
#[derive(Debug, Clone)]
pub struct CallOptions {
    /// Give up (and cancel on the server) after this long.
    pub timeout: Duration,
    /// Cancel (on the server too) when this fires.
    pub cancel: CancellationToken,
    /// Receives progress notifications (best effort; dropped when full).
    pub progress: Option<mpsc::Sender<McpProgress>>,
}

struct Pending {
    tx: oneshot::Sender<Result<Value, McpError>>,
    progress: Option<mpsc::Sender<McpProgress>>,
}

struct Shared {
    server: String,
    transport: Arc<dyn Transport>,
    pending: Mutex<HashMap<u64, Pending>>,
    next_id: AtomicU64,
    closed: CancellationToken,
    close_reason: Mutex<Option<String>>,
    limits: McpLimits,
    logs: Arc<LogRing>,
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpClientShared")
            .field("server", &self.server)
            .field("closed", &self.closed.is_cancelled())
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn reason(&self) -> String {
        lock(&self.close_reason)
            .clone()
            .unwrap_or_else(|| "the connection is closed".to_owned())
    }

    fn mark_closed(&self, reason: &str) {
        {
            let mut r = lock(&self.close_reason);
            if r.is_none() {
                *r = Some(one_line(reason, 512));
            }
        }
        self.closed.cancel();
        let pending: Vec<Pending> = lock(&self.pending).drain().map(|(_, p)| p).collect();
        let reason = self.reason();
        for p in pending {
            let _ = p.tx.send(Err(McpError::Closed(reason.clone())));
        }
    }

    async fn send_value(&self, kind: OutKind, value: &Value) -> Result<(), McpError> {
        let body = serde_json::to_vec(value)
            .map_err(|e| McpError::InvalidResponse(format!("serialize: {e}")))?;
        self.transport.send(Outgoing { kind, body }).await
    }

    async fn notify(&self, method: &str, params: Option<Value>) {
        let msg = jsonrpc::notification(method, params);
        let send = self.send_value(OutKind::Notification, &msg);
        if let Ok(Err(e)) = tokio::time::timeout(SIDE_SEND_TIMEOUT, send).await {
            tracing::debug!(server = %self.server, error = %e, method, "MCP notification not sent");
        }
    }

    async fn reply(&self, value: Value) {
        let send = self.send_value(OutKind::Response, &value);
        let _ = tokio::time::timeout(SIDE_SEND_TIMEOUT, send).await;
    }

    fn progress(&self, params: Option<&Value>) {
        let Some(p) = params.and_then(Value::as_object) else {
            return;
        };
        let Some(token) = p.get("progressToken").and_then(Value::as_u64) else {
            return;
        };
        let Some(progress) = p.get("progress").and_then(Value::as_f64) else {
            return;
        };
        let update = McpProgress {
            progress,
            total: p.get("total").and_then(Value::as_f64),
            message: p
                .get("message")
                .and_then(Value::as_str)
                .map(|m| one_line(m, 256)),
        };
        if let Some(tx) = lock(&self.pending)
            .get(&token)
            .and_then(|e| e.progress.as_ref())
        {
            let _ = tx.try_send(update);
        }
    }

    fn log_message(&self, params: Option<&Value>) {
        let level = params
            .and_then(|p| p.get("level"))
            .and_then(Value::as_str)
            .unwrap_or("info");
        let data = params
            .and_then(|p| p.get("data"))
            .map_or_else(String::new, |d| match d {
                Value::String(s) => s.clone(),
                other => {
                    let mut s = other.to_string();
                    crate::sanitize::truncate_bytes(&mut s, self.limits.log_line_bytes);
                    s
                }
            });
        self.logs
            .push("log", &format!("{}: {data}", one_line(level, 16)));
    }
}

async fn reply_loop(shared: Arc<Shared>, mut replies: mpsc::Receiver<Value>) {
    while let Some(reply) = replies.recv().await {
        shared.reply(reply).await;
    }
}

async fn dispatch(
    shared: Arc<Shared>,
    mut inbound: mpsc::Receiver<Inbound>,
    notices: mpsc::Sender<ServerNotice>,
    replies: mpsc::Sender<Value>,
) {
    let reason = loop {
        let Some(item) = inbound.recv().await else {
            break "the transport stopped".to_owned();
        };
        match item {
            Inbound::Closed(reason) => break reason,
            Inbound::RequestFailed { id, error } => {
                if let Some(p) = lock(&shared.pending).remove(&id) {
                    let _ = p.tx.send(Err(error));
                }
            }
            Inbound::Message(Incoming::Response { id, outcome }) => {
                let entry = id
                    .as_client_id()
                    .and_then(|id| lock(&shared.pending).remove(&id));
                match entry {
                    Some(p) => {
                        let _ =
                            p.tx.send(outcome.map_err(|e| McpError::rpc(e.code, &e.message)));
                    }
                    None => {
                        tracing::debug!(server = %shared.server, "MCP response for an unknown request id ignored")
                    }
                }
            }
            Inbound::Message(Incoming::Notification { method, params }) => match method.as_str() {
                methods::PROGRESS => shared.progress(params.as_ref()),
                methods::MESSAGE => shared.log_message(params.as_ref()),
                methods::TOOLS_LIST_CHANGED => {
                    let _ = notices.try_send(ServerNotice::ToolsChanged);
                }
                methods::RESOURCES_LIST_CHANGED => {
                    let _ = notices.try_send(ServerNotice::ResourcesChanged);
                }
                methods::PROMPTS_LIST_CHANGED => {
                    let _ = notices.try_send(ServerNotice::PromptsChanged);
                }
                _ => {}
            },
            Inbound::Message(Incoming::Request { id, method, .. }) => {
                let reply = if method == methods::PING {
                    jsonrpc::response(&id, json!({}))
                } else {
                    jsonrpc::error_response(
                        &id,
                        codes::METHOD_NOT_FOUND,
                        "this client does not support the method",
                    )
                };
                // Answered by the replier task, so a server flooding requests
                // cannot stall the routing of its own responses; excess
                // requests are dropped (the server times them out).
                let _ = replies.try_send(reply);
            }
        }
    };
    shared.mark_closed(&reason);
}

/// Removes a pending entry when the request future ends for any reason.
struct PendingGuard<'a> {
    shared: &'a Shared,
    id: u64,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        lock(&self.shared.pending).remove(&self.id);
    }
}

/// An initialized connection to one MCP server.
///
/// Dropping it aborts the dispatcher and drops the transport (a stdio server
/// is killed). Prefer [`McpClient::close`], which lets the server exit.
pub struct McpClient {
    shared: Arc<Shared>,
    dispatcher: JoinHandle<()>,
    replier: JoinHandle<()>,
    init: InitializeResult,
    notices: Mutex<Option<mpsc::Receiver<ServerNotice>>>,
    request_timeout: Duration,
}

impl fmt::Debug for McpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpClient")
            .field("server", &self.shared.server)
            .field("protocol_version", &self.init.protocol_version)
            .field("closed", &self.shared.closed.is_cancelled())
            .finish_non_exhaustive()
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        self.dispatcher.abort();
        self.replier.abort();
    }
}

impl McpClient {
    /// Start the transport and run the handshake (`initialize`, version
    /// negotiation, `notifications/initialized`), bounded by `startup`.
    ///
    /// # Errors
    ///
    /// [`McpError::Connect`] (spawn/connect failures),
    /// [`McpError::UnsupportedVersion`], [`McpError::Rpc`] (the server refused
    /// the handshake), [`McpError::Timeout`], [`McpError::Closed`].
    pub async fn connect(
        spec: &TransportSpec,
        options: ClientOptions,
        startup: Duration,
    ) -> Result<Self, McpError> {
        let (in_tx, in_rx) = mpsc::channel(INBOUND_CAPACITY);
        let transport: Arc<dyn Transport> = match spec {
            TransportSpec::Stdio(s) => Arc::new(StdioTransport::spawn(
                s,
                in_tx,
                Arc::clone(&options.logs),
                &options.limits,
                options.request_timeout,
            )?),
            TransportSpec::Http(h) => Arc::new(HttpTransport::new(h, in_tx, &options.limits)?),
        };
        let shared = Arc::new(Shared {
            server: options.server.clone(),
            transport,
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            closed: CancellationToken::new(),
            close_reason: Mutex::new(None),
            limits: options.limits.clone(),
            logs: options.logs,
        });
        let (notice_tx, notice_rx) = mpsc::channel(NOTICE_CAPACITY);
        let (reply_tx, reply_rx) = mpsc::channel(REPLY_CAPACITY);
        let dispatcher = tokio::spawn(dispatch(
            Arc::clone(&shared),
            in_rx,
            notice_tx,
            reply_tx,
        ));
        let replier = tokio::spawn(reply_loop(Arc::clone(&shared), reply_rx));
        let mut client = Self {
            shared,
            dispatcher,
            replier,
            init: InitializeResult::default(),
            notices: Mutex::new(Some(notice_rx)),
            request_timeout: options.request_timeout,
        };
        match client.handshake(startup).await {
            Ok(init) => {
                client.init = init;
                Ok(client)
            }
            Err(e) => {
                client.close(options.limits.close_grace).await;
                Err(e)
            }
        }
    }

    async fn handshake(&self, startup: Duration) -> Result<InitializeResult, McpError> {
        let params = json!({
            "protocolVersion": LATEST_PROTOCOL_VERSION,
            // No roots, sampling or elicitation: servers must not ask for them.
            "capabilities": {},
            "clientInfo": {
                "name": "craft",
                "title": "craft",
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        let value = self
            .request_raw(methods::INITIALIZE, Some(params), startup, None, None)
            .await?;
        let init: InitializeResult = serde_json::from_value(value)
            .map_err(|e| McpError::InvalidResponse(format!("initialize result: {e}")))?;
        if !is_supported_version(&init.protocol_version) {
            return Err(McpError::UnsupportedVersion(one_line(
                &init.protocol_version,
                32,
            )));
        }
        self.shared.notify(methods::INITIALIZED, None).await;
        self.shared.transport.on_initialized(&init.protocol_version);
        Ok(init)
    }

    async fn request_raw(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
        cancel: Option<&CancellationToken>,
        progress: Option<mpsc::Sender<McpProgress>>,
    ) -> Result<Value, McpError> {
        let shared = &*self.shared;
        if shared.closed.is_cancelled() {
            return Err(McpError::Closed(shared.reason()));
        }
        let id = shared.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        let wants_progress = progress.is_some();
        {
            let mut pending = lock(&shared.pending);
            if pending.len() >= shared.limits.max_pending_requests {
                return Err(McpError::Busy);
            }
            pending.insert(id, Pending { tx, progress });
        }
        let _guard = PendingGuard { shared, id };
        let params = if wants_progress {
            let mut p = match params {
                Some(Value::Object(m)) => m,
                _ => Map::new(),
            };
            p.insert("_meta".to_owned(), json!({ "progressToken": id }));
            Some(Value::Object(p))
        } else {
            params
        };
        let message = jsonrpc::request(id, method, params);
        let never = CancellationToken::new();
        let cancel = cancel.unwrap_or(&never);
        let cancellable = method != methods::INITIALIZE;
        // An answer that already arrived wins over a close that followed it
        // (a server may answer and exit), hence the answer is polled first.
        let outcome = tokio::select! {
            biased;
            r = async {
                shared
                    .send_value(
                        OutKind::Request { id, method: method.to_owned(), timeout },
                        &message,
                    )
                    .await?;
                rx.await.unwrap_or_else(|_| Err(McpError::Closed(shared.reason())))
            } => r,
            () = cancel.cancelled() => Err(McpError::Cancelled),
            () = shared.closed.cancelled() => Err(McpError::Closed(shared.reason())),
            () = tokio::time::sleep(timeout) => Err(McpError::Timeout(timeout)),
        };
        if cancellable && matches!(outcome, Err(McpError::Cancelled | McpError::Timeout(_))) {
            let reason = if matches!(outcome, Err(McpError::Cancelled)) {
                "cancelled by the client"
            } else {
                "timed out"
            };
            shared
                .notify(
                    methods::CANCELLED,
                    Some(json!({ "requestId": id, "reason": reason })),
                )
                .await;
        }
        outcome
    }

    async fn request<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Option<Value>,
    ) -> Result<T, McpError> {
        let value = self
            .request_raw(method, params, self.request_timeout, None, None)
            .await?;
        serde_json::from_value(value)
            .map_err(|e| McpError::InvalidResponse(format!("{method}: {e}")))
    }

    /// Fetch every page of a paginated list, bounded by
    /// [`McpLimits::max_pages`] and `max_items`.
    async fn list_all<T: DeserializeOwned>(
        &self,
        method: &str,
        key: &str,
        max_items: usize,
    ) -> Result<Vec<T>, McpError> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..self.shared.limits.max_pages {
            let params = cursor.as_ref().map(|c| json!({ "cursor": c }));
            let page: Map<String, Value> = self.request(method, params).await?;
            let items = match page.get(key) {
                Some(Value::Array(items)) => items,
                None => return Ok(out),
                Some(_) => {
                    return Err(McpError::InvalidResponse(format!(
                        "{method}: `{key}` is not a list"
                    )));
                }
            };
            for item in items {
                if out.len() >= max_items {
                    return Ok(out);
                }
                // A malformed entry is skipped, not fatal.
                if let Ok(v) = serde_json::from_value::<T>(item.clone()) {
                    out.push(v);
                }
            }
            match page.get("nextCursor").and_then(Value::as_str) {
                Some(next) if !next.is_empty() && seen.insert(next.to_owned()) => {
                    cursor = Some(next.chars().take(1024).collect());
                }
                _ => return Ok(out),
            }
        }
        tracing::warn!(server = %self.shared.server, method, "MCP list truncated after the page limit");
        Ok(out)
    }

    /// What the server said about itself in the handshake.
    #[must_use]
    pub fn server_info(&self) -> &InitializeResult {
        &self.init
    }

    /// The negotiated protocol revision.
    #[must_use]
    pub fn protocol_version(&self) -> &str {
        &self.init.protocol_version
    }

    /// Take the notice receiver (once).
    pub fn take_notices(&self) -> Option<mpsc::Receiver<ServerNotice>> {
        lock(&self.notices).take()
    }

    /// Whether the connection is closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.shared.closed.is_cancelled()
    }

    /// Resolves when the connection closes; returns the reason.
    pub async fn closed(&self) -> String {
        self.shared.closed.cancelled().await;
        self.shared.reason()
    }

    /// Process id of a stdio server.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.shared.transport.pid()
    }

    /// `ping`.
    ///
    /// # Errors
    ///
    /// Any request failure.
    pub async fn ping(&self) -> Result<(), McpError> {
        self.request::<Value>(methods::PING, None).await.map(|_| ())
    }

    /// Every tool (paginated). Empty when the server has no tools capability.
    ///
    /// # Errors
    ///
    /// Any request failure.
    pub async fn list_tools(&self) -> Result<Vec<McpToolInfo>, McpError> {
        if self.init.capabilities.tools.is_none() {
            return Ok(Vec::new());
        }
        self.list_all(methods::TOOLS_LIST, "tools", self.shared.limits.max_tools)
            .await
    }

    /// Call a tool.
    ///
    /// # Errors
    ///
    /// [`McpError::Timeout`], [`McpError::Cancelled`] (a cancellation
    /// notification was sent in both cases), [`McpError::Rpc`], transport
    /// failures. A tool-level failure is `Ok` with
    /// [`CallToolResult::is_error`].
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        options: CallOptions,
    ) -> Result<CallToolResult, McpError> {
        let params = json!({ "name": name, "arguments": arguments });
        let value = self
            .request_raw(
                methods::TOOLS_CALL,
                Some(params),
                options.timeout,
                Some(&options.cancel),
                options.progress,
            )
            .await?;
        serde_json::from_value(value)
            .map_err(|e| McpError::InvalidResponse(format!("tools/call: {e}")))
    }

    /// Every resource (paginated).
    ///
    /// # Errors
    ///
    /// [`McpError::NotSupported`] without the resources capability; request
    /// failures.
    pub async fn list_resources(&self) -> Result<Vec<McpResource>, McpError> {
        if self.init.capabilities.resources.is_none() {
            return Err(McpError::NotSupported("resources"));
        }
        self.list_all(
            methods::RESOURCES_LIST,
            "resources",
            self.shared.limits.max_list_items,
        )
        .await
    }

    /// Read a resource.
    ///
    /// # Errors
    ///
    /// [`McpError::NotSupported`] without the resources capability; request
    /// failures.
    pub async fn read_resource(&self, uri: &str) -> Result<Vec<McpResourceContents>, McpError> {
        if self.init.capabilities.resources.is_none() {
            return Err(McpError::NotSupported("resources"));
        }
        #[derive(serde::Deserialize)]
        struct Read {
            #[serde(default)]
            contents: Vec<McpResourceContents>,
        }
        let r: Read = self
            .request(methods::RESOURCES_READ, Some(json!({ "uri": uri })))
            .await?;
        Ok(r.contents)
    }

    /// Every prompt (paginated).
    ///
    /// # Errors
    ///
    /// [`McpError::NotSupported`] without the prompts capability; request
    /// failures.
    pub async fn list_prompts(&self) -> Result<Vec<McpPrompt>, McpError> {
        if self.init.capabilities.prompts.is_none() {
            return Err(McpError::NotSupported("prompts"));
        }
        self.list_all(
            methods::PROMPTS_LIST,
            "prompts",
            self.shared.limits.max_list_items,
        )
        .await
    }

    /// Render a prompt.
    ///
    /// # Errors
    ///
    /// [`McpError::NotSupported`] without the prompts capability; request
    /// failures.
    pub async fn get_prompt(
        &self,
        name: &str,
        arguments: &BTreeMap<String, String>,
    ) -> Result<McpPromptResult, McpError> {
        if self.init.capabilities.prompts.is_none() {
            return Err(McpError::NotSupported("prompts"));
        }
        self.request(
            methods::PROMPTS_GET,
            Some(json!({ "name": name, "arguments": arguments })),
        )
        .await
    }

    /// Stop at once without waiting (shutdown backstop): pending requests
    /// fail and a stdio server's process group is killed.
    pub fn kill(&self) {
        self.shared.mark_closed("killed");
        self.shared.transport.kill();
        self.dispatcher.abort();
        self.replier.abort();
    }

    /// Close the connection: pending requests fail, the transport closes
    /// gracefully within `grace` (a stdio server is then killed).
    pub async fn close(&self, grace: Duration) {
        self.shared.mark_closed("closed by the client");
        self.shared.transport.close(grace).await;
        self.dispatcher.abort();
        self.replier.abort();
    }
}
