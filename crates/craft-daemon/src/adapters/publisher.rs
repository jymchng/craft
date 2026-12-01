//! [`StoreEventPublisher`]: the tool layer's `EventPublisher`.
//!
//! Long-running tools publish coalesced `tool.execution.output` events
//! outside of a `UnitOfWork` batch. Publication is *persist first*: the events
//! are appended to the event store, which enqueues them in the outbox in the
//! same transaction (fencing and idempotency are applied by the store). Live
//! fan-out belongs to the outbox relay, which polls the outbox; this publisher
//! never touches the subscription hub, so `notify_committed` has nothing to do.

use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::{AppendOptions, EventPublisher, EventStore, PortResult};
use craft_domain::events::{Event, NewEvent};
use craft_domain::ids::SessionId;

/// `EventPublisher` over the durable event store.
#[derive(Clone)]
pub struct StoreEventPublisher {
    events: Arc<dyn EventStore>,
}

impl std::fmt::Debug for StoreEventPublisher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreEventPublisher")
            .finish_non_exhaustive()
    }
}

impl StoreEventPublisher {
    /// Publish through `events`.
    #[must_use]
    pub fn new(events: Arc<dyn EventStore>) -> Self {
        Self { events }
    }
}

#[async_trait]
impl EventPublisher for StoreEventPublisher {
    async fn publish(
        &self,
        session: &SessionId,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        self.events.append(session, events, options).await
    }

    async fn notify_committed(&self, _events: &[Event]) {
        // The outbox relay delivers committed events to live subscribers.
    }
}
