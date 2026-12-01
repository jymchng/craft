//! Identifier generation as a port, so tests can make ids deterministic.
//!
//! Domain entities create their own identifiers with `Id::new()` (UUIDv7).
//! Code that builds *envelopes* (events, correlation) goes through an
//! [`IdGenerator`] instead, which lets deterministic tests assert exact
//! envelopes and lets a deployment swap the source of randomness.

use craft_domain::events::NewEvent;
use craft_domain::ids::{CausationId, CorrelationId, EventId};
use craft_domain::trace::{SpanId, TraceId};

/// Source of envelope identifiers.
pub trait IdGenerator: Send + Sync {
    /// A fresh event id.
    fn event_id(&self) -> EventId;
    /// A fresh correlation id (one per originating request).
    fn correlation_id(&self) -> CorrelationId;
    /// A fresh causation id for externally initiated work.
    fn causation_id(&self) -> CausationId;
    /// A fresh W3C trace id.
    fn trace_id(&self) -> TraceId;
    /// A fresh W3C span id.
    fn span_id(&self) -> SpanId;

    /// Replace the event's id with one from this generator.
    fn stamp(&self, mut event: NewEvent) -> NewEvent {
        event.event_id = self.event_id();
        event
    }
}

/// Production generator: UUIDv7 ids and random trace/span ids.
#[derive(Debug, Clone, Copy, Default)]
pub struct RandomIdGenerator;

impl IdGenerator for RandomIdGenerator {
    fn event_id(&self) -> EventId {
        EventId::new()
    }

    fn correlation_id(&self) -> CorrelationId {
        CorrelationId::new()
    }

    fn causation_id(&self) -> CausationId {
        CausationId::new()
    }

    fn trace_id(&self) -> TraceId {
        TraceId::new()
    }

    fn span_id(&self) -> SpanId {
        SpanId::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_ids_are_distinct() {
        let g = RandomIdGenerator;
        assert_ne!(g.event_id(), g.event_id());
        assert_ne!(g.trace_id(), g.trace_id());
        assert_ne!(g.span_id(), g.span_id());
        assert_ne!(g.correlation_id(), g.correlation_id());
    }
}
