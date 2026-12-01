//! The per-connection context handed to the dispatcher.
//!
//! A [`ConnectionCtx`] is created by the transport for every accepted
//! connection (or, for plain HTTP, for every request) and owns everything
//! connection-scoped: the authenticated identity, the negotiated client
//! capabilities, the bounded outbound queue, the in-flight request table (for
//! `$/cancelRequest`), the rate limiter, the server-initiated request table,
//! the subscription table and the set of tasks spawned on behalf of the
//! connection. Dropping every clone does not stop anything by itself: the
//! connection supervisor calls [`ConnectionCtx::shutdown_tasks`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use craft_domain::ids::ClientId;
use craft_protocol::capabilities::{CapabilitySet, Transport};
use craft_protocol::dto::ClientInfo;
use craft_protocol::ids::SubscriptionId;
use craft_protocol::jsonrpc::{Notification, RequestId, Response};
use craft_protocol::version::ProtocolVersion;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::outbound::{CloseReason, Outbound, SendError};
use super::pending::ServerCalls;
use super::ratelimit::TokenBucket;
use crate::auth::AuthContext;
use crate::config::Limits;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Why a server-initiated request could not be answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ClientCallError {
    /// The transport cannot carry server-initiated requests (HTTP).
    #[error("the transport cannot carry server-initiated requests")]
    NotBidirectional,
    /// The client did not negotiate the capability the request needs.
    #[error("the client did not negotiate the required capability")]
    CapabilityMissing,
    /// Too many server-initiated requests are pending on this connection.
    #[error("too many pending server requests")]
    TooManyPending,
    /// No answer within the timeout (a `$/cancelRequest` was sent).
    #[error("the client did not answer in time")]
    TimedOut,
    /// The connection closed first.
    #[error("the connection closed")]
    Closed,
}

/// Facts about the remote end, established by the transport before any
/// request is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerInfo {
    /// Printable description (`127.0.0.1:5000`, `uid=1000`, `http`). Never
    /// contains credentials.
    pub description: String,
    /// Peer uid on unix sockets.
    pub uid: Option<u32>,
    /// May present the `local_owner` credential: a verified local owner on a
    /// unix socket, or a loopback peer when the policy allows it.
    pub local_owner_eligible: bool,
}

impl PeerInfo {
    /// A peer that cannot use `local_owner`.
    #[must_use]
    pub fn remote(description: impl Into<String>) -> Self {
        Self {
            description: description.into(),
            uid: None,
            local_owner_eligible: false,
        }
    }
}

/// State established by `client.hello`.
#[derive(Debug, Clone)]
pub struct HelloState {
    /// Registered client id.
    pub client_id: ClientId,
    /// Connection id reported to the client.
    pub connection_id: String,
    /// Negotiated protocol version.
    pub protocol: ProtocolVersion,
    /// Negotiated capabilities (intersection with the server's).
    pub capabilities: CapabilitySet,
    /// Client identification.
    pub info: ClientInfo,
    /// Whether the client entry has been persisted (a hello before
    /// authentication registers on `auth.authenticate`).
    pub registered: bool,
    /// The hello asked to resume an existing client entry.
    pub resume: bool,
}

#[derive(Debug, Default)]
struct State {
    auth: Option<AuthContext>,
    hello: Option<HelloState>,
}

/// One active subscription of a connection.
#[derive(Debug)]
pub struct SubEntry {
    /// The session followed (wire id).
    pub session_id: String,
    /// Stops the bridge task.
    pub cancel: CancellationToken,
}

struct Inner {
    id: String,
    transport: Transport,
    bidirectional: bool,
    peer: PeerInfo,
    state: Mutex<State>,
    outbound: Outbound,
    cancel: CancellationToken,
    close_reason: Mutex<Option<CloseReason>>,
    inflight: Mutex<HashMap<RequestId, CancellationToken>>,
    permits: Arc<Semaphore>,
    max_inflight: usize,
    bucket: Mutex<TokenBucket>,
    calls: ServerCalls,
    tasks: Mutex<JoinSet<()>>,
    subs: Mutex<HashMap<SubscriptionId, SubEntry>>,
    gates: Mutex<HashMap<RequestId, oneshot::Sender<()>>>,
    last_inbound_ms: AtomicU64,
    started: Instant,
    auth_failures: std::sync::atomic::AtomicU32,
}

/// Cheap-to-clone handle to a connection's state.
#[derive(Clone)]
pub struct ConnectionCtx(Arc<Inner>);

impl std::fmt::Debug for ConnectionCtx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionCtx")
            .field("id", &self.0.id)
            .field("transport", &self.0.transport)
            .finish_non_exhaustive()
    }
}

impl ConnectionCtx {
    /// Creates the context of a connection.
    ///
    /// `bidirectional` is true for transports that can carry server-initiated
    /// messages (WebSocket, unix socket, named pipe).
    #[must_use]
    pub fn new(
        transport: Transport,
        bidirectional: bool,
        peer: PeerInfo,
        limits: &Limits,
        outbound: Outbound,
        cancel: CancellationToken,
    ) -> Self {
        Self(Arc::new(Inner {
            id: format!("con_{}", uuid::Uuid::new_v4().simple()),
            transport,
            bidirectional,
            peer,
            state: Mutex::new(State::default()),
            outbound,
            cancel,
            close_reason: Mutex::new(None),
            inflight: Mutex::new(HashMap::new()),
            permits: Arc::new(Semaphore::new(limits.max_inflight_requests)),
            max_inflight: limits.max_inflight_requests,
            bucket: Mutex::new(TokenBucket::new(limits.rate_per_second, limits.rate_burst)),
            calls: ServerCalls::new(limits.max_pending_server_requests),
            tasks: Mutex::new(JoinSet::new()),
            subs: Mutex::new(HashMap::new()),
            gates: Mutex::new(HashMap::new()),
            last_inbound_ms: AtomicU64::new(0),
            started: Instant::now(),
            auth_failures: std::sync::atomic::AtomicU32::new(0),
        }))
    }

    /// Counts one failed authentication on this connection; returns the total.
    pub fn note_auth_failure(&self) -> u32 {
        self.0
            .auth_failures
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            .saturating_add(1)
    }

    /// A context for one stateless HTTP request: no push channel.
    #[must_use]
    pub fn http(peer: PeerInfo, limits: &Limits, cancel: CancellationToken) -> Self {
        let (outbound, _rx) = super::outbound::channel(1, 1024);
        Self::new(Transport::Http, false, peer, limits, outbound, cancel)
    }

    /// Connection id (`con_...`).
    #[must_use]
    pub fn id(&self) -> &str {
        &self.0.id
    }

    /// Transport kind.
    #[must_use]
    pub fn transport(&self) -> Transport {
        self.0.transport
    }

    /// Whether the server can push messages (subscriptions, server requests).
    #[must_use]
    pub fn is_bidirectional(&self) -> bool {
        self.0.bidirectional
    }

    /// Peer facts.
    #[must_use]
    pub fn peer(&self) -> &PeerInfo {
        &self.0.peer
    }

    /// Cancelled when the connection is closing.
    #[must_use]
    pub fn token(&self) -> &CancellationToken {
        &self.0.cancel
    }

    /// The outbound queue.
    #[must_use]
    pub fn outbound(&self) -> &Outbound {
        &self.0.outbound
    }

    // ---- identity ------------------------------------------------------

    /// The authenticated identity, if any.
    #[must_use]
    pub fn auth(&self) -> Option<AuthContext> {
        lock(&self.0.state).auth.clone()
    }

    /// Sets (or replaces) the authenticated identity.
    pub fn set_auth(&self, auth: Option<AuthContext>) {
        lock(&self.0.state).auth = auth;
    }

    /// The hello state, if `client.hello` completed.
    #[must_use]
    pub fn hello(&self) -> Option<HelloState> {
        lock(&self.0.state).hello.clone()
    }

    /// Records the hello state.
    pub fn set_hello(&self, hello: Option<HelloState>) {
        lock(&self.0.state).hello = hello;
    }

    /// Negotiated capabilities (empty before hello).
    #[must_use]
    pub fn capabilities(&self) -> CapabilitySet {
        self.hello().map(|h| h.capabilities).unwrap_or_default()
    }

    // ---- close / cancel --------------------------------------------------

    /// Starts closing the connection. The first reason wins.
    pub fn close(&self, reason: CloseReason) {
        {
            let mut r = lock(&self.0.close_reason);
            if r.is_none() {
                *r = Some(reason);
            }
        }
        self.0.cancel.cancel();
    }

    /// The reason the connection is closing, if it is.
    #[must_use]
    pub fn close_reason(&self) -> Option<CloseReason> {
        lock(&self.0.close_reason).clone()
    }

    // ---- sending ---------------------------------------------------------

    /// Queues a raw serialized frame. Overflow closes the connection as a slow
    /// consumer.
    ///
    /// # Errors
    ///
    /// [`SendError`] when the frame could not be queued.
    pub fn send_raw(&self, text: String) -> Result<(), SendError> {
        match self.0.outbound.try_send(text) {
            Err(SendError::Overloaded) => {
                self.close(CloseReason::SlowConsumer);
                Err(SendError::Overloaded)
            }
            other => other,
        }
    }

    /// Queues a response.
    ///
    /// # Errors
    ///
    /// See [`ConnectionCtx::send_raw`].
    pub fn send_response(&self, response: &Response) -> Result<(), SendError> {
        self.send_raw(response.to_json_string())
    }

    /// Queues a notification.
    ///
    /// # Errors
    ///
    /// See [`ConnectionCtx::send_raw`].
    pub fn send_notification(&self, notification: &Notification) -> Result<(), SendError> {
        let text = serde_json::to_string(notification).map_err(|_| SendError::Closed)?;
        self.send_raw(text)
    }

    /// Whether a best-effort notification would currently be accepted. A
    /// cheap check that lets the subscription bridge drop stream updates of a
    /// slow connection *before* mapping and serializing them.
    #[must_use]
    pub fn droppable_has_room(&self) -> bool {
        self.0.outbound.droppable_has_room()
    }

    /// Queues a best-effort notification (`stream.notify`). When the
    /// connection is slow the notification is refused and **the connection
    /// stays open**: only must-deliver frames may close a slow consumer.
    ///
    /// # Errors
    ///
    /// [`SendError::Overloaded`] when the droppable share of the outbound
    /// queue is full, [`SendError::Closed`] when the connection is gone.
    pub fn send_droppable(&self, notification: &Notification) -> Result<(), SendError> {
        let text = serde_json::to_string(notification).map_err(|_| SendError::Closed)?;
        self.0.outbound.try_send_droppable(text)
    }

    // ---- admission control -------------------------------------------------

    /// Takes a rate-limit token.
    ///
    /// # Errors
    ///
    /// The delay after which the request may be retried.
    pub fn check_rate(&self) -> Result<(), Duration> {
        lock(&self.0.bucket).try_take()
    }

    /// Takes an in-flight slot, or `None` when the concurrency limit is hit.
    #[must_use]
    pub fn try_acquire_slot(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.0.permits).try_acquire_owned().ok()
    }

    /// The configured concurrency limit.
    #[must_use]
    pub fn max_inflight(&self) -> usize {
        self.0.max_inflight
    }

    /// Requests currently executing.
    #[must_use]
    pub fn inflight_count(&self) -> usize {
        lock(&self.0.inflight).len()
    }

    /// Registers an in-flight request and returns its cancellation token.
    /// `None` when the id is already in flight (a duplicate id is a protocol
    /// violation by the client).
    #[must_use]
    pub fn begin_request(&self, id: &RequestId) -> Option<CancellationToken> {
        let mut map = lock(&self.0.inflight);
        if map.contains_key(id) {
            return None;
        }
        let token = self.0.cancel.child_token();
        map.insert(id.clone(), token.clone());
        Some(token)
    }

    /// Removes a finished request.
    pub fn finish_request(&self, id: &RequestId) {
        lock(&self.0.inflight).remove(id);
    }

    /// Cancels an in-flight request (`$/cancelRequest`). Returns whether it
    /// was in flight.
    pub fn cancel_request(&self, id: &RequestId) -> bool {
        match lock(&self.0.inflight).get(id) {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    // ---- inbound liveness ----------------------------------------------------

    /// Records inbound traffic (any frame, ping/pong included).
    pub fn touch(&self) {
        let ms = u64::try_from(self.0.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.0.last_inbound_ms.store(ms, Ordering::Relaxed);
    }

    /// Time since the last inbound traffic.
    #[must_use]
    pub fn idle_for(&self) -> Duration {
        let last = Duration::from_millis(self.0.last_inbound_ms.load(Ordering::Relaxed));
        self.0.started.elapsed().saturating_sub(last)
    }

    // ---- server-initiated requests ---------------------------------------------

    /// The server-initiated request table.
    #[must_use]
    pub fn server_calls(&self) -> &ServerCalls {
        &self.0.calls
    }

    /// Sends a server-initiated request and waits for the client's answer.
    ///
    /// Gated by the negotiated capabilities (`permission.request` needs
    /// `interactive_approval`, `input.request` needs `message.input`), bounded
    /// by the pending table and by `timeout`. A timed-out request is cancelled
    /// at the client with `$/cancelRequest`. The answer is **never** the source
    /// of truth: for approvals the durable record decides (a missing answer
    /// leaves the approval pending, never approved).
    ///
    /// # Errors
    ///
    /// [`ClientCallError`].
    pub async fn request_client(
        &self,
        request: craft_protocol::events::ServerRequest,
        timeout: Duration,
    ) -> Result<Response, ClientCallError> {
        if !self.0.bidirectional {
            return Err(ClientCallError::NotBidirectional);
        }
        if let Some(cap) = request.required_capability()
            && !self.capabilities().contains(cap)
        {
            return Err(ClientCallError::CapabilityMissing);
        }
        let (id, rx) = self
            .0
            .calls
            .begin()
            .ok_or(ClientCallError::TooManyPending)?;
        let frame = request.into_request(id.clone());
        let text = serde_json::to_string(&frame).map_err(|_| ClientCallError::Closed)?;
        if self.send_raw(text).is_err() {
            self.0.calls.forget(&id);
            return Err(ClientCallError::Closed);
        }
        let outcome = tokio::select! {
            r = rx => r.map_err(|_| ClientCallError::Closed),
            () = tokio::time::sleep(timeout) => Err(ClientCallError::TimedOut),
            () = self.0.cancel.cancelled() => Err(ClientCallError::Closed),
        };
        if outcome.is_err() {
            self.0.calls.forget(&id);
            if let Ok(note) = serde_json::to_string(&Notification::new(
                craft_protocol::events::METHOD_CANCEL_REQUEST,
                Some(serde_json::json!({ "id": id, "reason": "timeout" })),
            )) {
                let _ = self.0.outbound.try_send(note);
            }
        }
        outcome
    }

    // ---- tasks --------------------------------------------------------------

    /// Spawns a task owned by this connection. It is aborted when the
    /// connection shuts down.
    pub fn spawn<F>(&self, fut: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        lock(&self.0.tasks).spawn(fut);
    }

    /// Collects finished tasks (so the set does not grow without bound).
    pub fn reap_tasks(&self) {
        let mut tasks = lock(&self.0.tasks);
        while tasks.try_join_next().is_some() {}
    }

    /// Number of tasks still owned by the connection.
    #[must_use]
    pub fn task_count(&self) -> usize {
        lock(&self.0.tasks).len()
    }

    /// Cancels and awaits every owned task, waiting at most `deadline` for
    /// cooperative completion before aborting.
    pub async fn shutdown_tasks(&self, deadline: Duration) {
        self.0.cancel.cancel();
        let mut tasks = std::mem::take(&mut *lock(&self.0.tasks));
        let drain = async { while tasks.join_next().await.is_some() {} };
        if tokio::time::timeout(deadline, drain).await.is_err() {
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
        }
        for (_, sub) in lock(&self.0.subs).drain() {
            sub.cancel.cancel();
        }
    }

    // ---- subscriptions --------------------------------------------------------

    /// Number of active subscriptions.
    #[must_use]
    pub fn subscription_count(&self) -> usize {
        lock(&self.0.subs).len()
    }

    /// Records a subscription.
    pub fn add_subscription(&self, id: SubscriptionId, entry: SubEntry) {
        lock(&self.0.subs).insert(id, entry);
    }

    /// Removes and stops a subscription. Returns whether it existed.
    pub fn remove_subscription(&self, id: &SubscriptionId) -> bool {
        match lock(&self.0.subs).remove(id) {
            Some(entry) => {
                entry.cancel.cancel();
                true
            }
            None => false,
        }
    }

    /// The session followed by a subscription.
    #[must_use]
    pub fn subscription_session(&self, id: &SubscriptionId) -> Option<String> {
        lock(&self.0.subs).get(id).map(|e| e.session_id.clone())
    }

    /// Ids of the subscriptions following `session`.
    #[must_use]
    pub fn subscriptions_of_session(&self, session: &str) -> Vec<SubscriptionId> {
        lock(&self.0.subs)
            .iter()
            .filter(|(_, e)| e.session_id == session)
            .map(|(id, _)| id.clone())
            .collect()
    }

    // ---- response gates -----------------------------------------------------

    /// Reserves a gate that opens once the response to request `id` has been
    /// queued, so that notifications caused by the request (the first
    /// `event.notify` of a new subscription) cannot overtake its response.
    #[must_use]
    pub fn gate_for(&self, id: &RequestId) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        lock(&self.0.gates).insert(id.clone(), tx);
        rx
    }

    /// Opens the gate of request `id`, if any.
    pub fn open_gate(&self, id: &RequestId) {
        if let Some(tx) = lock(&self.0.gates).remove(id) {
            let _ = tx.send(());
        }
    }
}
