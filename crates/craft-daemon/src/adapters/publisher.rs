//! [`StoreEventPublisher`]: the tool layer's `EventPublisher`.
//!
//! `craft-tools` publishes events outside of a `UnitOfWork` batch through this
//! port, most importantly the live output of long-running tools
//! (`tool.execution.output`). The publisher sorts what it is given by the
//! domain's durability class:
//!
//! | Class | What happens |
//! |---|---|
//! | `Durable` (and unknown types, which the log carries through) | Appended to the event store with the options it was given, so the caller's **fencing token** and idempotency key are enforced by the store in the same transaction. The append also enqueues the events in the outbox; live fan-out belongs to the outbox relay. |
//! | `EphemeralStream` (`tool.execution.output`, `item.delta`, ...) | **Never stored** (the event store rejects them). Handed to the fenced worker gateway's live path, which assigns `stream_seq` and byte offsets per entity and offers them to the subscription hub's `EphemeralSink` (ADR 0015). |
//! | `TelemetryOnly` | Dropped: the event log rejects it by contract. |
//!
//! # Fencing of live output
//!
//! Live output is accepted only with the caller's fencing token
//! (`AppendOptions::fencing`, set by the tool runtime from the invocation's
//! principal). The token is validated by the **same** `StoreGateway` the
//! worker uses, sharing its cached verdict: an update for an entity the
//! gateway already tracks, under a token that passed the full check less than
//! `fence_ttl` ago, costs no store read; anything else runs the full check
//! (lease and runtime). A stale writer is answered with the gateway's typed
//! fenced error and nothing is delivered. Updates without a token, or with no
//! gateway wired, are dropped and counted ([`PublisherStats`]): live output
//! is best effort, and the durable truth (the tool record and
//! `tool.execution.completed`) never depends on it.
//!
//! The publisher never touches the subscription hub directly, so
//! `notify_committed` has nothing to do: committed events reach subscribers
//! through the relay.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use craft_application::ports::{
    AppendOptions, EventPublisher, EventStore, PortResult, WorkerGateway,
};
use craft_domain::events::{Event, EventDurability, NewEvent};
use craft_domain::ids::SessionId;

/// Counters of the publisher's live path (process lifetime, monotonic).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PublisherStats {
    /// Ephemeral updates handed to the gateway's live path.
    pub forwarded: u64,
    /// Ephemeral updates dropped because the caller presented no fencing
    /// token.
    pub unfenced: u64,
    /// Ephemeral updates dropped because no live path is wired.
    pub no_live_path: u64,
    /// Telemetry-only events dropped.
    pub telemetry: u64,
}

#[derive(Debug, Default)]
struct Counters {
    forwarded: AtomicU64,
    unfenced: AtomicU64,
    no_live_path: AtomicU64,
    telemetry: AtomicU64,
}

/// `EventPublisher` over the durable event store and the fenced live path.
#[derive(Clone)]
pub struct StoreEventPublisher {
    events: Arc<dyn EventStore>,
    live: Option<Arc<dyn WorkerGateway>>,
    counters: Arc<Counters>,
}

impl std::fmt::Debug for StoreEventPublisher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreEventPublisher")
            .field("live", &self.live.is_some())
            .finish_non_exhaustive()
    }
}

impl StoreEventPublisher {
    /// Publish durable events through `events`. Without
    /// [`with_live_path`](Self::with_live_path) ephemeral updates are dropped
    /// (and counted).
    #[must_use]
    pub fn new(events: Arc<dyn EventStore>) -> Self {
        Self {
            events,
            live: None,
            counters: Arc::new(Counters::default()),
        }
    }

    /// Deliver ephemeral updates through `gateway` (the worker's
    /// `StoreGateway`, wired with the hub's `EphemeralSink`), which fences
    /// them and assigns their stream positions.
    #[must_use]
    pub fn with_live_path(mut self, gateway: Arc<dyn WorkerGateway>) -> Self {
        self.live = Some(gateway);
        self
    }

    /// Counters of the live path.
    #[must_use]
    pub fn stats(&self) -> PublisherStats {
        let c = &self.counters;
        PublisherStats {
            forwarded: c.forwarded.load(Ordering::Relaxed),
            unfenced: c.unfenced.load(Ordering::Relaxed),
            no_live_path: c.no_live_path.load(Ordering::Relaxed),
            telemetry: c.telemetry.load(Ordering::Relaxed),
        }
    }

    /// Hand `live` to the gateway, fenced by `options.fencing`.
    async fn publish_live(&self, live: Vec<NewEvent>, options: &AppendOptions) -> PortResult<()> {
        if live.is_empty() {
            return Ok(());
        }
        let count = live.len() as u64;
        let Some(gateway) = &self.live else {
            self.counters
                .no_live_path
                .fetch_add(count, Ordering::Relaxed);
            return Ok(());
        };
        let Some(token) = options.fencing else {
            // Who would be streaming into the session cannot be established:
            // refuse to deliver rather than trust an unauthenticated writer.
            self.counters.unfenced.fetch_add(count, Ordering::Relaxed);
            tracing::debug!(
                component = "event_publisher",
                dropped = count,
                "dropping live output published without a fencing token"
            );
            return Ok(());
        };
        // The gateway appends nothing for an ephemeral-only batch: it checks
        // the fence (cached), places and offers each update, and returns no
        // events.
        gateway
            .publish_events(&token, live, AppendOptions::fenced(token))
            .await?;
        self.counters.forwarded.fetch_add(count, Ordering::Relaxed);
        Ok(())
    }
}

/// The durability class `event` is published under. Unknown types are
/// durable: the log carries them through.
fn class(event: &NewEvent) -> EventDurability {
    event
        .known_type()
        .map_or(EventDurability::Durable, |t| t.durability())
}

#[async_trait]
impl EventPublisher for StoreEventPublisher {
    async fn publish(
        &self,
        session: &SessionId,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        let mut durable = Vec::with_capacity(events.len());
        let mut live = Vec::new();
        for e in events {
            match class(&e) {
                EventDurability::Durable => durable.push(e),
                EventDurability::EphemeralStream => live.push(e),
                EventDurability::TelemetryOnly => {
                    self.counters.telemetry.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        // Producers emit an update before the durable events that follow it;
        // keep that order for live watchers.
        self.publish_live(live, &options).await?;
        if durable.is_empty() {
            return Ok(Vec::new());
        }
        self.events.append(session, durable, options).await
    }

    async fn notify_committed(&self, _events: &[Event]) {
        // The outbox relay delivers committed events to live subscribers.
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Mutex;

    use craft_application::memory::MemoryStore;
    use craft_application::ports::{EventFilter, ResumeContext, TurnOutcome};
    use craft_domain::entities::{
        ApprovalRequest, Checkpoint, ExecutionLease, FencingToken, Item, NewApprovalRequest,
        ProcessRecord, ProviderInvocation, ResourceUsage, ToolExecution,
    };
    use craft_domain::events::EventPayload;
    use craft_domain::events::payloads::{
        OutputStream, RuntimeHeartbeatPayload, SessionStatusChangedPayload,
        ToolExecutionOutputPayload,
    };
    use craft_domain::ids::{
        ApprovalId, CausationId, CorrelationId, RuntimeId, ToolExecutionId, TurnId, WorkerId,
    };
    use craft_domain::sequence::Generation;
    use craft_domain::state::{
        ProcessStatus, ProviderInvocationStatus, SessionStatus, ToolExecutionStatus,
    };

    use super::*;

    fn event(session: SessionId, payload: EventPayload) -> NewEvent {
        NewEvent::new(
            session,
            payload,
            CorrelationId::new(),
            CausationId::new(),
            chrono::Utc::now(),
        )
        .unwrap()
    }

    fn output(session: SessionId, chunk: u64) -> NewEvent {
        event(
            session,
            EventPayload::ToolExecutionOutput(ToolExecutionOutputPayload {
                tool_execution_id: ToolExecutionId::new(),
                stream: OutputStream::Stdout,
                chunk_index: chunk,
                text: "line\n".to_owned(),
            }),
        )
    }

    fn status(session: SessionId) -> NewEvent {
        event(
            session,
            EventPayload::SessionStatusChanged(SessionStatusChangedPayload {
                from: SessionStatus::Queued,
                to: SessionStatus::Running,
                reason: None,
            }),
        )
    }

    fn token(session: SessionId) -> FencingToken {
        FencingToken {
            session_id: session,
            runtime_id: RuntimeId::new(),
            generation: Generation::new(1).unwrap(),
            worker_id: WorkerId::new(),
        }
    }

    /// Records what reaches the live path.
    #[derive(Default)]
    struct RecordingGateway {
        published: Mutex<Vec<(FencingToken, Vec<NewEvent>)>>,
    }

    #[async_trait]
    impl WorkerGateway for RecordingGateway {
        async fn heartbeat(
            &self,
            _: &FencingToken,
            _: Option<ResourceUsage>,
            _: Option<String>,
        ) -> PortResult<ExecutionLease> {
            unreachable!("not used by the publisher")
        }
        async fn load_resume_context(&self, _: &FencingToken) -> PortResult<ResumeContext> {
            unreachable!("not used by the publisher")
        }
        async fn publish_events(
            &self,
            token: &FencingToken,
            events: Vec<NewEvent>,
            options: AppendOptions,
        ) -> PortResult<Vec<Event>> {
            assert_eq!(options.fencing, Some(*token));
            self.published.lock().unwrap().push((*token, events));
            Ok(Vec::new())
        }
        async fn put_item(&self, _: &FencingToken, _: Item) -> PortResult<()> {
            unreachable!("not used by the publisher")
        }
        async fn put_provider_invocation(
            &self,
            _: &FencingToken,
            _: ProviderInvocation,
            _: Option<ProviderInvocationStatus>,
        ) -> PortResult<()> {
            unreachable!("not used by the publisher")
        }
        async fn put_tool_execution(
            &self,
            _: &FencingToken,
            _: ToolExecution,
            _: Option<ToolExecutionStatus>,
        ) -> PortResult<()> {
            unreachable!("not used by the publisher")
        }
        async fn put_process(
            &self,
            _: &FencingToken,
            _: ProcessRecord,
            _: Option<ProcessStatus>,
        ) -> PortResult<()> {
            unreachable!("not used by the publisher")
        }
        async fn save_checkpoint(&self, _: &FencingToken, _: Checkpoint) -> PortResult<()> {
            unreachable!("not used by the publisher")
        }
        async fn request_approval(
            &self,
            _: &FencingToken,
            _: NewApprovalRequest,
        ) -> PortResult<ApprovalRequest> {
            unreachable!("not used by the publisher")
        }
        async fn get_approval(
            &self,
            _: &FencingToken,
            _: &ApprovalId,
        ) -> PortResult<ApprovalRequest> {
            unreachable!("not used by the publisher")
        }
        async fn finish_turn(
            &self,
            _: &FencingToken,
            _: &TurnId,
            _: TurnOutcome,
        ) -> PortResult<()> {
            unreachable!("not used by the publisher")
        }
        async fn release(&self, _: &FencingToken) -> PortResult<()> {
            unreachable!("not used by the publisher")
        }
    }

    #[tokio::test]
    async fn live_output_goes_to_the_fenced_live_path_and_never_to_the_store() {
        let store = Arc::new(MemoryStore::new());
        let events: Arc<dyn EventStore> = store.clone();
        let gateway = Arc::new(RecordingGateway::default());
        let publisher =
            StoreEventPublisher::new(events.clone()).with_live_path(gateway.clone() as _);
        let session = SessionId::new();
        let tok = token(session);

        let stored = publisher
            .publish(
                &session,
                vec![output(session, 1), output(session, 2)],
                AppendOptions::fenced(tok),
            )
            .await
            .unwrap();
        assert!(stored.is_empty(), "ephemeral updates are never stored");
        let published = gateway.published.lock().unwrap().clone();
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].0, tok);
        assert_eq!(published[0].1.len(), 2);
        assert_eq!(events.last_sequence(&session).await.unwrap(), None);
        assert_eq!(publisher.stats().forwarded, 2);
    }

    #[tokio::test]
    async fn live_output_without_a_token_or_a_live_path_is_dropped() {
        let store = Arc::new(MemoryStore::new());
        let events: Arc<dyn EventStore> = store.clone();
        let gateway = Arc::new(RecordingGateway::default());
        let session = SessionId::new();

        let fenced = StoreEventPublisher::new(events.clone()).with_live_path(gateway.clone() as _);
        fenced
            .publish(&session, vec![output(session, 1)], AppendOptions::default())
            .await
            .unwrap();
        assert!(gateway.published.lock().unwrap().is_empty());
        assert_eq!(fenced.stats().unfenced, 1);

        let unwired = StoreEventPublisher::new(events.clone());
        unwired
            .publish(
                &session,
                vec![output(session, 1)],
                AppendOptions::fenced(token(session)),
            )
            .await
            .unwrap();
        assert_eq!(unwired.stats().no_live_path, 1);
        assert_eq!(events.last_sequence(&session).await.unwrap(), None);
    }

    #[tokio::test]
    async fn durable_events_are_appended_and_telemetry_is_dropped() {
        let store = Arc::new(MemoryStore::new());
        let events: Arc<dyn EventStore> = store.clone();
        let publisher = StoreEventPublisher::new(events.clone());
        let session = SessionId::new();
        let heartbeat = event(
            session,
            EventPayload::RuntimeHeartbeat(RuntimeHeartbeatPayload {
                worker_id: WorkerId::new(),
                resource_usage: None,
                current_operation: None,
            }),
        );
        let stored = publisher
            .publish(
                &session,
                vec![status(session), heartbeat],
                AppendOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(publisher.stats().telemetry, 1);
        let read = events
            .read_range(&session, None, None, 10, &EventFilter::default())
            .await
            .unwrap();
        assert_eq!(read.len(), 1);
    }
}
