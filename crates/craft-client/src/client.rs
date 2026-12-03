//! The [`Client`]: connection management, calls, cancellation and shutdown.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use craft_protocol::events::PresenceNotifyParams;
use craft_protocol::jsonrpc::RequestMeta;
use craft_protocol::methods::{
    ClientByeParams, Method, Request as TypedRequest, Response as TypedResponse,
};
use futures::stream::BoxStream;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinSet;
use tokio_util::sync::DropGuard;

use crate::engine::{CallResponse, Core, LinkState, ServerInfo};
use crate::error::ClientError;
use crate::link::lock;
use crate::options::{CallOptions, ConnectOptions};
use crate::pending::PendingCall;
use crate::server_requests::ServerRequestHandler;
use crate::util::{join_with_deadline, reap};

/// One item of [`Client::feed_notifications`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedStreamItem {
    /// A `feed.notify` batch.
    Batch(craft_protocol::events::FeedBatch),
    /// This listener fell behind and lost `skipped` batches: resume from the
    /// last applied `through_feed_sequence` with `feed.replay`.
    Lagged {
        /// Batches lost locally.
        skipped: u64,
    },
    /// The server ended a feed subscription because it fell behind (a
    /// `system.notice` with `kind = "resync_required"` and `feed = true`):
    /// resume from `after_feed_sequence` with `feed.subscribe` or
    /// `feed.replay`.
    ResyncRequired {
        /// The feed subscription that ended.
        subscription_id: Option<craft_protocol::ids::SubscriptionId>,
        /// Resume after this feed sequence.
        after_feed_sequence: u64,
    },
}

/// Where the connection currently stands.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConnectionState {
    /// Connected and authenticated.
    Connected,
    /// The connection was lost; the client is trying to reconnect.
    Reconnecting {
        /// Attempt number, starting at 1.
        attempt: u32,
        /// Why the previous connection ended.
        cause: String,
    },
    /// The client is closed (by [`Client::close`] or because reconnecting
    /// was disabled or gave up).
    Closed {
        /// Why.
        reason: String,
    },
}

/// Counters for monitoring and tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ClientStats {
    /// SDK tasks currently alive (supervisor, link readers/writers,
    /// subscriptions, server-request handlers). Zero after a clean `close`.
    pub live_tasks: usize,
    /// Requests currently waiting for a response on the current connection.
    pub pending_requests: usize,
    /// Active subscriptions.
    pub subscriptions: usize,
    /// Generation of the current connection (increments on every reconnect).
    pub connection_generation: u64,
}

/// Outcome of [`Client::close`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CloseReport {
    /// Tasks that did not finish within the deadline and were aborted.
    pub aborted_tasks: usize,
    /// SDK tasks still alive afterwards (should be zero).
    pub live_tasks: usize,
}

struct ClientInner {
    core: Arc<Core>,
    initial_info: Arc<ServerInfo>,
    /// Supervisor and subscription tasks. Dropping the set aborts them.
    tasks: Mutex<JoinSet<()>>,
    /// Cancels the root token when the last handle is dropped.
    _guard: DropGuard,
}

/// A connection to a craft server. Cheap to clone; all clones share one
/// connection, and the connection (with every background task) shuts down
/// when the last clone and the last subscription are dropped. Prefer an
/// explicit [`Client::close`] for a graceful shutdown.
///
/// ```
/// use craft_client::{Client, ConnectOptions, Endpoint};
/// use craft_client::transport::memory_pair;
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() {
/// // An in-memory endpoint; a real client uses `Endpoint::parse("ws://...")`.
/// let (connector, _acceptor) = memory_pair();
/// let options = ConnectOptions::new(Endpoint::Memory(connector));
/// // Nobody serves the other end here, so connecting times out; with a real
/// // server `Client::connect(options).await?` performs hello + auth.
/// let options = options.with_connect_timeout(std::time::Duration::from_millis(50));
/// assert!(Client::connect(options).await.is_err());
/// # }
/// ```
#[derive(Clone)]
pub struct Client {
    inner: Arc<ClientInner>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("state", &self.connection_state())
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Connects, negotiates the protocol version and capabilities
    /// (`client.hello`) and authenticates (`auth.authenticate`).
    ///
    /// # Errors
    ///
    /// * [`ClientError::Transport`] when the server cannot be reached;
    /// * [`ClientError::VersionNegotiation`] (with the server's structured
    ///   error and `hint`) when the protocol ranges do not overlap;
    /// * [`ClientError::CapabilityMismatch`] / [`ClientError::Rpc`] with kind
    ///   `unsupported_capability` when required server capabilities are
    ///   missing;
    /// * [`ClientError::Rpc`] with kind `authentication` for bad credentials;
    /// * [`ClientError::Config`] for unusable options.
    pub async fn connect(options: ConnectOptions) -> Result<Self, ClientError> {
        let core = Core::new(options)?;
        let established = core.establish().await?;
        let initial_info = core
            .server_info()
            .ok_or_else(|| ClientError::Protocol("handshake produced no server info".into()))?;
        core.publish(LinkState::Connected(established.link.clone()));
        let mut tasks = JoinSet::new();
        core.tasks
            .spawn(&mut tasks, core.clone().supervise(established));
        let guard = core.root.clone().drop_guard();
        Ok(Self {
            inner: Arc::new(ClientInner {
                core,
                initial_info,
                tasks: Mutex::new(tasks),
                _guard: guard,
            }),
        })
    }

    pub(crate) fn core(&self) -> &Arc<Core> {
        &self.inner.core
    }

    /// Spawns an SDK task owned by this client (aborted on drop, joined on close).
    pub(crate) fn spawn_task(&self, future: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = lock(&self.inner.tasks);
        reap(&mut tasks);
        self.inner.core.tasks.spawn(&mut tasks, future);
    }

    /// What the server announced in the latest handshake (updated on reconnect).
    #[must_use]
    pub fn server_info(&self) -> Arc<ServerInfo> {
        self.inner
            .core
            .server_info()
            .unwrap_or_else(|| self.inner.initial_info.clone())
    }

    /// The negotiated capabilities (shortcut for `server_info().capabilities`).
    #[must_use]
    pub fn negotiated_capabilities(&self) -> craft_protocol::capabilities::CapabilitySet {
        self.server_info().capabilities.clone()
    }

    /// The current connection state.
    #[must_use]
    pub fn connection_state(&self) -> ConnectionState {
        state_of(&self.inner.core.watch().borrow())
    }
}

fn state_of(state: &LinkState) -> ConnectionState {
    {
        match state {
            LinkState::Connected(link) if !link.is_dead() => ConnectionState::Connected,
            LinkState::Connected(_) => ConnectionState::Reconnecting {
                attempt: 0,
                cause: "connection lost".to_owned(),
            },
            LinkState::Reconnecting { attempt, cause } => ConnectionState::Reconnecting {
                attempt: *attempt,
                cause: cause.clone(),
            },
            LinkState::Closed(cause) => ConnectionState::Closed {
                reason: cause.describe(),
            },
        }
    }
}

impl Client {
    /// Operational counters.
    #[must_use]
    pub fn stats(&self) -> ClientStats {
        let core = &self.inner.core;
        let link = core.current_link_now();
        ClientStats {
            live_tasks: core.tasks.live(),
            pending_requests: link.as_ref().map_or(0, |l| l.pending_len()),
            subscriptions: core.routes.len(),
            connection_generation: link.map_or(0, |l| l.generation),
        }
    }

    /// Registers (or replaces) the handler for server-initiated requests.
    pub fn set_server_request_handler(&self, handler: Option<Arc<dyn ServerRequestHandler>>) {
        self.inner.core.set_handler(handler);
    }

    /// Informational presence updates (`presence.notify`) of other clients.
    ///
    /// Presence is not durable: the stream is bounded (64 updates) and a
    /// listener that falls behind skips the oldest updates.
    #[must_use]
    pub fn presence(&self) -> BoxStream<'static, PresenceNotifyParams> {
        let receiver = self.inner.core.presence_receiver();
        Box::pin(futures::stream::unfold(
            receiver,
            |mut receiver| async move {
                loop {
                    match receiver.recv().await {
                        Ok(update) => return Some((update, receiver)),
                        Err(RecvError::Lagged(skipped)) => {
                            tracing::debug!(skipped, "presence listener lagged");
                        }
                        Err(RecvError::Closed) => return None,
                    }
                }
            },
        ))
    }

    /// Daemon-wide feed batches (`feed.notify`) of every `feed.subscribe` made
    /// through this client (agent hub; ADR 0022).
    ///
    /// The feed is durable on the server, the local fan-out is not: the stream
    /// buffers 1024 batches per listener, and a listener that falls behind
    /// receives [`FeedStreamItem::Lagged`] and must resume with `feed.replay` or
    /// a new `feed.subscribe` from the last `through_feed_sequence` it applied.
    /// After a reconnect, subscribe again with that cursor.
    #[must_use]
    pub fn feed_notifications(&self) -> BoxStream<'static, FeedStreamItem> {
        let receiver = self.inner.core.feed_receiver();
        Box::pin(futures::stream::unfold(
            receiver,
            |mut receiver| async move {
                match receiver.recv().await {
                    Ok(item) => Some((item, receiver)),
                    Err(RecvError::Lagged(skipped)) => {
                        Some((FeedStreamItem::Lagged { skipped }, receiver))
                    }
                    Err(RecvError::Closed) => None,
                }
            },
        ))
    }

    /// Connection state changes, awaitable (agent hub §10.12 item 15): yields
    /// the current state first, then every change, so an idle UI needs no
    /// polling tick. Ends when the client is dropped.
    #[must_use]
    pub fn connection_states(&self) -> BoxStream<'static, ConnectionState> {
        let receiver = self.inner.core.watch();
        Box::pin(futures::stream::unfold(
            (receiver, true),
            |(mut receiver, first)| async move {
                if !first && receiver.changed().await.is_err() {
                    return None;
                }
                let state = state_of(&receiver.borrow_and_update());
                Some((state, (receiver, false)))
            },
        ))
    }

    // ----- calls ----------------------------------------------------------------

    /// Calls a method with default options. This is the escape hatch under
    /// the typed namespaces ([`Client::sessions`] and friends).
    ///
    /// ```
    /// # use craft_client::Client;
    /// # async fn demo(client: &Client) -> Result<(), craft_client::ClientError> {
    /// use craft_protocol::methods::{Empty, Request, Response};
    ///
    /// let Response::SystemHealth(health) = client.call(Request::SystemHealth(Empty {})).await?
    /// else {
    ///     unreachable!("typed dispatch returns the matching variant");
    /// };
    /// println!("{}", health.status);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// See [`ClientError`]. Transient failures of calls that are safe to repeat
    /// are retried according to the retry policy.
    pub async fn call(&self, request: TypedRequest) -> Result<TypedResponse, ClientError> {
        self.call_with(request, CallOptions::default()).await
    }

    /// [`Client::call`] with per-request options (`meta`, timeout, retries).
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub async fn call_with(
        &self,
        request: TypedRequest,
        options: CallOptions,
    ) -> Result<TypedResponse, ClientError> {
        Ok(self.call_detailed(request, options).await?.response)
    }

    /// [`Client::call_with`] that also reports response metadata
    /// (`idempotent_replay`), the number of attempts and the keys used.
    ///
    /// Dropping the returned future cancels the in-flight request: it sends
    /// `$/cancelRequest` and frees the slot.
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub async fn call_detailed(
        &self,
        request: TypedRequest,
        options: CallOptions,
    ) -> Result<CallResponse, ClientError> {
        self.inner.core.call_detailed(request, options).await
    }

    /// Sends a request once (no retries) and returns a handle that can be
    /// awaited or [cancelled](PendingRequest::cancel).
    ///
    /// # Errors
    ///
    /// Failure to enqueue the request (not connected, queue full until timeout).
    pub async fn start(
        &self,
        request: TypedRequest,
        options: CallOptions,
    ) -> Result<PendingRequest, ClientError> {
        let core = &self.inner.core;
        let method = request.method();
        let timeout = options.timeout.unwrap_or(core.cfg.request_timeout);
        let link = core.current_link(timeout).await?;
        let spec = method.spec();
        let idempotency_key = match spec.idempotency {
            craft_protocol::methods::Idempotency::Keyed => {
                options.idempotency_key.clone().or_else(|| {
                    core.cfg
                        .auto_idempotency_keys
                        .then(craft_protocol::ids::IdempotencyKey::generate)
                })
            }
            _ => options.idempotency_key.clone(),
        };
        let meta = RequestMeta {
            correlation_id: Some(
                options
                    .correlation_id
                    .clone()
                    .unwrap_or_else(|| core.cfg.correlation_ids.next()),
            ),
            idempotency_key,
            protocol_version: Some(self.server_info().protocol_version),
        };
        let params = request.to_params().map_err(|e| {
            ClientError::Protocol(format!("cannot serialize params of `{method}`: {e}"))
        })?;
        let rpc = craft_protocol::jsonrpc::Request::new(
            core.next_request_id(),
            method.as_str(),
            Some(params),
        )
        .with_meta(meta);
        let call = link.start(rpc, timeout).await?;
        Ok(PendingRequest { call, method })
    }

    // ----- shutdown ---------------------------------------------------------------

    /// Gracefully closes the client with the configured `close_deadline`:
    /// says `client.bye`, stops every background task and waits for them.
    /// Sessions keep running on the server. Idempotent.
    pub async fn close(&self) -> CloseReport {
        self.close_within(self.inner.core.cfg.close_deadline).await
    }

    /// [`Client::close`] with an explicit deadline; tasks still running when it
    /// elapses are aborted (and counted in the report).
    pub async fn close_within(&self, deadline: Duration) -> CloseReport {
        let core = &self.inner.core;
        core.begin_close();
        if let Some(link) = core.current_link_now() {
            let bye = TypedRequest::ClientBye(ClientByeParams {
                reason: Some("client closing".to_owned()),
            });
            let _ = core
                .dispatch_on(
                    &link,
                    bye,
                    RequestMeta::default(),
                    (deadline / 2).min(Duration::from_secs(2)),
                )
                .await;
        }
        core.root.cancel();
        let mut tasks = std::mem::take(&mut *lock(&self.inner.tasks));
        let aborted_tasks = join_with_deadline(&mut tasks, deadline).await;
        core.publish(LinkState::Closed(crate::engine::CloseCause::ByClient));
        CloseReport {
            aborted_tasks,
            live_tasks: core.tasks.live(),
        }
    }
}

/// A sent request that can be awaited or cancelled.
///
/// Awaiting yields the typed [`TypedResponse`]. Dropping it or calling
/// [`PendingRequest::cancel`] sends `$/cancelRequest` and frees the slot.
#[must_use = "dropping a PendingRequest cancels the request"]
#[derive(Debug)]
pub struct PendingRequest {
    call: PendingCall,
    method: Method,
}

impl PendingRequest {
    /// The method of the request.
    #[must_use]
    pub fn method(&self) -> Method {
        self.method
    }

    /// The JSON-RPC id of the request.
    #[must_use]
    pub fn id(&self) -> &craft_protocol::jsonrpc::RequestId {
        self.call.id()
    }

    /// Cancels the request.
    pub fn cancel(self) {
        self.call.cancel();
    }
}

impl Future for PendingRequest {
    type Output = Result<TypedResponse, ClientError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let method = self.method;
        match Pin::new(&mut self.call).poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(response)) => Poll::Ready(match response.payload {
                craft_protocol::jsonrpc::ResponsePayload::Result(value) => {
                    TypedResponse::parse(method, value).map_err(|e| {
                        ClientError::Protocol(format!("invalid result for `{method}`: {e}"))
                    })
                }
                craft_protocol::jsonrpc::ResponsePayload::Error(error) => {
                    Err(ClientError::from_rpc(error))
                }
            }),
        }
    }
}

// Compile-time check: `Client` is shareable across tasks.
const fn _assert_send_sync<T: Send + Sync>() {}
const _: () = _assert_send_sync::<Client>();
