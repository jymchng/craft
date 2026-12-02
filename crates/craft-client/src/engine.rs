//! The shared connection core: handshake, supervision (reconnection), the
//! request pipeline with retries, and dispatch of server-initiated traffic.
//!
//! Task ownership (nothing is detached):
//!
//! * the **supervisor** and every **subscription actor** live in the
//!   `JoinSet` of [`ClientInner`](crate::client);
//! * each **link** (connection) has a writer and a reader in a `JoinSet` owned
//!   by the supervisor; the reader owns the server-request handler tasks;
//! * everything stops through the client's root `CancellationToken`, and a
//!   `JoinSet` drop aborts whatever is left.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use craft_protocol::capabilities::{CapabilitySet, ServerCapabilities, require_capability};
use craft_protocol::dto::ClientInfo;
use craft_protocol::error::ErrorKind;
use craft_protocol::events::{
    PermissionRequestResult, PresenceNotifyParams, ServerNotification, ServerRequest,
};
use craft_protocol::ids::{ClientId, ConnectionId, CorrelationId, IdempotencyKey};
use craft_protocol::jsonrpc::{self, Message, RequestId, RequestMeta, ResponseMeta, RpcError};
use craft_protocol::methods::{
    AuthAuthenticateParams, AuthRequirement, ClientHelloParams, Credentials, Idempotency, Method,
    Principal, Request as TypedRequest, Response as TypedResponse,
};
use craft_protocol::version::{ProtocolVersion, VersionRange};
use serde_json::Value;
use tokio::sync::{Semaphore, broadcast, watch};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::error::{ClientError, TransportError};
use crate::link::{Closure, Link, lock};
use crate::options::{Auth, ConnectOptions, CorrelationIdGenerator, ReconnectPolicy, RetryPolicy};
use crate::server_requests::{
    ServerRequestContext, ServerRequestHandler, cancelled_error, capability_not_negotiated,
    no_handler_error, overloaded_error,
};
use crate::subscription::Routes;
use crate::transport::Transport;
use crate::util::{TaskCounter, join_with_deadline};

/// What the server told the client in `client.hello` / `auth.authenticate`.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ServerInfo {
    /// Registry id of this client (kept across reconnects via `resume_client_id`).
    pub client_id: ClientId,
    /// Id of the current connection.
    pub connection_id: ConnectionId,
    /// The negotiated protocol version.
    pub protocol_version: ProtocolVersion,
    /// Negotiated capabilities: the intersection of client and server sets.
    pub capabilities: CapabilitySet,
    /// What the server offers (features, methods, event types, limits).
    pub server: ServerCapabilities,
    /// Authentication requirements announced by the server.
    pub auth: AuthRequirement,
    /// The authenticated principal, when credentials were presented.
    pub principal: Option<Principal>,
}

/// Why the client is closed.
#[derive(Debug, Clone)]
pub(crate) enum CloseCause {
    ByClient,
    Failed(String),
}

impl CloseCause {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::ByClient => "closed by the client".to_owned(),
            Self::Failed(reason) => reason.clone(),
        }
    }
}

/// The connection state published to waiters and subscriptions.
#[derive(Debug, Clone)]
pub(crate) enum LinkState {
    Connected(Arc<Link>),
    Reconnecting { attempt: u32, cause: String },
    Closed(CloseCause),
}

/// Frozen configuration shared by the core's tasks.
pub(crate) struct Config {
    pub client_info: ClientInfo,
    pub capabilities: CapabilitySet,
    pub required_server_capabilities: CapabilitySet,
    pub protocol: VersionRange,
    pub request_timeout: Duration,
    pub connect_timeout: Duration,
    pub reconnect: ReconnectPolicy,
    pub retry: RetryPolicy,
    pub correlation_ids: CorrelationIdGenerator,
    pub auto_idempotency_keys: bool,
    pub send_queue: usize,
    pub server_request_timeout: Duration,
    pub max_server_requests: usize,
    pub close_deadline: Duration,
}

#[derive(Default)]
struct Identity {
    client_id: Option<ClientId>,
    session_token: Option<craft_protocol::methods::Secret>,
}

pub(crate) struct Core {
    pub(crate) cfg: Config,
    auth: Auth,
    transport: Arc<dyn Transport>,
    pub(crate) root: CancellationToken,
    link_tx: watch::Sender<LinkState>,
    next_id: AtomicU64,
    next_generation: AtomicU64,
    pub(crate) routes: Routes,
    handler: RwLock<Option<Arc<dyn ServerRequestHandler>>>,
    identity: Mutex<Identity>,
    info: RwLock<Option<Arc<ServerInfo>>>,
    presence: broadcast::Sender<PresenceNotifyParams>,
    feed: broadcast::Sender<crate::client::FeedStreamItem>,
    pub(crate) tasks: TaskCounter,
    pub(crate) closing: AtomicBool,
}

/// A connected link plus the tasks that serve it.
pub(crate) struct Established {
    pub(crate) link: Arc<Link>,
    pub(crate) tasks: JoinSet<()>,
}

/// Result of a typed call with transport details.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CallResponse {
    /// The typed result.
    pub response: TypedResponse,
    /// Response metadata (`correlation_id`, `idempotent_replay`).
    pub meta: Option<ResponseMeta>,
    /// How many attempts were made (1 = no retry).
    pub attempts: u32,
    /// The idempotency key used for every attempt, when there was one.
    pub idempotency_key: Option<IdempotencyKey>,
    /// The correlation id used for every attempt.
    pub correlation_id: CorrelationId,
}

impl Core {
    pub(crate) fn new(options: ConnectOptions) -> Result<Arc<Self>, ClientError> {
        let bearer = match &options.auth {
            Auth::Token(secret) => Some(secret.clone()),
            _ => None,
        };
        let transport = options
            .endpoint
            .into_transport(bearer.as_ref(), options.websocket)?;
        let (link_tx, _) = watch::channel(LinkState::Reconnecting {
            attempt: 0,
            cause: "connecting".to_owned(),
        });
        let (presence, _) = broadcast::channel(64);
        let (feed, _) = broadcast::channel(FEED_CHANNEL);
        Ok(Arc::new(Self {
            cfg: Config {
                client_info: options.client_info,
                capabilities: options.capabilities,
                required_server_capabilities: options.required_server_capabilities,
                protocol: options.protocol,
                request_timeout: options.request_timeout,
                connect_timeout: options.connect_timeout,
                reconnect: options.reconnect,
                retry: options.retry,
                correlation_ids: options.correlation_ids,
                auto_idempotency_keys: options.auto_idempotency_keys,
                send_queue: options.send_queue.max(1),
                server_request_timeout: options.server_request_timeout,
                max_server_requests: options.max_server_requests,
                close_deadline: options.close_deadline,
            },
            auth: options.auth,
            transport,
            root: CancellationToken::new(),
            link_tx,
            next_id: AtomicU64::new(1),
            next_generation: AtomicU64::new(1),
            routes: Routes::default(),
            handler: RwLock::new(options.server_request_handler),
            identity: Mutex::new(Identity::default()),
            info: RwLock::new(None),
            presence,
            feed,
            tasks: TaskCounter::default(),
            closing: AtomicBool::new(false),
        }))
    }

    // ----- state ------------------------------------------------------------

    pub(crate) fn publish(&self, state: LinkState) {
        self.link_tx.send_replace(state);
    }

    pub(crate) fn watch(&self) -> watch::Receiver<LinkState> {
        self.link_tx.subscribe()
    }

    pub(crate) fn server_info(&self) -> Option<Arc<ServerInfo>> {
        self.info
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn set_handler(&self, handler: Option<Arc<dyn ServerRequestHandler>>) {
        *self
            .handler
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = handler;
    }

    fn handler(&self) -> Option<Arc<dyn ServerRequestHandler>> {
        self.handler
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn presence_receiver(&self) -> broadcast::Receiver<PresenceNotifyParams> {
        self.presence.subscribe()
    }

    pub(crate) fn feed_receiver(&self) -> broadcast::Receiver<crate::client::FeedStreamItem> {
        self.feed.subscribe()
    }

    pub(crate) fn current_link_now(&self) -> Option<Arc<Link>> {
        match &*self.link_tx.borrow() {
            LinkState::Connected(link) if !link.is_dead() => Some(link.clone()),
            _ => None,
        }
    }

    pub(crate) fn next_request_id(&self) -> RequestId {
        RequestId::Number(
            i64::try_from(self.next_id.fetch_add(1, Ordering::Relaxed)).unwrap_or(i64::MAX),
        )
    }

    /// Waits up to `within` for a usable link (callers wait while reconnecting).
    pub(crate) async fn current_link(&self, within: Duration) -> Result<Arc<Link>, ClientError> {
        let mut rx = self.link_tx.subscribe();
        let deadline = tokio::time::Instant::now() + within;
        loop {
            {
                let state = rx.borrow_and_update();
                match &*state {
                    LinkState::Connected(link) if !link.is_dead() => return Ok(link.clone()),
                    LinkState::Closed(_) => return Err(ClientError::Closed),
                    _ => {}
                }
            }
            match tokio::time::timeout_at(deadline, rx.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return Err(ClientError::Closed),
                Err(_) => {
                    return Err(ClientError::Transport(TransportError::ConnectionLost(
                        "not connected: waiting for reconnection timed out".into(),
                    )));
                }
            }
        }
    }

    // ----- establishing and supervising connections -------------------------

    /// Connects the transport and performs hello/auth.
    pub(crate) async fn establish(self: &Arc<Self>) -> Result<Established, ClientError> {
        tokio::select! {
            biased;
            () = self.root.cancelled() => Err(ClientError::Closed),
            result = self.establish_inner() => result,
        }
    }

    async fn establish_inner(self: &Arc<Self>) -> Result<Established, ClientError> {
        let limit = self.cfg.connect_timeout;
        let connection = tokio::time::timeout(limit, self.transport.connect())
            .await
            .map_err(|_| {
                ClientError::Transport(TransportError::Connect(format!(
                    "{} connect timed out after {limit:?}",
                    self.transport.name()
                )))
            })??;
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
        let (link, mut tasks) = Link::spawn(self, connection, generation);
        let outcome = tokio::time::timeout(limit, self.handshake(&link)).await;
        let info = match outcome {
            Ok(Ok(info)) => info,
            Ok(Err(error)) => {
                teardown(&link, &mut tasks).await;
                return Err(error);
            }
            Err(_) => {
                teardown(&link, &mut tasks).await;
                return Err(ClientError::Transport(TransportError::Connect(format!(
                    "handshake timed out after {limit:?}"
                ))));
            }
        };
        *self
            .info
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(info));
        Ok(Established { link, tasks })
    }

    async fn handshake(&self, link: &Arc<Link>) -> Result<ServerInfo, ClientError> {
        let resume_client_id = lock(&self.identity).client_id.clone();
        let hello = ClientHelloParams {
            client: self.cfg.client_info.clone(),
            protocol: self.cfg.protocol,
            capabilities: self.cfg.capabilities.clone(),
            required_server_capabilities: self.cfg.required_server_capabilities.clone(),
            resume_client_id,
        };
        let hello_result = match self
            .dispatch_on(
                link,
                TypedRequest::ClientHello(hello),
                RequestMeta::default(),
                self.cfg.request_timeout,
            )
            .await?
            .0
        {
            TypedResponse::ClientHello(r) => r,
            other => return Err(unexpected(Method::ClientHello, &other)),
        };
        if !self.cfg.protocol.contains(hello_result.protocol_version) {
            return Err(ClientError::VersionNegotiation {
                message: format!(
                    "server selected protocol version {} outside the client's range {}..={}",
                    hello_result.protocol_version,
                    self.cfg.protocol.min(),
                    self.cfg.protocol.max()
                ),
                error: None,
            });
        }
        let missing = hello_result
            .server
            .features
            .missing(&self.cfg.required_server_capabilities);
        if !missing.is_empty() {
            return Err(ClientError::CapabilityMismatch {
                missing: missing.iter().map(ToString::to_string).collect(),
            });
        }
        link.set_negotiated(hello_result.capabilities.clone());
        lock(&self.identity).client_id = Some(hello_result.client_id.clone());

        let mut principal = None;
        if matches!(self.auth, Auth::None) {
            if hello_result.auth.required {
                tracing::warn!("server requires authentication but no credentials are configured");
            }
        } else if link.features.connection_scoped_auth {
            principal = Some(
                self.authenticate(link, hello_result.protocol_version)
                    .await?,
            );
        }
        Ok(ServerInfo {
            client_id: hello_result.client_id,
            connection_id: hello_result.connection_id,
            protocol_version: hello_result.protocol_version,
            capabilities: hello_result.capabilities,
            server: hello_result.server,
            auth: hello_result.auth,
            principal,
        })
    }

    /// Presents credentials: the cached session credential first (cheap
    /// re-authentication after a reconnect), then the configured ones.
    async fn authenticate(
        &self,
        link: &Arc<Link>,
        version: ProtocolVersion,
    ) -> Result<Principal, ClientError> {
        let session_token = lock(&self.identity).session_token.clone();
        let mut candidates = Vec::new();
        if let Some(token) = session_token {
            candidates.push(Credentials::Session { token });
        }
        match &self.auth {
            Auth::LocalOwnerSocket => candidates.push(Credentials::LocalOwner { proof: None }),
            Auth::Token(secret) => candidates.push(Credentials::ApiToken {
                token: secret.clone().into(),
            }),
            Auth::None => {}
        }
        let meta = RequestMeta {
            protocol_version: Some(version),
            ..RequestMeta::default()
        };
        let mut last_error = None;
        for credentials in candidates {
            let request = TypedRequest::AuthAuthenticate(AuthAuthenticateParams { credentials });
            match self
                .dispatch_on(link, request, meta.clone(), self.cfg.request_timeout)
                .await
            {
                Ok((TypedResponse::AuthAuthenticate(result), _)) => {
                    lock(&self.identity).session_token = result.session_token;
                    return Ok(result.principal);
                }
                Ok((other, _)) => return Err(unexpected(Method::AuthAuthenticate, &other)),
                Err(error) if error.kind() == Some(ErrorKind::Authentication) => {
                    // A stale session credential must not mask valid configured ones.
                    lock(&self.identity).session_token = None;
                    last_error = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_error.unwrap_or_else(|| ClientError::Config("no credentials to present".into())))
    }

    /// Runs until the client is closed, replacing dead links.
    pub(crate) async fn supervise(self: Arc<Self>, first: Established) {
        let cause = self.supervise_inner(first).await;
        self.publish(LinkState::Closed(cause));
    }

    async fn supervise_inner(self: &Arc<Self>, first: Established) -> CloseCause {
        let Established {
            mut link,
            mut tasks,
        } = first;
        loop {
            tokio::select! {
                biased;
                () = self.root.cancelled() => {
                    teardown(&link, &mut tasks).await;
                    return CloseCause::ByClient;
                }
                () = link.dead.cancelled() => {}
            }
            let mut last_cause = link
                .closure()
                .map_or_else(|| "connection lost".to_owned(), |c| c.describe());
            teardown(&link, &mut tasks).await;
            if self.root.is_cancelled() {
                return CloseCause::ByClient;
            }
            if !self.cfg.reconnect.enabled {
                return CloseCause::Failed(last_cause);
            }
            let policy = self.cfg.reconnect;
            let backoff = policy.backoff();
            let mut attempt: u32 = 0;
            let established = loop {
                self.publish(LinkState::Reconnecting {
                    attempt: attempt + 1,
                    cause: last_cause.clone(),
                });
                tokio::select! {
                    biased;
                    () = self.root.cancelled() => return CloseCause::ByClient,
                    () = tokio::time::sleep(backoff.delay(attempt)) => {}
                }
                match self.establish().await {
                    Ok(established) => break established,
                    Err(ClientError::Closed) if self.root.is_cancelled() => {
                        return CloseCause::ByClient;
                    }
                    Err(error) => {
                        tracing::warn!(%error, attempt = attempt + 1, "reconnect attempt failed");
                        if !is_transient_for_reconnect(&error) {
                            return CloseCause::Failed(error.to_string());
                        }
                        last_cause = error.to_string();
                        attempt += 1;
                        if policy.max_attempts.is_some_and(|max| attempt >= max) {
                            return CloseCause::Failed(format!(
                                "gave up reconnecting after {attempt} attempts: {last_cause}"
                            ));
                        }
                    }
                }
            };
            link = established.link.clone();
            tasks = established.tasks;
            self.publish(LinkState::Connected(established.link));
        }
    }

    // ----- requests ---------------------------------------------------------

    /// One attempt on a specific link: build, send, await, parse.
    pub(crate) async fn dispatch_on(
        &self,
        link: &Arc<Link>,
        request: TypedRequest,
        meta: RequestMeta,
        timeout: Duration,
    ) -> Result<(TypedResponse, Option<ResponseMeta>), ClientError> {
        let method = request.method();
        let params = request.to_params().map_err(|e| {
            ClientError::Protocol(format!("cannot serialize params of `{method}`: {e}"))
        })?;
        let rpc = jsonrpc::Request::new(self.next_request_id(), method.as_str(), Some(params))
            .with_meta(meta);
        let call = link.start(rpc, timeout).await?;
        let response = call.await?;
        let meta = response.meta.clone();
        match response.payload {
            jsonrpc::ResponsePayload::Result(value) => TypedResponse::parse(method, value)
                .map(|typed| (typed, meta))
                .map_err(|e| ClientError::Protocol(format!("invalid result for `{method}`: {e}"))),
            jsonrpc::ResponsePayload::Error(error) => Err(ClientError::from_rpc(error)),
        }
    }

    /// Sends a typed request with retries, idempotency keys and metadata.
    pub(crate) async fn call_detailed(
        &self,
        request: TypedRequest,
        options: crate::options::CallOptions,
    ) -> Result<CallResponse, ClientError> {
        let method = request.method();
        let spec = method.spec();
        if self.closing.load(Ordering::SeqCst) {
            return Err(ClientError::Closed);
        }
        let info = self.server_info();
        if let Some(info) = &info {
            // Fail locally, with the same structured error the server would send.
            require_capability(method, &info.capabilities).map_err(ClientError::from_rpc)?;
        }
        let idempotency_key = match spec.idempotency {
            Idempotency::Keyed => options.idempotency_key.clone().or_else(|| {
                self.cfg
                    .auto_idempotency_keys
                    .then(IdempotencyKey::generate)
            }),
            _ => options.idempotency_key.clone(),
        };
        // Retrying is only safe when repeating the request cannot repeat its
        // side effects: reads, naturally idempotent writes, keyed writes.
        let retry_allowed = match spec.idempotency {
            Idempotency::ReadOnly | Idempotency::Natural => true,
            Idempotency::Keyed => idempotency_key.is_some(),
        };
        let correlation_id = options
            .correlation_id
            .clone()
            .unwrap_or_else(|| self.cfg.correlation_ids.next());
        let policy = options.retry.unwrap_or(self.cfg.retry);
        let timeout = options.timeout.unwrap_or(self.cfg.request_timeout);
        let meta = RequestMeta {
            correlation_id: Some(correlation_id.clone()),
            idempotency_key: idempotency_key.clone(),
            protocol_version: info.as_ref().map(|i| i.protocol_version),
        };
        let backoff = policy.backoff();
        let mut attempt: u32 = 1;
        loop {
            let result = async {
                let link = self.current_link(timeout).await?;
                self.dispatch_on(&link, request.clone(), meta.clone(), timeout)
                    .await
            }
            .await;
            match result {
                Ok((response, response_meta)) => {
                    return Ok(CallResponse {
                        response,
                        meta: response_meta,
                        attempts: attempt,
                        idempotency_key,
                        correlation_id,
                    });
                }
                Err(error)
                    if retry_allowed
                        && attempt < policy.max_attempts
                        && error.is_retryable()
                        && !self.closing.load(Ordering::SeqCst) =>
                {
                    let delay = backoff
                        .delay(attempt - 1)
                        .max(error.retry_after().unwrap_or_default());
                    tracing::debug!(%method, attempt, %error, ?delay, "retrying transient failure");
                    tokio::select! {
                        biased;
                        () = self.root.cancelled() => return Err(ClientError::Closed),
                        () = tokio::time::sleep(delay) => {}
                    }
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    // ----- inbound server traffic ------------------------------------------

    pub(crate) async fn handle_notification(
        &self,
        link: &Arc<Link>,
        notification: jsonrpc::Notification,
    ) {
        // `system.notice` is not a typed notification; the feed's
        // `resync_required` notice is read from a copy of its params.
        let params_copy = (notification.method == SYSTEM_NOTICE)
            .then(|| notification.params.clone())
            .flatten();
        match ServerNotification::parse(&notification.method, notification.params) {
            Ok(Some(ServerNotification::Event(batch))) => self.routes.dispatch(batch).await,
            // Live-only updates never wait: a subscription that cannot take
            // them right now loses them (and is told so through `gap`).
            Ok(Some(ServerNotification::Stream(updates))) => self.routes.dispatch_stream(&updates),
            Ok(Some(ServerNotification::Presence(presence))) => {
                // Presence is informational; with no listener it is dropped.
                let _ = self.presence.send(presence);
            }
            Ok(Some(ServerNotification::Feed(batch))) => {
                // Durable on the server: a listener that lags resumes with
                // `feed.replay` / `feed.subscribe` from its cursor.
                let _ = self.feed.send(crate::client::FeedStreamItem::Batch(batch));
            }
            Ok(Some(ServerNotification::CancelRequest(cancel))) => {
                link.cancel_server_call(&cancel.id);
            }
            Ok(None) if notification.method == SYSTEM_NOTICE => {
                if let Some(item) = feed_resync(params_copy.as_ref()) {
                    let _ = self.feed.send(item);
                }
            }
            Ok(None) => {
                tracing::debug!(method = %notification.method, "ignoring unknown notification");
            }
            Err(error) => {
                tracing::warn!(method = %notification.method, %error, "invalid notification params");
            }
        }
    }

    pub(crate) fn handle_server_request(
        &self,
        link: &Arc<Link>,
        request: jsonrpc::Request,
        handlers: &mut JoinSet<()>,
        permits: &Arc<Semaphore>,
    ) {
        let id = request.id.clone();
        let parsed = match ServerRequest::parse(&request.method, request.params) {
            Ok(parsed) => parsed,
            Err(error) => return reply(link, &id, Err(error)),
        };
        if let Some(capability) = parsed.required_capability()
            && !link
                .negotiated()
                .is_some_and(|negotiated| negotiated.contains(capability))
        {
            // The handler is never invoked for a capability that was not negotiated.
            return reply(
                link,
                &id,
                Err(capability_not_negotiated(parsed.method(), capability)),
            );
        }
        if matches!(parsed, ServerRequest::Ping) {
            return reply(link, &id, Ok(serde_json::json!({})));
        }
        let Some(handler) = self.handler() else {
            return reply(link, &id, Err(no_handler_error(parsed.method())));
        };
        let Ok(permit) = permits.clone().try_acquire_owned() else {
            return reply(link, &id, Err(overloaded_error()));
        };
        let token = link.register_server_call(id.clone());
        let link = link.clone();
        let deadline = self.cfg.server_request_timeout;
        self.tasks.spawn(handlers, async move {
            let _permit = permit;
            let ctx = ServerRequestContext::new(id.clone(), token.clone());
            let run = async {
                match parsed {
                    ServerRequest::PermissionRequest(params) => handler
                        .permission_request(params, &ctx)
                        .await
                        .and_then(|r: PermissionRequestResult| to_value(&r)),
                    ServerRequest::InputRequest(params) => handler
                        .input_request(params, &ctx)
                        .await
                        .and_then(|r| to_value(&r)),
                    ServerRequest::Ping => Ok(serde_json::json!({})),
                }
            };
            tokio::pin!(run);
            let outcome = tokio::select! {
                biased;
                outcome = &mut run => outcome,
                () = token.cancelled() => {
                    // Let the handler observe `ctx.cancelled()` and clean up.
                    let _ = tokio::time::timeout(HANDLER_CANCEL_GRACE, &mut run).await;
                    Err(cancelled_error("the request was cancelled"))
                }
                () = tokio::time::sleep(deadline) => {
                    token.cancel();
                    let _ = tokio::time::timeout(HANDLER_CANCEL_GRACE, &mut run).await;
                    Err(cancelled_error("the client handler exceeded its deadline"))
                }
            };
            link.finish_server_call(&id);
            reply(&link, &id, outcome);
        });
    }

    // ----- shutdown -----------------------------------------------------------

    /// Marks the core as closing; later calls fail with `Closed`.
    pub(crate) fn begin_close(&self) {
        self.closing.store(true, Ordering::SeqCst);
    }
}

/// How long a cancelled handler may keep running to clean up before it is dropped.
const HANDLER_CANCEL_GRACE: Duration = Duration::from_millis(200);

/// `feed.notify` batches buffered per listener before it lags.
const FEED_CHANNEL: usize = 1024;

/// The server's informational notification (`kind`-tagged).
const SYSTEM_NOTICE: &str = "system.notice";

/// A feed `resync_required` notice (`system.notice` with `feed = true`), as
/// sent when the server ended a feed subscription that fell behind.
fn feed_resync(params: Option<&Value>) -> Option<crate::client::FeedStreamItem> {
    let params = params?;
    if params.get("kind").and_then(Value::as_str) != Some("resync_required")
        || params.get("feed").and_then(Value::as_bool) != Some(true)
    {
        return None;
    }
    Some(crate::client::FeedStreamItem::ResyncRequired {
        subscription_id: params
            .get("subscription_id")
            .and_then(Value::as_str)
            .and_then(|id| craft_protocol::ids::SubscriptionId::new(id).ok()),
        after_feed_sequence: params
            .get("after_feed_sequence")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    })
}

fn to_value<T: serde::Serialize>(value: &T) -> Result<Value, RpcError> {
    serde_json::to_value(value).map_err(|e| RpcError::internal(e.to_string()))
}

fn reply(link: &Link, id: &RequestId, outcome: Result<Value, RpcError>) {
    let response = match outcome {
        Ok(value) => jsonrpc::Response::success(id.clone(), value),
        Err(error) => jsonrpc::Response::failure(id.clone(), error),
    };
    link.try_send_control(Message::Response(response));
}

fn unexpected(method: Method, got: &TypedResponse) -> ClientError {
    ClientError::Protocol(format!(
        "response of `{}` does not match request `{method}`",
        got.method()
    ))
}

/// Whether a failed reconnect attempt is worth repeating.
fn is_transient_for_reconnect(error: &ClientError) -> bool {
    match error {
        ClientError::Transport(t) => !matches!(t, TransportError::Unsupported(_)),
        ClientError::Timeout { .. } => true,
        ClientError::Rpc(e) => e.is_retryable(),
        _ => false,
    }
}

/// Stops a link's tasks and waits (bounded) for them.
pub(crate) async fn teardown(link: &Arc<Link>, tasks: &mut JoinSet<()>) {
    link.cancel.cancel();
    link.fail(Closure::Local);
    let aborted = join_with_deadline(tasks, Duration::from_secs(2)).await;
    if aborted > 0 {
        tracing::warn!(aborted, "link tasks did not stop in time and were aborted");
    }
}

#[cfg(test)]
mod feed_notice_tests {
    use serde_json::json;

    use super::feed_resync;
    use crate::client::FeedStreamItem;

    #[test]
    fn only_the_feeds_resync_notice_becomes_a_stream_item() {
        let notice = json!({
            "kind": "resync_required", "subscription_id": "sub_1", "feed": true,
            "after_feed_sequence": 42, "reason": "slow consumer",
        });
        match feed_resync(Some(&notice)) {
            Some(FeedStreamItem::ResyncRequired {
                subscription_id,
                after_feed_sequence,
            }) => {
                assert_eq!(subscription_id.unwrap().as_str(), "sub_1");
                assert_eq!(after_feed_sequence, 42);
            }
            other => panic!("{other:?}"),
        }
        // A session subscription's notice, or another kind, is not the feed's.
        let session = json!({"kind": "resync_required", "subscription_id": "sub_2"});
        assert_eq!(feed_resync(Some(&session)), None);
        let other = json!({"kind": "maintenance", "feed": true});
        assert_eq!(feed_resync(Some(&other)), None);
        assert_eq!(feed_resync(None), None);
    }
}
