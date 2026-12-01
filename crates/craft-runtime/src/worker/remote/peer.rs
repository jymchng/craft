//! [`RpcPeer`]: one side of an established worker channel.
//!
//! # Ownership (CLAUDE.md §8.1)
//!
//! | Task | Owner | Stops when |
//! |---|---|---|
//! | reader (decodes frames, routes responses, starts handlers) | `RpcPeer` | peer closed, EOF, protocol error |
//! | writer (drains the bounded outbound queue) | `RpcPeer` | peer closed, write error |
//! | one task per inbound request / notice | the reader's `JoinSet` | handler returns; aborted when the reader stops |
//!
//! Every queue is bounded: outbound frames (`outbound_capacity`; callers wait,
//! notices are dropped when full), inbound handlers (`max_inflight`; the
//! reader stops reading when exhausted, which pushes back on the socket), and
//! pending calls (one per outstanding request, each with a timeout).
//!
//! A closed peer fails every pending call with `Closed` and every new one
//! immediately. Nothing is retried here: whether a call may be repeated is
//! the caller's decision (the gateway contract makes most calls idempotent).

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use super::error::{WireError, WireErrorCode};
use super::frame::{self, DEFAULT_MAX_FRAME_BYTES, FrameError};
use super::wire::Message;

/// Limits of one peer.
#[derive(Debug, Clone)]
pub struct PeerConfig {
    /// Largest frame accepted or sent.
    pub max_frame: usize,
    /// Concurrent inbound requests being handled.
    pub max_inflight: usize,
    /// Outbound frames waiting for the writer.
    pub outbound_capacity: usize,
    /// Default upper bound of one outgoing call.
    pub call_timeout: Duration,
}

impl Default for PeerConfig {
    fn default() -> Self {
        Self {
            max_frame: DEFAULT_MAX_FRAME_BYTES,
            max_inflight: 64,
            outbound_capacity: 256,
            call_timeout: Duration::from_secs(30),
        }
    }
}

/// Handles what the other side sends.
#[async_trait]
pub trait Inbound: Send + Sync {
    /// Answer one request.
    async fn request(&self, body: Value) -> Result<Value, WireError>;
    /// Take one notice (no answer).
    async fn notice(&self, body: Value);
}

/// Counters of one peer (for diagnostics and tests).
#[derive(Debug, Default)]
pub struct PeerStats {
    /// Notices dropped because a queue was full.
    pub notices_dropped: AtomicU64,
    /// Frames that could not be decoded (the peer is closed after one).
    pub protocol_errors: AtomicU64,
}

type Pending = HashMap<u64, oneshot::Sender<Result<Value, WireError>>>;

struct PeerInner {
    out: mpsc::Sender<Message>,
    pending: Mutex<Pending>,
    next_id: AtomicU64,
    closed: CancellationToken,
    config: PeerConfig,
    stats: PeerStats,
    reason: Mutex<Option<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl PeerInner {
    fn close(&self, reason: &str) {
        {
            let mut r = lock(&self.reason);
            if r.is_none() {
                *r = Some(reason.chars().take(200).collect());
            }
        }
        self.closed.cancel();
        // Fail every pending call now (dropping the senders).
        lock(&self.pending).clear();
    }
}

struct PeerTasks {
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

/// One established channel. See the module documentation.
pub struct RpcPeer {
    inner: Arc<PeerInner>,
    tasks: Mutex<Option<PeerTasks>>,
}

impl fmt::Debug for RpcPeer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RpcPeer")
            .field("closed", &self.inner.closed.is_cancelled())
            .field("pending", &lock(&self.inner.pending).len())
            .finish_non_exhaustive()
    }
}

impl Drop for RpcPeer {
    fn drop(&mut self) {
        self.inner.close("peer dropped");
        if let Some(t) = lock(&self.tasks).take() {
            t.reader.abort();
            t.writer.abort();
        }
    }
}

impl RpcPeer {
    /// Start the peer's tasks over an established (handshaken) stream.
    pub fn start<R, W>(reader: R, writer: W, handler: Arc<dyn Inbound>, config: PeerConfig) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out_tx, out_rx) = mpsc::channel(config.outbound_capacity.max(1));
        let inner = Arc::new(PeerInner {
            out: out_tx,
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            closed: CancellationToken::new(),
            config,
            stats: PeerStats::default(),
            reason: Mutex::new(None),
        });
        let writer = tokio::spawn(write_loop(Arc::clone(&inner), writer, out_rx));
        let reader = tokio::spawn(read_loop(Arc::clone(&inner), reader, handler));
        Self {
            inner,
            tasks: Mutex::new(Some(PeerTasks { reader, writer })),
        }
    }

    /// Call the other side with the default timeout.
    ///
    /// # Errors
    ///
    /// The remote error, `Timeout`, or `Closed`.
    pub async fn call(&self, body: Value) -> Result<Value, WireError> {
        self.call_with_timeout(body, self.inner.config.call_timeout)
            .await
    }

    /// Call the other side, waiting at most `timeout` for the answer.
    ///
    /// # Errors
    ///
    /// The remote error, `Timeout`, or `Closed`.
    pub async fn call_with_timeout(
        &self,
        body: Value,
        timeout: Duration,
    ) -> Result<Value, WireError> {
        if self.inner.closed.is_cancelled() {
            return Err(WireError::closed());
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&self.inner.pending).insert(id, tx);
        let guard = PendingGuard {
            inner: &self.inner,
            id,
        };
        let send = async {
            self.inner
                .out
                .send(Message::Request { id, body })
                .await
                .map_err(|_| WireError::closed())?;
            rx.await.map_err(|_| WireError::closed())?
        };
        let result = tokio::select! {
            () = self.inner.closed.cancelled() => Err(WireError::closed()),
            r = tokio::time::timeout(timeout, send) => r.unwrap_or_else(|_| Err(WireError::timeout())),
        };
        drop(guard);
        result
    }

    /// Send a notice without waiting. `false` when it was dropped (queue
    /// full or peer closed).
    pub fn notify(&self, body: Value) -> bool {
        if self.inner.closed.is_cancelled() {
            return false;
        }
        match self.inner.out.try_send(Message::Notice { body }) {
            Ok(()) => true,
            Err(_) => {
                self.inner
                    .stats
                    .notices_dropped
                    .fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    /// Whether the peer is closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.inner.closed.is_cancelled()
    }

    /// Resolves when the peer closed (EOF, error or [`close`](Self::close)).
    pub async fn closed(&self) {
        self.inner.closed.cancelled().await;
    }

    /// A token cancelled when the peer closes.
    #[must_use]
    pub fn closed_token(&self) -> CancellationToken {
        self.inner.closed.clone()
    }

    /// Why the peer closed, if it did.
    #[must_use]
    pub fn close_reason(&self) -> Option<String> {
        lock(&self.inner.reason).clone()
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> &PeerStats {
        &self.inner.stats
    }

    /// Close the channel and join the tasks (bounded by `grace`). Returns the
    /// number of tasks that had to be aborted. Idempotent.
    pub async fn close(&self, grace: Duration) -> usize {
        self.inner.close("closed locally");
        let tasks = lock(&self.tasks).take();
        let Some(tasks) = tasks else {
            return 0;
        };
        let mut leaked = 0;
        for h in [tasks.writer, tasks.reader] {
            let abort = h.abort_handle();
            if tokio::time::timeout(grace, h).await.is_err() {
                abort.abort();
                leaked += 1;
            }
        }
        leaked
    }
}

/// Removes a pending entry when the call ends for any reason (timeout,
/// cancellation of the caller's future).
struct PendingGuard<'a> {
    inner: &'a PeerInner,
    id: u64,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        lock(&self.inner.pending).remove(&self.id);
    }
}

async fn write_loop<W: AsyncWrite + Unpin>(
    inner: Arc<PeerInner>,
    mut writer: W,
    mut out: mpsc::Receiver<Message>,
) {
    loop {
        let next = tokio::select! {
            biased;
            () = inner.closed.cancelled() => break,
            m = out.recv() => m,
        };
        let Some(message) = next else { break };
        match frame::write_frame(&mut writer, &message, inner.config.max_frame).await {
            Ok(()) => {}
            Err(FrameError::BadLength { .. } | FrameError::Encode(_)) => {
                // Our own message is too large: answer requests with an error
                // instead of tearing the channel down.
                if let Message::Response { id, .. } = message {
                    let err = Message::Response {
                        id,
                        ok: None,
                        error: Some(WireError::new(
                            WireErrorCode::Constraint,
                            "response exceeds the channel's frame limit",
                        )),
                    };
                    if frame::write_frame(&mut writer, &err, inner.config.max_frame)
                        .await
                        .is_err()
                    {
                        inner.close("write failed");
                        break;
                    }
                } else if let Message::Request { id, .. } = message
                    && let Some(tx) = lock(&inner.pending).remove(&id)
                {
                    let _ = tx.send(Err(WireError::new(
                        WireErrorCode::Constraint,
                        "request exceeds the channel's frame limit",
                    )));
                }
            }
            Err(e) => {
                inner.close(&format!("write failed: {e}"));
                break;
            }
        }
    }
    let _ = writer.shutdown().await;
}

async fn read_loop<R: AsyncRead + Unpin>(
    inner: Arc<PeerInner>,
    mut reader: R,
    handler: Arc<dyn Inbound>,
) {
    let permits = Arc::new(Semaphore::new(inner.config.max_inflight.max(1)));
    let mut handlers: JoinSet<()> = JoinSet::new();
    loop {
        while handlers.try_join_next().is_some() {}
        let next = tokio::select! {
            biased;
            () = inner.closed.cancelled() => break,
            m = frame::read_frame::<Message, _>(&mut reader, inner.config.max_frame) => m,
        };
        let message = match next {
            Ok(m) => m,
            Err(FrameError::Closed) => {
                inner.close("peer closed the connection");
                break;
            }
            Err(e) => {
                if matches!(e, FrameError::Decode(_) | FrameError::BadLength { .. }) {
                    inner.stats.protocol_errors.fetch_add(1, Ordering::Relaxed);
                }
                tracing::warn!(component = "worker_channel", error = %e, "closing the worker channel");
                inner.close(&format!("read failed: {e}"));
                break;
            }
        };
        match message {
            Message::Response { id, ok, error } => {
                let waiter = lock(&inner.pending).remove(&id);
                if let Some(tx) = waiter {
                    let r = match error {
                        Some(e) => Err(e),
                        None => Ok(ok.unwrap_or(Value::Null)),
                    };
                    let _ = tx.send(r);
                }
                // An unknown id: the caller timed out and went away.
            }
            Message::Request { id, body } => {
                let permit = tokio::select! {
                    () = inner.closed.cancelled() => break,
                    p = Arc::clone(&permits).acquire_owned() => p,
                };
                let Ok(permit) = permit else { break };
                let h = Arc::clone(&handler);
                let out = inner.out.clone();
                handlers.spawn(async move {
                    let r = h.request(body).await;
                    let (ok, error) = match r {
                        Ok(v) => (Some(v), None),
                        Err(e) => (None, Some(e)),
                    };
                    let _ = out.send(Message::Response { id, ok, error }).await;
                    drop(permit);
                });
            }
            Message::Notice { body } => {
                if let Ok(permit) = Arc::clone(&permits).try_acquire_owned() {
                    let h = Arc::clone(&handler);
                    handlers.spawn(async move {
                        h.notice(body).await;
                        drop(permit);
                    });
                } else {
                    inner.stats.notices_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            Message::Hello(_) | Message::Welcome(_) | Message::Refused(_) => {
                inner.stats.protocol_errors.fetch_add(1, Ordering::Relaxed);
                inner.close("handshake message after the handshake");
                break;
            }
        }
    }
    handlers.abort_all();
    while handlers.join_next().await.is_some() {}
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[derive(Debug)]
    struct Echo;

    #[async_trait]
    impl Inbound for Echo {
        async fn request(&self, body: Value) -> Result<Value, WireError> {
            if body == Value::String("fail".into()) {
                return Err(WireError::bad_request("nope"));
            }
            if body == Value::String("hang".into()) {
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
            Ok(body)
        }
        async fn notice(&self, _body: Value) {}
    }

    fn pair(config: PeerConfig) -> (RpcPeer, RpcPeer) {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        (
            RpcPeer::start(ar, aw, Arc::new(Echo), config.clone()),
            RpcPeer::start(br, bw, Arc::new(Echo), config),
        )
    }

    #[tokio::test]
    async fn calls_errors_timeouts_and_close() {
        let (a, b) = pair(PeerConfig {
            call_timeout: Duration::from_millis(200),
            ..PeerConfig::default()
        });
        assert_eq!(
            a.call(Value::from(7)).await.unwrap(),
            Value::from(7),
            "echo"
        );
        assert_eq!(
            b.call(Value::String("fail".into())).await.unwrap_err().code,
            WireErrorCode::BadRequest
        );
        assert_eq!(
            a.call(Value::String("hang".into())).await.unwrap_err().code,
            WireErrorCode::Timeout
        );
        assert!(a.notify(Value::Null));
        assert_eq!(b.close(Duration::from_secs(1)).await, 0);
        tokio::time::timeout(Duration::from_secs(2), a.closed())
            .await
            .unwrap();
        assert_eq!(
            a.call(Value::Null).await.unwrap_err().code,
            WireErrorCode::Closed
        );
        assert!(!a.notify(Value::Null));
        assert_eq!(a.close(Duration::from_secs(1)).await, 0);
    }

    #[tokio::test]
    async fn pending_calls_fail_when_the_peer_goes_away() {
        let (a, b) = pair(PeerConfig::default());
        let call = tokio::spawn(async move {
            let r = a.call(Value::String("hang".into())).await;
            (a, r)
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(b);
        let (_a, r) = call.await.unwrap();
        assert_eq!(r.unwrap_err().code, WireErrorCode::Closed);
    }

    #[tokio::test]
    async fn garbage_closes_the_channel() {
        let (a, mut b) = tokio::io::duplex(1024);
        let (ar, aw) = tokio::io::split(a);
        let peer = RpcPeer::start(ar, aw, Arc::new(Echo), PeerConfig::default());
        b.write_all(&5u32.to_be_bytes()).await.unwrap();
        b.write_all(b"\xff\xfe{}x").await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), peer.closed())
            .await
            .unwrap();
        assert_eq!(peer.stats().protocol_errors.load(Ordering::Relaxed), 1);
    }
}
