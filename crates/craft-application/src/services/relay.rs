//! [`OutboxRelay`]: moves committed events from the transactional outbox to
//! live subscribers.
//!
//! Every appended event is enqueued in the [`OutboxStore`] in the same atomic
//! step as the event (ADR 0011). The relay is the single owned task that
//! drains it:
//!
//! ```text
//! fetch_undelivered(batch)  ->  sink.deliver(events)  ->  mark_delivered(ids)
//!        (commit order)          (hub fan-out)            (only after delivery)
//! ```
//!
//! * **At-least-once.** A row is marked delivered only after the sink
//!   accepted it. A failed delivery records an attempt and is retried after
//!   `retry_backoff`; the hub de-duplicates by `(session, sequence)`.
//! * **Crash-safe.** Undelivered rows survive a restart; a new relay simply
//!   delivers them again.
//! * **Owned lifecycle.** One task in a [`JoinSet`], cancelled through a
//!   [`CancellationToken`]. [`RelayHandle::shutdown`] cancels, lets the
//!   in-flight batch finish, waits up to the deadline, then aborts what is
//!   left. Dropping the handle aborts the task (no leak).
//! * **Wake-ups are an optimisation.** [`RelayHandle::wake`] cuts latency;
//!   correctness never depends on it (the relay also polls).
//!
//! Events of ephemeral-stream types found in the outbox (logs written before
//! ADR 0015, when coalesced delta batches were persisted) are delivered like
//! any durable event: they have sequences and clients rely on gap-free
//! numbering. New stream updates never reach the outbox: producers offer them
//! to the [`EphemeralSink`](crate::ports::EphemeralSink) instead.
//!
//! ```
//! # tokio_test_block_on(async {
//! use craft_application::services::hub::{SubscribeRequest, SubscriptionFrame, SubscriptionHub};
//! use craft_application::services::relay::OutboxRelay;
//! use craft_application::services::testing::Harness; // feature `memory`
//! use craft_domain::events::{EventPayload, payloads::EmptyPayload};
//! use craft_application::ports::AppendOptions;
//!
//! let h = Harness::new().await;
//! let session = h.seed_session("demo").await;
//! let hub = SubscriptionHub::new(h.ctx.clone());
//! let relay = OutboxRelay::start(h.ctx.clone(), hub.clone());
//!
//! // Subscribe from the start: replays `session.created`, then goes live.
//! let mut sub = hub
//!     .subscribe(&h.owner, SubscribeRequest::new(session.id))
//!     .await
//!     .unwrap();
//! let cmd = h.ctx.system_command("doc");
//! let ev = h.ctx.event(&cmd, session.id, EventPayload::TurnQueued(EmptyPayload {})).unwrap();
//! h.ctx.ports.events.append(&session.id, vec![ev], AppendOptions::default()).await.unwrap();
//! relay.wake();
//!
//! let mut seen = Vec::new();
//! while seen.len() < 2 {
//!     if let Some(SubscriptionFrame::Event(e)) = sub.next().await {
//!         seen.push(e.sequence.get());
//!     }
//! }
//! assert_eq!(seen, vec![1, 2]);
//! assert!(relay.shutdown(std::time::Duration::from_secs(1)).await.graceful);
//! # });
//! # fn tokio_test_block_on<F: std::future::Future<Output = ()>>(f: F) {
//! #     tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f);
//! # }
//! ```

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use craft_domain::events::Event;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::context::ServiceContext;
use super::error::{ServiceError, ServiceResult};
use super::hub::SubscriptionHub;
use crate::ports::OutboxStore;

/// A sink refused a batch.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct RelaySinkError(pub String);

/// Where the relay delivers committed events. The [`SubscriptionHub`] is the
/// default sink; tests and external bridges implement it too.
#[async_trait]
pub trait RelaySink: Send + Sync {
    /// Deliver `events` (commit order). Must be idempotent: the relay is
    /// at-least-once.
    async fn deliver(&self, events: &[Event]) -> Result<(), RelaySinkError>;
}

/// Outcome of [`RelayHandle::shutdown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownReport {
    /// The task finished by itself within the deadline.
    pub graceful: bool,
    /// Tasks aborted because the deadline expired (or that panicked).
    pub aborted: usize,
}

struct RelayShared {
    ctx: Arc<ServiceContext>,
    sink: Arc<dyn RelaySink>,
    wake: tokio::sync::Notify,
    cancel: CancellationToken,
    /// Serializes passes so `run_once` and the task never interleave.
    pass: tokio::sync::Mutex<()>,
}

impl RelayShared {
    async fn run_once(&self) -> ServiceResult<usize> {
        let _guard = self.pass.lock().await;
        let outbox: &dyn OutboxStore = self.ctx.ports.outbox.as_ref();
        let rows = outbox
            .fetch_undelivered(self.ctx.limits.relay.batch_size.max(1))
            .await?;
        if rows.is_empty() {
            return Ok(0);
        }
        let events: Vec<Event> = rows.iter().map(|r| r.event.clone()).collect();
        match self.sink.deliver(&events).await {
            Ok(()) => {
                let ids: Vec<_> = rows.iter().map(|r| r.id).collect();
                outbox.mark_delivered(&ids).await?;
                Ok(rows.len())
            }
            Err(e) => {
                for r in &rows {
                    if let Err(pe) = outbox.record_attempt(r.id).await {
                        tracing::warn!(
                            component = "application",
                            operation = "relay.record_attempt",
                            error = %pe,
                            "could not record outbox attempt"
                        );
                    }
                }
                Err(ServiceError::unavailable("event delivery failed").with_cause(e))
            }
        }
    }

    async fn run(self: Arc<Self>) {
        let cfg = self.ctx.limits.relay;
        loop {
            if self.cancel.is_cancelled() {
                break;
            }
            match self.run_once().await {
                Ok(n) if n > 0 => {}
                Ok(_) => {
                    tokio::select! {
                        () = self.cancel.cancelled() => break,
                        () = self.wake.notified() => {}
                        () = tokio::time::sleep(cfg.poll_interval) => {}
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        component = "application",
                        operation = "relay.pass",
                        error = %e,
                        "outbox relay pass failed; retrying"
                    );
                    tokio::select! {
                        () = self.cancel.cancelled() => break,
                        () = tokio::time::sleep(cfg.retry_backoff) => {}
                    }
                }
            }
        }
    }
}

/// Constructor namespace for the relay.
#[derive(Debug, Clone, Copy)]
pub struct OutboxRelay;

impl OutboxRelay {
    /// Start the relay task delivering into `hub`. Must be called inside a
    /// Tokio runtime.
    #[must_use]
    pub fn start(ctx: Arc<ServiceContext>, hub: Arc<SubscriptionHub>) -> RelayHandle {
        Self::start_with_sink(ctx, hub)
    }

    /// Start the relay task delivering into `sink`.
    #[must_use]
    pub fn start_with_sink(ctx: Arc<ServiceContext>, sink: Arc<dyn RelaySink>) -> RelayHandle {
        let handle = Self::manual(ctx, sink);
        let mut tasks = JoinSet::new();
        tasks.spawn(handle.shared.clone().run());
        *lock(&handle.tasks) = Some(tasks);
        handle
    }

    /// A relay **without** a task: the caller drives it with
    /// [`RelayHandle::run_once`] (deterministic tests, single-shot tools).
    #[must_use]
    pub fn manual(ctx: Arc<ServiceContext>, sink: Arc<dyn RelaySink>) -> RelayHandle {
        RelayHandle {
            shared: Arc::new(RelayShared {
                ctx,
                sink,
                wake: tokio::sync::Notify::new(),
                cancel: CancellationToken::new(),
                pass: tokio::sync::Mutex::new(()),
            }),
            tasks: Mutex::new(None),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Owner of a running (or manual) relay.
pub struct RelayHandle {
    shared: Arc<RelayShared>,
    tasks: Mutex<Option<JoinSet<()>>>,
}

impl std::fmt::Debug for RelayHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayHandle")
            .field("running", &self.is_running())
            .finish_non_exhaustive()
    }
}

impl Drop for RelayHandle {
    fn drop(&mut self) {
        // Dropping the JoinSet aborts the task; cancel first for politeness.
        self.shared.cancel.cancel();
    }
}

impl RelayHandle {
    /// Ask the relay to look at the outbox now. Latency optimisation only.
    pub fn wake(&self) {
        self.shared.wake.notify_one();
    }

    /// Whether the relay task is still alive.
    #[must_use]
    pub fn is_running(&self) -> bool {
        lock(&self.tasks).as_ref().is_some_and(|t| !t.is_empty())
    }

    /// One fetch/deliver/mark pass; returns the number of events delivered.
    pub async fn run_once(&self) -> ServiceResult<usize> {
        self.shared.run_once().await
    }

    /// Repeat [`run_once`](Self::run_once) until the outbox is empty.
    pub async fn drain(&self) -> ServiceResult<usize> {
        let mut total = 0;
        loop {
            let n = self.run_once().await?;
            if n == 0 {
                return Ok(total);
            }
            total += n;
        }
    }

    /// Graceful shutdown with the configured deadline.
    pub async fn shutdown_default(&self) -> ShutdownReport {
        self.shutdown(self.shared.ctx.limits.relay.shutdown_deadline)
            .await
    }

    /// Cancel the relay, let the in-flight batch finish, wait up to
    /// `deadline`, then abort whatever is left. Idempotent.
    pub async fn shutdown(&self, deadline: Duration) -> ShutdownReport {
        self.shared.cancel.cancel();
        let Some(mut tasks) = lock(&self.tasks).take() else {
            return ShutdownReport {
                graceful: true,
                aborted: 0,
            };
        };
        let joined = timeout(deadline, async {
            let mut panicked = 0;
            while let Some(r) = tasks.join_next().await {
                if r.is_err() {
                    panicked += 1;
                }
            }
            panicked
        })
        .await;
        match joined {
            Ok(panicked) => ShutdownReport {
                graceful: panicked == 0,
                aborted: panicked,
            },
            Err(_) => {
                let n = tasks.len();
                tasks.abort_all();
                while tasks.join_next().await.is_some() {}
                ShutdownReport {
                    graceful: false,
                    aborted: n,
                }
            }
        }
    }
}
