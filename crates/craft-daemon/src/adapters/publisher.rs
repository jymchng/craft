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
//! | `EphemeralStream` (`tool.execution.output`, `item.delta`, ...) | **Never stored.** Dropped for now; see the hook below. Durable truth is the finalizing event (`tool.execution.completed`) and the tool record. |
//! | `TelemetryOnly` | Dropped: the event log rejects it by contract. |
//!
//! The publisher never touches the subscription hub, so `notify_committed` has
//! nothing to do: committed events reach subscribers through the relay.

use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::{AppendOptions, EventPublisher, EventStore, PortResult};
use craft_domain::events::{Event, EventDurability, NewEvent};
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

/// Whether `event` belongs in the durable log.
fn is_durable(event: &NewEvent) -> bool {
    event
        .known_type()
        .is_none_or(|t| t.durability() == EventDurability::Durable)
}

#[async_trait]
impl EventPublisher for StoreEventPublisher {
    async fn publish(
        &self,
        session: &SessionId,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        let (durable, live): (Vec<NewEvent>, Vec<NewEvent>) =
            events.into_iter().partition(is_durable);
        // HOOK(ephemeral-sink): route `live` (ephemeral stream frames) to the
        // subscription hub's `EphemeralSink` once it exists on this branch.
        // Until then they are dropped; they must never reach the event store.
        drop(live);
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
    use craft_domain::events::EventPayload;
    use craft_domain::events::payloads::SessionStatusChangedPayload;
    use craft_domain::ids::{CausationId, CorrelationId};
    use craft_domain::state::SessionStatus;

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

    #[test]
    fn only_durable_event_types_are_stored() {
        let session = SessionId::new();
        let durable = event(
            session,
            EventPayload::SessionStatusChanged(SessionStatusChangedPayload {
                from: SessionStatus::Queued,
                to: SessionStatus::Running,
                reason: None,
            }),
        );
        assert!(is_durable(&durable));
        // The types the tool layer streams are ephemeral, hence never stored.
        assert_eq!(
            craft_domain::events::EventType::ProcessOutput.durability(),
            EventDurability::EphemeralStream
        );
        assert_eq!(
            craft_domain::events::EventType::ToolExecutionOutput.durability(),
            EventDurability::EphemeralStream
        );
        assert_eq!(
            craft_domain::events::EventType::ItemDelta.durability(),
            EventDurability::EphemeralStream
        );
    }
}
