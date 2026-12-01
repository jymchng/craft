//! Server-side bookkeeping that the shared [`MockEngine`](crate::common::MockEngine) does
//! not cover: what happened to each exchange on the wire, and how many tasks are alive.
//!
//! Both are plain `std` primitives behind short critical sections; nothing here is
//! held across an `.await`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// How the server's side of one request/response exchange ended.
///
/// Available through
/// [`MockedProviderServer::exchange`](super::MockedProviderServer::exchange) and
/// [`wait_for_outcome`](super::MockedProviderServer::wait_for_outcome). The engine's
/// recorded request is immutable, so this is the place where "the client went away" is
/// visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExchangeOutcome {
    /// The request was received and the response is still being produced.
    Pending,
    /// The scripted response was delivered completely (a script that ends in
    /// [`StreamStep::End`](crate::common::StreamStep::End), runs out of steps, or a
    /// buffered body). Truncated scripts count as completed: truncation is the script.
    Completed,
    /// Strict mode: no expectation could answer; a `{"mock_error": ..}` body was sent.
    MockError,
    /// The script deliberately killed the connection (a
    /// [`StreamStep::Error`](crate::common::StreamStep::Error) or a
    /// [`ResponseSpec::error`](crate::common::ResponseSpec::error)).
    ScriptedAbort,
    /// The client closed the connection before the response was complete (the response
    /// body or the delayed head was dropped by the HTTP layer).
    ClientDisconnected,
    /// The server was stopped while the exchange was in flight.
    ServerShutdown,
}

impl ExchangeOutcome {
    /// Whether the exchange has ended one way or another.
    #[must_use]
    pub fn is_final(self) -> bool {
        self != Self::Pending
    }
}

/// What the server knows about one request beyond the engine's recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exchange {
    /// The request's sequence number (the same as `RecordedRequest::sequence`).
    pub sequence: u64,
    /// The status sent, once the head went out. `None` for scripted aborts before the
    /// head or while the head is still delayed.
    pub status: Option<u16>,
    /// How the exchange ended.
    pub outcome: ExchangeOutcome,
}

pub(crate) struct ExchangeLog {
    map: Mutex<BTreeMap<u64, Exchange>>,
    version: watch::Sender<u64>,
}

impl ExchangeLog {
    pub(crate) fn new() -> Self {
        Self {
            map: Mutex::new(BTreeMap::new()),
            version: watch::channel(0).0,
        }
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<u64, Exchange>> {
        self.map.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn bump(&self) {
        self.version.send_modify(|v| *v = v.wrapping_add(1));
    }

    pub(crate) fn begin(&self, sequence: u64) {
        self.lock().insert(
            sequence,
            Exchange {
                sequence,
                status: None,
                outcome: ExchangeOutcome::Pending,
            },
        );
        self.bump();
    }

    pub(crate) fn set_status(&self, sequence: u64, status: u16) {
        if let Some(e) = self.lock().get_mut(&sequence) {
            e.status = Some(status);
        }
        self.bump();
    }

    /// Sets a final outcome unless one is already set.
    pub(crate) fn finish(&self, sequence: u64, outcome: ExchangeOutcome) {
        if let Some(e) = self.lock().get_mut(&sequence)
            && e.outcome == ExchangeOutcome::Pending
        {
            e.outcome = outcome;
        }
        self.bump();
    }

    pub(crate) fn get(&self, sequence: u64) -> Option<Exchange> {
        self.lock().get(&sequence).copied()
    }

    pub(crate) fn all(&self) -> Vec<Exchange> {
        self.lock().values().copied().collect()
    }

    pub(crate) fn clear(&self) {
        self.lock().clear();
        self.bump();
    }

    pub(crate) async fn wait_for(
        &self,
        sequence: u64,
        pred: impl Fn(&Exchange) -> bool,
    ) -> Exchange {
        let mut rx = self.version.subscribe();
        loop {
            if let Some(e) = self.get(sequence)
                && pred(&e)
            {
                return e;
            }
            // The sender lives as long as `self`; an error cannot happen while we wait.
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

/// Ends the exchange as [`ExchangeOutcome::ClientDisconnected`] (or `ServerShutdown`) when
/// dropped without an explicit outcome.
pub(crate) struct ExchangeGuard {
    log: Arc<ExchangeLog>,
    sequence: u64,
    hard: CancellationToken,
    done: bool,
}

impl ExchangeGuard {
    pub(crate) fn new(log: Arc<ExchangeLog>, sequence: u64, hard: CancellationToken) -> Self {
        log.begin(sequence);
        Self {
            log,
            sequence,
            hard,
            done: false,
        }
    }

    pub(crate) fn set_status(&self, status: u16) {
        self.log.set_status(self.sequence, status);
    }

    pub(crate) fn finish(&mut self, outcome: ExchangeOutcome) {
        self.done = true;
        self.log.finish(self.sequence, outcome);
    }
}

impl Drop for ExchangeGuard {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let outcome = if self.hard.is_cancelled() {
            ExchangeOutcome::ServerShutdown
        } else {
            ExchangeOutcome::ClientDisconnected
        };
        self.log.finish(self.sequence, outcome);
    }
}

/// Counts the tasks the server has alive (the supervisor and one per connection).
///
/// Cloneable and independent of the server handle, so a test can keep it across
/// `shutdown()` or `drop` and prove that nothing leaked.
#[derive(Debug, Clone, Default)]
pub struct TaskMonitor {
    live: Arc<AtomicUsize>,
}

impl TaskMonitor {
    /// Tasks currently alive.
    #[must_use]
    pub fn live(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }

    pub(crate) fn token(&self) -> TaskToken {
        self.live.fetch_add(1, Ordering::SeqCst);
        TaskToken {
            live: Arc::clone(&self.live),
        }
    }
}

/// Decrements the live-task count when the owning future is dropped (finished, aborted
/// or never polled).
pub(crate) struct TaskToken {
    live: Arc<AtomicUsize>,
}

impl Drop for TaskToken {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}
