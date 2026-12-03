//! Event construction for control-plane and worker-side writers.

use std::fmt;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use craft_application::ports::{IdGenerator, PortError, PortResult};
use craft_domain::clock::Clock;
use craft_domain::events::{EventPayload, NewEvent};
use craft_domain::ids::{CausationId, CorrelationId, SessionId};

/// Builds stamped [`NewEvent`]s from a clock and an id source.
#[derive(Clone)]
pub struct EventFactory {
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
}

impl fmt::Debug for EventFactory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventFactory").finish_non_exhaustive()
    }
}

impl EventFactory {
    /// New factory.
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>, ids: Arc<dyn IdGenerator>) -> Self {
        Self { clock, ids }
    }

    /// Current time.
    #[must_use]
    pub fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// A fresh correlation id (one per originating operation).
    #[must_use]
    pub fn correlation(&self) -> CorrelationId {
        self.ids.correlation_id()
    }

    /// A fresh causation id.
    #[must_use]
    pub fn causation(&self) -> CausationId {
        self.ids.causation_id()
    }

    /// An event of `session` correlated with `correlation`.
    pub fn event(
        &self,
        correlation: CorrelationId,
        session: SessionId,
        payload: EventPayload,
    ) -> PortResult<NewEvent> {
        let event = NewEvent::new(
            session,
            payload,
            correlation,
            self.ids.causation_id(),
            self.clock.now(),
        )
        .map_err(PortError::from)?;
        Ok(self.ids.stamp(event))
    }
}
