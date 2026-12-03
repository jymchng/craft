//! Live-only delivery of ephemeral stream updates (ADR 0015).
//!
//! Event types whose durability is
//! [`EventDurability::EphemeralStream`](craft_domain::events::EventDurability)
//! (`item.delta`, `tool.execution.output`, `process.output`,
//! `agent.progress`) are **not** part of durable history. A producer offers
//! them to an [`EphemeralSink`]; the sink fans them out to whoever is watching
//! the session right now and forgets them. The durable truth of streamed
//! content is the item row's periodic snapshot and the finalizing event.
//!
//! The contract every sink must satisfy:
//!
//! * **never persists**: nothing offered here reaches the event store, and no
//!   session sequence number is consumed;
//! * **never blocks**: [`EphemeralSink::offer`] is synchronous and bounded; a
//!   slow watcher loses updates (and is told so with `gap`), the producer is
//!   never slowed down;
//! * **never fails the producer**: a rejected update is a producer bug
//!   (wrong durability class), reported as [`EphemeralRejected`]; delivery
//!   problems are not errors.

use std::sync::atomic::{AtomicU64, Ordering};

use craft_domain::events::{EventDurability, EventPayload, EventType, NewEvent};
use craft_domain::ids::{DelegationId, ItemId, ProcessId, SessionId, ToolExecutionId};
use craft_domain::sequence::Sequence;

/// The entity an ephemeral update belongs to: the scope of its `stream_seq`
/// and the unit of coalescing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamKey {
    /// `item.delta` of one item.
    Item(ItemId),
    /// `tool.execution.output` of one tool execution.
    ToolExecution(ToolExecutionId),
    /// `process.output` of one process.
    Process(ProcessId),
    /// `agent.progress` of one delegation.
    Delegation(DelegationId),
}

impl StreamKey {
    /// The stream `payload` belongs to; `None` for payloads that are not
    /// ephemeral stream updates.
    #[must_use]
    pub fn of(payload: &EventPayload) -> Option<Self> {
        match payload {
            EventPayload::ItemDelta(p) => Some(Self::Item(p.item_id)),
            EventPayload::ToolExecutionOutput(p) => Some(Self::ToolExecution(p.tool_execution_id)),
            EventPayload::ProcessOutput(p) => Some(Self::Process(p.process_id)),
            EventPayload::AgentProgress(p) => Some(Self::Delegation(p.delegation_id)),
            _ => None,
        }
    }

    /// The per-entity index the producer put in the payload, when the payload
    /// type has one (`delta_index`, `chunk_index`). `agent.progress` has none.
    #[must_use]
    pub fn producer_index(payload: &EventPayload) -> Option<u64> {
        match payload {
            EventPayload::ItemDelta(p) => Some(p.delta_index),
            EventPayload::ToolExecutionOutput(p) => Some(p.chunk_index),
            EventPayload::ProcessOutput(p) => Some(p.chunk_index),
            _ => None,
        }
    }
}

/// A live-only, unsequenced stream update (a delta or output chunk).
///
/// It has no place in the session's sequence space. `stream_seq` orders it
/// among the updates of its own entity; `anchor` relates it loosely to
/// durable history.
#[derive(Debug, Clone, PartialEq)]
pub struct EphemeralEvent {
    /// Session the update belongs to.
    pub session_id: SessionId,
    /// Durable head the producer had observed when it emitted the update
    /// (a lower bound; `None` when unknown). Never a position.
    pub anchor: Option<Sequence>,
    /// Per-entity counter assigned by the producer: `1, 2, 3, ...` with no
    /// holes. Receivers drop duplicates and detect loss with it.
    pub stream_seq: u64,
    /// Byte offset of this fragment in the entity's accumulated content
    /// (the item's text; the stdout/stderr stream of a tool or process).
    /// `None` when the kind has no accumulated content (`agent.progress`).
    pub offset: Option<u64>,
    /// Set by a sink that dropped earlier updates of this entity for this
    /// receiver: the receiver must refetch the durable snapshot.
    pub gap: bool,
    /// The update. Its type must be [`EventDurability::EphemeralStream`].
    pub event: NewEvent,
}

impl EphemeralEvent {
    /// An update of `event`'s session with the given per-entity sequence
    /// number, no anchor and no offset.
    #[must_use]
    pub fn new(event: NewEvent, stream_seq: u64) -> Self {
        Self {
            session_id: event.session_id,
            anchor: None,
            stream_seq,
            offset: None,
            gap: false,
            event,
        }
    }

    /// Sets the durable head the producer had observed.
    #[must_use]
    pub fn with_anchor(mut self, anchor: Option<Sequence>) -> Self {
        self.anchor = anchor;
        self
    }

    /// Sets the byte offset of the fragment.
    #[must_use]
    pub fn with_offset(mut self, offset: u64) -> Self {
        self.offset = Some(offset);
        self
    }

    /// The stream the update belongs to.
    #[must_use]
    pub fn key(&self) -> Option<StreamKey> {
        StreamKey::of(&self.event.payload)
    }

    /// Checks the invariants a sink relies on.
    ///
    /// # Errors
    ///
    /// [`EphemeralRejected`] naming the violated invariant.
    pub fn validate(&self) -> Result<StreamKey, EphemeralRejected> {
        if self.event.session_id != self.session_id {
            return Err(EphemeralRejected::SessionMismatch);
        }
        match self.event.known_type().map(EventType::durability) {
            Some(EventDurability::EphemeralStream) => {}
            _ => {
                return Err(EphemeralRejected::NotEphemeral {
                    event_type: self.event.event_type.to_string(),
                });
            }
        }
        if self.stream_seq == 0 {
            return Err(EphemeralRejected::Unsequenced);
        }
        self.key().ok_or_else(|| EphemeralRejected::NotEphemeral {
            event_type: self.event.event_type.to_string(),
        })
    }
}

/// Why a sink refused an update. Always a producer bug, never a delivery
/// problem.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EphemeralRejected {
    /// The event type is durable or telemetry-only: durable events go through
    /// the event store, telemetry through the telemetry sink.
    #[error("`{event_type}` is not an ephemeral stream event type")]
    NotEphemeral {
        /// The offending event type.
        event_type: String,
    },
    /// `session_id` and the event's own session differ.
    #[error("the update's session does not match its event")]
    SessionMismatch,
    /// `stream_seq` is 0; producers number updates from 1.
    #[error("stream_seq must start at 1")]
    Unsequenced,
}

/// What became of an offered update.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EphemeralReceipt {
    /// Live receivers the update was queued for (0 when nobody is watching,
    /// which is not an error).
    pub offered_to: usize,
}

/// Where producers offer live-only stream updates.
///
/// Implemented by the [`SubscriptionHub`](crate::services::SubscriptionHub).
/// See the [module documentation](self) for the contract.
pub trait EphemeralSink: Send + Sync {
    /// Offers one update to the live watchers of its session. Synchronous,
    /// bounded, never persists.
    ///
    /// # Errors
    ///
    /// [`EphemeralRejected`] when the update violates the sink's invariants.
    fn offer(&self, update: EphemeralEvent) -> Result<EphemeralReceipt, EphemeralRejected>;
}

/// The sink used when none is wired: every update is dropped and counted.
///
/// A deployment without a hub (a headless batch worker, a unit test) loses
/// nothing durable: stream updates are redundant with the item snapshot and
/// the finalizing event.
#[derive(Debug, Default)]
pub struct DroppingEphemeralSink {
    dropped: AtomicU64,
}

impl DroppingEphemeralSink {
    /// A sink with a zeroed counter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates dropped so far.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

impl EphemeralSink for DroppingEphemeralSink {
    fn offer(&self, update: EphemeralEvent) -> Result<EphemeralReceipt, EphemeralRejected> {
        update.validate()?;
        self.dropped.fetch_add(1, Ordering::Relaxed);
        Ok(EphemeralReceipt::default())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use chrono::Utc;
    use craft_domain::events::payloads::{
        AgentProgressPayload, EmptyPayload, ItemDeltaPayload, RuntimeHeartbeatPayload,
    };
    use craft_domain::ids::{CausationId, CorrelationId};

    use super::*;

    fn event(session: SessionId, payload: EventPayload) -> NewEvent {
        NewEvent::new(
            session,
            payload,
            CorrelationId::new(),
            CausationId::new(),
            Utc::now(),
        )
        .unwrap()
    }

    fn delta(session: SessionId, index: u64) -> NewEvent {
        event(
            session,
            EventPayload::ItemDelta(ItemDeltaPayload {
                item_id: ItemId::new(),
                delta_index: index,
                text: "x".into(),
            }),
        )
    }

    #[test]
    fn keys_and_indices_follow_the_payload() {
        let s = SessionId::new();
        let d = delta(s, 7);
        assert!(matches!(
            StreamKey::of(&d.payload),
            Some(StreamKey::Item(_))
        ));
        assert_eq!(StreamKey::producer_index(&d.payload), Some(7));
        let progress = EventPayload::AgentProgress(AgentProgressPayload {
            delegation_id: DelegationId::new(),
            message: "working".into(),
            percent: None,
            tool_call_count: None,
            last_tool: None,
        });
        assert!(matches!(
            StreamKey::of(&progress),
            Some(StreamKey::Delegation(_))
        ));
        assert_eq!(StreamKey::producer_index(&progress), None);
        assert_eq!(
            StreamKey::of(&EventPayload::TurnStarted(EmptyPayload {})),
            None
        );
    }

    #[test]
    fn validation_rejects_durable_telemetry_foreign_and_unsequenced() {
        let s = SessionId::new();
        assert!(EphemeralEvent::new(delta(s, 1), 1).validate().is_ok());
        assert_eq!(
            EphemeralEvent::new(delta(s, 1), 0).validate(),
            Err(EphemeralRejected::Unsequenced)
        );
        let durable = event(s, EventPayload::TurnStarted(EmptyPayload {}));
        assert!(matches!(
            EphemeralEvent::new(durable, 1).validate(),
            Err(EphemeralRejected::NotEphemeral { .. })
        ));
        let telemetry = event(
            s,
            EventPayload::RuntimeHeartbeat(RuntimeHeartbeatPayload {
                worker_id: craft_domain::ids::WorkerId::new(),
                resource_usage: None,
                current_operation: None,
            }),
        );
        assert!(matches!(
            EphemeralEvent::new(telemetry, 1).validate(),
            Err(EphemeralRejected::NotEphemeral { .. })
        ));
        let mut foreign = EphemeralEvent::new(delta(s, 1), 1);
        foreign.session_id = SessionId::new();
        assert_eq!(foreign.validate(), Err(EphemeralRejected::SessionMismatch));
    }

    #[test]
    fn the_default_sink_counts_what_it_drops() {
        let sink = DroppingEphemeralSink::new();
        let s = SessionId::new();
        let receipt = sink.offer(EphemeralEvent::new(delta(s, 1), 1)).unwrap();
        assert_eq!(receipt.offered_to, 0);
        sink.offer(EphemeralEvent::new(delta(s, 2), 2).with_offset(1))
            .unwrap();
        assert_eq!(sink.dropped(), 2);
        // A producer bug is still reported, and not counted as a drop.
        assert!(sink.offer(EphemeralEvent::new(delta(s, 3), 0)).is_err());
        assert_eq!(sink.dropped(), 2);
    }
}
