//! The worker side of the channel: [`WorkerAgent`] answers the control
//! plane's commands by driving a local [`WorkerHost`], and [`ReportForwarder`]
//! delivers the host's turn reports to the control plane.
//!
//! # Ownership
//!
//! | Task | Owner | Stops when |
//! |---|---|---|
//! | report forwarder | [`ReportForwarder`] | its `stop`, after flushing (bounded) |
//!
//! A report is retried while the call fails transiently (the channel may be
//! reconnecting), and dropped only when the forwarder stops: the control
//! plane recovers an unreported turn from durable state (lease expiry or a
//! declared-dead worker).

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::error::{WireError, WireErrorCode};
use super::link::ControlLink;
use super::peer::Inbound;
use super::wire::{
    AssignAnswer, DaemonNotice, DaemonRequest, WireShutdownReport, WireStopResult, WorkerRequest,
    from_value, to_value,
};
use crate::worker::{AssignError, HostEvent, WorkerEndpoint, WorkerHost};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How long a command waits for the host while the worker is still starting
/// (the control plane may assign work right after the registration).
const HOST_WAIT: Duration = Duration::from_secs(10);

/// Answers [`DaemonRequest`]s with a local [`WorkerHost`].
pub struct WorkerAgent {
    host: watch::Sender<Option<Arc<WorkerHost>>>,
    forwarder: OnceLock<Arc<ReportForwarder>>,
    shutdown: CancellationToken,
    report: Mutex<Option<WireShutdownReport>>,
}

impl fmt::Debug for WorkerAgent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerAgent")
            .field("host", &self.host.borrow().is_some())
            .field("shutdown", &self.shutdown.is_cancelled())
            .finish_non_exhaustive()
    }
}

impl Default for WorkerAgent {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkerAgent {
    /// An agent without a host yet: commands wait (bounded) until
    /// [`set_host`](Self::set_host).
    #[must_use]
    pub fn new() -> Self {
        let (host, _) = watch::channel(None);
        Self {
            host,
            forwarder: OnceLock::new(),
            shutdown: CancellationToken::new(),
            report: Mutex::new(None),
        }
    }

    /// Install the host and the forwarder its reports go through.
    pub fn set_host(&self, host: Arc<WorkerHost>, forwarder: Arc<ReportForwarder>) {
        let _ = self.forwarder.set(forwarder);
        self.host.send_replace(Some(host));
    }

    /// Cancelled once the control plane asked the worker to shut down and the
    /// host has stopped.
    #[must_use]
    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    /// The report of the requested shutdown, if one ran.
    #[must_use]
    pub fn shutdown_report(&self) -> Option<WireShutdownReport> {
        *lock(&self.report)
    }

    async fn host(&self) -> Result<Arc<WorkerHost>, WireError> {
        let mut rx = self.host.subscribe();
        let waited = tokio::time::timeout(HOST_WAIT, rx.wait_for(Option::is_some)).await;
        match waited {
            Ok(Ok(h)) => h
                .as_ref()
                .cloned()
                .ok_or_else(|| WireError::new(WireErrorCode::Unavailable, "worker is starting")),
            _ => Err(WireError::new(
                WireErrorCode::Unavailable,
                "worker is starting",
            )),
        }
    }
}

#[async_trait]
impl Inbound for WorkerAgent {
    async fn request(&self, body: Value) -> Result<Value, WireError> {
        match from_value::<DaemonRequest>(body)? {
            DaemonRequest::Assign { assignment } => {
                let host = self.host().await?;
                let answer = match host.assign(assignment.into()) {
                    Ok(()) => AssignAnswer::Accepted,
                    Err(AssignError::Full(_)) => AssignAnswer::Full,
                    Err(AssignError::Closed(_)) => AssignAnswer::Closed,
                    Err(AssignError::Duplicate(_)) => AssignAnswer::Duplicate,
                };
                to_value(&answer)
            }
            DaemonRequest::Stop { session_id, mode } => {
                let host = self.host().await?;
                let r = host.stop_turn(&session_id, mode.into()).await;
                to_value(&WireStopResult::from(r))
            }
            DaemonRequest::Shutdown { deadline_ms } => {
                if let Some(r) = self.shutdown_report() {
                    return to_value(&r);
                }
                let host = self.host().await?;
                let deadline = Duration::from_millis(deadline_ms);
                let report = WireShutdownReport::from(host.shutdown(deadline).await);
                // Every turn task has reported into the forwarder's queue by
                // now; deliver those reports before answering, so the
                // supervisor applies them in its flush step.
                if let Some(f) = self.forwarder.get() {
                    f.flush(Duration::from_secs(2)).await;
                }
                *lock(&self.report) = Some(report);
                self.shutdown.cancel();
                to_value(&report)
            }
        }
    }

    async fn notice(&self, body: Value) {
        let Ok(notice) = from_value::<DaemonNotice>(body) else {
            return;
        };
        match notice {
            DaemonNotice::Deliver {
                session_id,
                message,
            } => {
                let host = self.host.borrow().clone();
                if let Some(host) = host {
                    let _ = host.deliver(&session_id, message.into());
                }
            }
        }
    }
}

/// Delivers [`HostEvent`]s to the control plane. See the module docs.
pub struct ReportForwarder {
    tx: mpsc::Sender<HostEvent>,
    busy: Arc<AtomicBool>,
    drained: watch::Receiver<u64>,
    stop: CancellationToken,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl fmt::Debug for ReportForwarder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReportForwarder")
            .field("busy", &self.busy.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl Drop for ReportForwarder {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(t) = lock(&self.task).take() {
            t.abort();
        }
    }
}

impl ReportForwarder {
    /// Start forwarding through `link`. Give [`sender`](Self::sender) to the
    /// host as its `events_tx`.
    #[must_use]
    pub fn start(link: Arc<dyn ControlLink>, capacity: usize) -> Arc<Self> {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let (drained_tx, drained) = watch::channel(0u64);
        let busy = Arc::new(AtomicBool::new(false));
        let stop = CancellationToken::new();
        let task = tokio::spawn(forward_loop(
            link,
            rx,
            Arc::clone(&busy),
            drained_tx,
            stop.clone(),
        ));
        Arc::new(Self {
            tx,
            busy,
            drained,
            stop,
            task: Mutex::new(Some(task)),
        })
    }

    /// The host's report channel (`HostDeps::events_tx`).
    #[must_use]
    pub fn sender(&self) -> mpsc::Sender<HostEvent> {
        self.tx.clone()
    }

    fn idle(&self) -> bool {
        self.tx.capacity() == self.tx.max_capacity() && !self.busy.load(Ordering::SeqCst)
    }

    /// Wait (at most `limit`) until every queued report was delivered. Call
    /// it once no more reports are produced (after the host stopped).
    pub async fn flush(&self, limit: Duration) {
        let mut rx = self.drained.clone();
        let _ = tokio::time::timeout(limit, async {
            loop {
                if self.idle() {
                    // Confirm: a report just taken off the queue sets `busy`
                    // a moment after its slot frees up.
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    if self.idle() {
                        return;
                    }
                }
                let _ = tokio::time::timeout(Duration::from_millis(20), rx.changed()).await;
            }
        })
        .await;
    }

    /// Stop forwarding (after a bounded flush). Returns whether the task
    /// stopped by itself.
    pub async fn stop(&self, flush: Duration) -> bool {
        self.flush(flush).await;
        self.stop.cancel();
        let task = lock(&self.task).take();
        match task {
            Some(t) => {
                let abort = t.abort_handle();
                if tokio::time::timeout(Duration::from_secs(1), t)
                    .await
                    .is_ok()
                {
                    true
                } else {
                    abort.abort();
                    false
                }
            }
            None => true,
        }
    }
}

async fn forward_loop(
    link: Arc<dyn ControlLink>,
    mut rx: mpsc::Receiver<HostEvent>,
    busy: Arc<AtomicBool>,
    drained: watch::Sender<u64>,
    stop: CancellationToken,
) {
    loop {
        let next = tokio::select! {
            biased;
            () = stop.cancelled() => break,
            e = rx.recv() => e,
        };
        let Some(HostEvent::TurnEnded(report)) = next else {
            break;
        };
        busy.store(true, Ordering::SeqCst);
        let mut backoff = Duration::from_millis(50);
        loop {
            let call = link.call(WorkerRequest::TurnEnded {
                report: report.clone().into(),
            });
            let result = tokio::select! {
                () = stop.cancelled() => break,
                r = call => r,
            };
            match result {
                Ok(_) => break,
                Err(e)
                    if matches!(
                        e.code,
                        WireErrorCode::Unavailable | WireErrorCode::Timeout | WireErrorCode::Closed
                    ) =>
                {
                    tokio::select! {
                        () = stop.cancelled() => break,
                        () = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(2));
                }
                Err(e) => {
                    tracing::warn!(component = "worker_agent", error = %e, "turn report refused");
                    break;
                }
            }
        }
        busy.store(false, Ordering::SeqCst);
        drained.send_modify(|v| *v = v.wrapping_add(1));
    }
}
