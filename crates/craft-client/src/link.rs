//! One live connection ("link"): the request multiplexer plus its reader and
//! writer tasks.
//!
//! Ownership: the supervisor ([`crate::core`]) owns the `JoinSet` holding the
//! link's two tasks; the tasks stop when the link's cancellation token (a
//! child of the client's root token) fires or when the transport fails. There
//! are no detached tasks.
//!
//! Backpressure: callers enqueue requests on a bounded queue (`send_queue`);
//! when it is full they wait, bounded by their request timeout. Control
//! messages (cancellations, acks, replies to server requests) use a second
//! queue so they are never stuck behind a request backlog; if even that queue
//! is full they are dropped (they are all best effort or superseded).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use craft_protocol::capabilities::CapabilitySet;
use craft_protocol::jsonrpc::{self, Message, RequestId};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

use crate::engine::Core;
use crate::error::{ClientError, TransportError};
use crate::pending::{PendingCall, PendingGuard};
use crate::transport::{Connection, FrameSink, FrameStream, Inbound, TransportFeatures};
use crate::util::reap;

/// Outcome delivered to a waiting request.
pub(crate) type CallResult = Result<jsonrpc::Response, ClientError>;

/// Why a link ended.
#[derive(Debug, Clone)]
pub(crate) enum Closure {
    /// The transport failed or the peer disconnected.
    Transport(TransportError),
    /// The client shut the link down.
    Local,
}

impl Closure {
    fn to_error(&self) -> ClientError {
        match self {
            Self::Transport(e) => ClientError::Transport(e.clone()),
            Self::Local => ClientError::Closed,
        }
    }

    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Transport(e) => e.to_string(),
            Self::Local => "closed locally".to_owned(),
        }
    }
}

#[derive(Default)]
struct PendingTable {
    closed: Option<Closure>,
    waiting: HashMap<RequestId, oneshot::Sender<CallResult>>,
}

pub(crate) struct Link {
    pub(crate) generation: u64,
    out: mpsc::Sender<Message>,
    ctl: mpsc::Sender<Message>,
    pending: Mutex<PendingTable>,
    /// Fires when the link is unusable (transport failed or closed).
    pub(crate) dead: CancellationToken,
    /// Fires to ask the link's tasks to stop.
    pub(crate) cancel: CancellationToken,
    pub(crate) features: TransportFeatures,
    /// Capabilities negotiated by `client.hello` (unset until then).
    negotiated: OnceLock<CapabilitySet>,
    /// Running server-request handlers, so `$/cancelRequest` can reach them.
    server_calls: Mutex<HashMap<RequestId, CancellationToken>>,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link")
            .field("generation", &self.generation)
            .field("dead", &self.dead.is_cancelled())
            .finish_non_exhaustive()
    }
}

impl Link {
    /// Creates the link and spawns its writer and reader into a new `JoinSet`.
    pub(crate) fn spawn(
        core: &Arc<Core>,
        connection: Connection,
        generation: u64,
    ) -> (Arc<Self>, JoinSet<()>) {
        let (out_tx, out_rx) = mpsc::channel(core.cfg.send_queue);
        let (ctl_tx, ctl_rx) = mpsc::channel(1024);
        let link = Arc::new(Self {
            generation,
            out: out_tx,
            ctl: ctl_tx,
            pending: Mutex::new(PendingTable::default()),
            dead: CancellationToken::new(),
            cancel: core.root.child_token(),
            features: connection.features,
            negotiated: OnceLock::new(),
            server_calls: Mutex::new(HashMap::new()),
        });
        let mut tasks = JoinSet::new();
        core.tasks.spawn(
            &mut tasks,
            run_writer(connection.sink, out_rx, ctl_rx, link.clone()),
        );
        core.tasks.spawn(
            &mut tasks,
            run_reader(connection.stream, link.clone(), core.clone()),
        );
        (link, tasks)
    }

    pub(crate) fn set_negotiated(&self, capabilities: CapabilitySet) {
        let _ = self.negotiated.set(capabilities);
    }

    pub(crate) fn negotiated(&self) -> Option<&CapabilitySet> {
        self.negotiated.get()
    }

    /// Marks the link dead, fails every waiting request with `closure` and
    /// stops the tasks. The first call wins; later calls are no-ops.
    pub(crate) fn fail(&self, closure: Closure) {
        let drained = {
            let mut table = lock(&self.pending);
            if table.closed.is_some() {
                return;
            }
            table.closed = Some(closure.clone());
            std::mem::take(&mut table.waiting)
        };
        for (_, waiter) in drained {
            let _ = waiter.send(Err(closure.to_error()));
        }
        self.dead.cancel();
    }

    pub(crate) fn closure(&self) -> Option<Closure> {
        lock(&self.pending).closed.clone()
    }

    pub(crate) fn is_dead(&self) -> bool {
        self.dead.is_cancelled()
    }

    fn register(&self, id: RequestId) -> Result<oneshot::Receiver<CallResult>, ClientError> {
        let mut table = lock(&self.pending);
        if let Some(closure) = &table.closed {
            return Err(closure.to_error());
        }
        let (tx, rx) = oneshot::channel();
        table.waiting.insert(id, tx);
        Ok(rx)
    }

    /// Frees the slot of `id` (cancellation, timeout, drop).
    pub(crate) fn forget(&self, id: &RequestId) {
        lock(&self.pending).waiting.remove(id);
    }

    /// Number of requests waiting for a response (for tests and diagnostics).
    pub(crate) fn pending_len(&self) -> usize {
        lock(&self.pending).waiting.len()
    }

    fn complete(&self, id: &RequestId, result: CallResult) {
        let waiter = lock(&self.pending).waiting.remove(id);
        match waiter {
            Some(waiter) => {
                let _ = waiter.send(result);
            }
            None => tracing::debug!(%id, "ignoring response for an unknown or cancelled request"),
        }
    }

    /// Enqueues `request` and returns the handle awaiting its response.
    pub(crate) async fn start(
        self: &Arc<Self>,
        request: jsonrpc::Request,
        timeout: Duration,
    ) -> Result<PendingCall, ClientError> {
        let id = request.id.clone();
        let method = request.method.clone();
        let rx = self.register(id.clone())?;
        // The guard exists before the (possibly waiting) enqueue so that a
        // caller dropping this future mid-enqueue frees the slot.
        let guard = PendingGuard::new(self.clone(), id);
        let started = tokio::time::Instant::now();
        match tokio::time::timeout(timeout, self.out.send(Message::Request(request))).await {
            // One budget for queueing plus waiting for the response.
            Ok(Ok(())) => {
                let remaining = timeout
                    .saturating_sub(started.elapsed())
                    .max(Duration::from_millis(1));
                Ok(PendingCall::new(guard, rx, method, remaining))
            }
            Ok(Err(_)) => Err(self.closure().map_or_else(
                || ClientError::Transport(TransportError::ConnectionLost("writer stopped".into())),
                |c| c.to_error(),
            )),
            Err(_) => Err(ClientError::Timeout {
                method,
                after: timeout,
            }),
        }
    }

    /// Non-blocking send on the control queue. Returns false when dropped.
    pub(crate) fn try_send_control(&self, message: Message) -> bool {
        if self.dead.is_cancelled() {
            return false;
        }
        let sent = self.ctl.try_send(message).is_ok();
        if !sent {
            tracing::debug!("control queue full or closed; dropping best-effort message");
        }
        sent
    }

    pub(crate) fn register_server_call(&self, id: RequestId) -> CancellationToken {
        let token = self.cancel.child_token();
        lock(&self.server_calls).insert(id, token.clone());
        token
    }

    pub(crate) fn finish_server_call(&self, id: &RequestId) {
        lock(&self.server_calls).remove(id);
    }

    pub(crate) fn cancel_server_call(&self, id: &RequestId) {
        if let Some(token) = lock(&self.server_calls).get(id) {
            token.cancel();
        }
    }
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // A poisoned lock only means another thread panicked while holding it;
    // the protected tables stay structurally valid, so keep going.
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn next_tick(ticker: &mut Option<tokio::time::Interval>) {
    match ticker {
        Some(interval) => {
            interval.tick().await;
        }
        None => std::future::pending().await,
    }
}

async fn send_one(sink: &mut Box<dyn FrameSink>, message: Message, link: &Link) -> bool {
    tokio::select! {
        biased;
        () = link.cancel.cancelled() => false,
        result = sink.send(message) => match result {
            Ok(()) => true,
            Err(error) => {
                link.fail(Closure::Transport(error));
                false
            }
        },
    }
}

async fn run_writer(
    mut sink: Box<dyn FrameSink>,
    mut out: mpsc::Receiver<Message>,
    mut ctl: mpsc::Receiver<Message>,
    link: Arc<Link>,
) {
    let mut ticker = sink.keepalive_interval().map(|period| {
        let mut interval = tokio::time::interval(period);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        interval
    });
    // The first tick of an interval completes immediately.
    if let Some(interval) = ticker.as_mut() {
        interval.tick().await;
    }
    loop {
        tokio::select! {
            biased;
            () = link.cancel.cancelled() => {
                // Graceful stop: flush what is already queued, bounded.
                let flush = async {
                    while let Ok(message) = ctl.try_recv() {
                        if sink.send(message).await.is_err() { return; }
                    }
                    while let Ok(message) = out.try_recv() {
                        if sink.send(message).await.is_err() { return; }
                    }
                };
                let _ = tokio::time::timeout(Duration::from_millis(500), flush).await;
                break;
            }
            () = link.dead.cancelled() => break,
            Some(message) = ctl.recv() => {
                if !send_one(&mut sink, message, &link).await { break; }
            }
            Some(message) = out.recv() => {
                if !send_one(&mut sink, message, &link).await { break; }
            }
            () = next_tick(&mut ticker) => {
                if let Err(error) = sink.keepalive().await {
                    link.fail(Closure::Transport(error));
                    break;
                }
            }
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), sink.close()).await;
    link.fail(Closure::Local);
}

async fn run_reader(mut stream: Box<dyn FrameStream>, link: Arc<Link>, core: Arc<Core>) {
    // Handlers of server-initiated requests are owned by the reader: they are
    // aborted when the link ends.
    let mut handlers: JoinSet<()> = JoinSet::new();
    let permits = Arc::new(Semaphore::new(core.cfg.max_server_requests.max(1)));
    loop {
        let inbound = tokio::select! {
            biased;
            () = link.dead.cancelled() => break,
            () = link.cancel.cancelled() => {
                link.fail(Closure::Local);
                break;
            }
            inbound = stream.recv() => inbound,
        };
        match inbound {
            Ok(Some(Inbound::Message(message))) => match message {
                Message::Response(response) => match response.id.clone() {
                    Some(id) => link.complete(&id, Ok(response)),
                    None => tracing::warn!("server sent an error response without an id"),
                },
                Message::Notification(notification) => {
                    core.handle_notification(&link, notification).await;
                }
                Message::Request(request) => {
                    core.handle_server_request(&link, request, &mut handlers, &permits);
                }
            },
            Ok(Some(Inbound::Malformed(failure))) => {
                tracing::warn!(error = %failure, "ignoring malformed frame from server");
            }
            Ok(Some(Inbound::RequestFailed { id, error })) => {
                link.complete(&id, Err(ClientError::Transport(error)));
            }
            Ok(None) => {
                link.fail(Closure::Transport(TransportError::ConnectionLost(
                    "peer closed the connection".into(),
                )));
                break;
            }
            Err(error) => {
                link.fail(Closure::Transport(error));
                break;
            }
        }
        reap(&mut handlers);
    }
}
