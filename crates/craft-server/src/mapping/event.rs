//! Event envelope mapping (`craft_domain::events::Event` to
//! [`craft_protocol::events::EventEnvelope`]).
//!
//! The domain's persisted event form (`EventWire`: `event_id`, `event_type`,
//! `schema_version`, `sequence`, `session_id`, `turn_id`, `runtime_id`,
//! `runtime_generation`, `timestamp`/`occurred_at`/`recorded_at`,
//! `execution_id`, `trace_id`, `span_id`, `correlation_id`, `causation_id`,
//! `payload`) is the documented envelope of `docs/api/events.md`, so the
//! mapping goes through that serialized form and validates it against the
//! protocol type. The payload is passed through unchanged: payload schemas are
//! versioned per event type through `schema_version`.

use craft_domain::events::Event;
use craft_protocol::events::EventEnvelope;

use super::common::{HandlerResult, reshape};

/// Maps a committed domain event to its wire envelope.
///
/// # Errors
///
/// An internal error when the stored event does not fit the wire envelope.
pub fn envelope(event: &Event) -> HandlerResult<EventEnvelope> {
    let mut env: EventEnvelope = reshape(event)?;
    // `permission.*` payloads get their documented wire shape.
    super::permission::project_event(event, &mut env.payload)?;
    Ok(env)
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use craft_domain::events::payloads::SessionStatusChangedPayload;
    use craft_domain::events::{EventPayload, NewEvent};
    use craft_domain::ids::{CausationId, CorrelationId, SessionId};
    use craft_domain::sequence::Sequence;
    use craft_domain::state::SessionStatus;

    use super::*;

    #[test]
    fn maps_every_envelope_field() {
        let session = SessionId::new();
        let now = Utc.timestamp_opt(1_700_000_000, 0).single().unwrap();
        let new = NewEvent::new(
            session,
            EventPayload::SessionStatusChanged(SessionStatusChangedPayload {
                from: SessionStatus::Queued,
                to: SessionStatus::Running,
                reason: None,
            }),
            CorrelationId::new(),
            CausationId::new(),
            now,
        )
        .unwrap();
        let event = Event::from_new(new, Sequence::new(7).unwrap());
        let wire = envelope(&event).unwrap();
        assert_eq!(wire.sequence, 7);
        assert_eq!(wire.event_type, "session.status.changed");
        assert_eq!(wire.session_id.as_str(), session.to_string());
        assert_eq!(wire.event_id.as_str(), event.envelope.event_id.to_string());
        assert_eq!(wire.timestamp, now);
        assert_eq!(
            wire.correlation_id.as_str(),
            event.envelope.correlation_id.to_string()
        );
        assert_eq!(wire.payload["to"], "running");
    }
}
