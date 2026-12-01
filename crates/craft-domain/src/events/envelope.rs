//! Event envelopes: [`NewEvent`] (before persistence) and [`Event`]
//! (persisted, with its per-session [`Sequence`]).
//!
//! The JSON wire form is flat:
//!
//! ```json
//! {
//!   "event_id": "evt_...", "event_type": "turn.started", "schema_version": 1,
//!   "sequence": 104, "session_id": "ses_...", "turn_id": "trn_...",
//!   "runtime_id": "rtm_...", "runtime_generation": 2,
//!   "timestamp": "2026-12-01T10:00:00Z",
//!   "correlation_id": "cor_...", "causation_id": "cau_...",
//!   "payload": {}
//! }
//! ```
//!
//! Deserialization is deliberately lenient about *unknown fields* (ignored)
//! and *unknown event types / future schema versions* (payload kept as raw
//! JSON in [`EventPayload::Unknown`]) so old readers survive new producers.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::catalog::{CURRENT_SCHEMA_VERSION, EventPayload, EventType};
use super::kind::EventKind;
use crate::errors::{DomainResult, ValidationError};
use crate::ids::{CausationId, CorrelationId, EventId, RuntimeId, SessionId, TurnId};
use crate::sequence::{Generation, Sequence};

/// An event that has not been persisted yet and therefore has no sequence.
///
/// Sequence numbers are assigned by the event store at append time, inside the
/// same transaction that updates the session's last sequence.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEvent {
    /// Stable identity (also the de-duplication key).
    pub event_id: EventId,
    /// Session whose history this event belongs to.
    pub session_id: SessionId,
    /// Turn, when the event relates to one.
    pub turn_id: Option<TurnId>,
    /// Runtime that produced the event.
    pub runtime_id: Option<RuntimeId>,
    /// Generation of that runtime; used to reject stale writers.
    pub runtime_generation: Option<Generation>,
    /// When the event occurred.
    pub timestamp: DateTime<Utc>,
    /// Groups all events caused by one originating request.
    pub correlation_id: CorrelationId,
    /// The command or event that directly caused this one.
    pub causation_id: CausationId,
    /// Schema version of the payload.
    pub schema_version: u32,
    /// Event type.
    pub event_type: EventKind,
    /// Typed payload.
    pub payload: EventPayload,
}

impl NewEvent {
    /// Build an event from a typed payload.
    ///
    /// The type and schema version are derived from the payload so they can
    /// never disagree. [`EventPayload::Unknown`] is rejected: unknown payloads
    /// exist only on the read path.
    pub fn new(
        session_id: SessionId,
        payload: EventPayload,
        correlation_id: CorrelationId,
        causation_id: CausationId,
        timestamp: DateTime<Utc>,
    ) -> DomainResult<Self> {
        let Some(event_type) = payload.event_type() else {
            return Err(ValidationError::new(
                "payload",
                "cannot create a new event from an unknown payload",
            )
            .into());
        };
        Ok(Self {
            event_id: EventId::new(),
            session_id,
            turn_id: None,
            runtime_id: None,
            runtime_generation: None,
            timestamp,
            correlation_id,
            causation_id,
            schema_version: event_type.current_schema_version(),
            event_type: EventKind::Known(event_type),
            payload,
        })
    }

    /// Attach the turn.
    #[must_use]
    pub fn with_turn(mut self, turn_id: TurnId) -> Self {
        self.turn_id = Some(turn_id);
        self
    }

    /// Attach the producing runtime and its generation.
    #[must_use]
    pub fn with_runtime(mut self, runtime_id: RuntimeId, generation: Generation) -> Self {
        self.runtime_id = Some(runtime_id);
        self.runtime_generation = Some(generation);
        self
    }

    /// Check envelope invariants.
    pub fn validate(&self) -> DomainResult<()> {
        if self.schema_version == 0 {
            return Err(ValidationError::new("schema_version", "must be >= 1").into());
        }
        if self.runtime_generation.is_some() && self.runtime_id.is_none() {
            return Err(ValidationError::new("runtime_generation", "requires runtime_id").into());
        }
        if let (EventKind::Known(t), Some(p)) = (&self.event_type, self.payload.event_type())
            && *t != p
        {
            return Err(ValidationError::new(
                "event_type",
                format!("envelope says {t} but payload is {p}"),
            )
            .into());
        }
        Ok(())
    }

    /// The known event type, if any.
    #[must_use]
    pub const fn known_type(&self) -> Option<EventType> {
        self.event_type.known()
    }
}

/// A persisted event.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// Per-session, gapless, monotonic sequence number.
    pub sequence: Sequence,
    /// The envelope as it was appended.
    pub envelope: NewEvent,
}

impl Event {
    /// Assign `sequence` to a new event (done by the event store on append).
    #[must_use]
    pub fn from_new(new: NewEvent, sequence: Sequence) -> Self {
        Self {
            sequence,
            envelope: new,
        }
    }

    /// Stable identity.
    #[must_use]
    pub const fn event_id(&self) -> EventId {
        self.envelope.event_id
    }

    /// Owning session.
    #[must_use]
    pub const fn session_id(&self) -> SessionId {
        self.envelope.session_id
    }

    /// Event type as seen on the wire.
    #[must_use]
    pub const fn event_type(&self) -> &EventKind {
        &self.envelope.event_type
    }

    /// Payload.
    #[must_use]
    pub const fn payload(&self) -> &EventPayload {
        &self.envelope.payload
    }

    /// Whether this build cannot interpret the payload.
    #[must_use]
    pub const fn is_opaque(&self) -> bool {
        matches!(self.envelope.payload, EventPayload::Unknown(_))
    }

    /// Cursor pointing *at* this event (i.e. "seen up to here").
    #[must_use]
    pub const fn cursor(&self) -> super::cursor::EventCursor {
        super::cursor::EventCursor {
            session_id: self.envelope.session_id,
            sequence: self.sequence,
        }
    }
}

/// Wire representation shared by both envelope types.
#[derive(Serialize, Deserialize)]
struct EventWire {
    event_id: EventId,
    event_type: EventKind,
    #[serde(default = "default_schema_version")]
    schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sequence: Option<Sequence>,
    session_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn_id: Option<TurnId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runtime_id: Option<RuntimeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runtime_generation: Option<Generation>,
    timestamp: DateTime<Utc>,
    correlation_id: CorrelationId,
    causation_id: CausationId,
    #[serde(default)]
    payload: serde_json::Value,
}

const fn default_schema_version() -> u32 {
    CURRENT_SCHEMA_VERSION
}

impl NewEvent {
    fn to_wire(&self, sequence: Option<Sequence>) -> Result<EventWire, serde_json::Error> {
        Ok(EventWire {
            event_id: self.event_id,
            event_type: self.event_type.clone(),
            schema_version: self.schema_version,
            sequence,
            session_id: self.session_id,
            turn_id: self.turn_id,
            runtime_id: self.runtime_id,
            runtime_generation: self.runtime_generation,
            timestamp: self.timestamp,
            correlation_id: self.correlation_id,
            causation_id: self.causation_id,
            payload: self.payload.to_value()?,
        })
    }

    fn from_wire(w: EventWire) -> Result<(Self, Option<Sequence>), ValidationError> {
        let payload = match &w.event_type {
            EventKind::Known(t) => EventPayload::decode_typed(*t, w.schema_version, w.payload)?,
            EventKind::Unknown(_) => {
                if w.schema_version == 0 {
                    return Err(ValidationError::new("schema_version", "must be >= 1"));
                }
                EventPayload::Unknown(w.payload)
            }
        };
        Ok((
            Self {
                event_id: w.event_id,
                session_id: w.session_id,
                turn_id: w.turn_id,
                runtime_id: w.runtime_id,
                runtime_generation: w.runtime_generation,
                timestamp: w.timestamp,
                correlation_id: w.correlation_id,
                causation_id: w.causation_id,
                schema_version: w.schema_version,
                event_type: w.event_type,
                payload,
            },
            w.sequence,
        ))
    }
}

impl Serialize for NewEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_wire(None)
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for NewEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = EventWire::deserialize(deserializer)?;
        let (event, _) = Self::from_wire(wire).map_err(serde::de::Error::custom)?;
        Ok(event)
    }
}

impl Serialize for Event {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.envelope
            .to_wire(Some(self.sequence))
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Event {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = EventWire::deserialize(deserializer)?;
        let (envelope, sequence) = NewEvent::from_wire(wire).map_err(serde::de::Error::custom)?;
        let sequence = sequence.ok_or_else(|| serde::de::Error::missing_field("sequence"))?;
        Ok(Self { sequence, envelope })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;
    use crate::events::payloads::*;
    use crate::state::SessionStatus;
    use serde_json::json;

    fn new_event(payload: EventPayload) -> NewEvent {
        NewEvent::new(
            SessionId::new(),
            payload,
            CorrelationId::new(),
            CausationId::new(),
            test_epoch(),
        )
        .unwrap()
    }

    fn status_changed() -> EventPayload {
        EventPayload::SessionStatusChanged(SessionStatusChangedPayload {
            from: SessionStatus::Queued,
            to: SessionStatus::Running,
            reason: None,
        })
    }

    #[test]
    fn new_event_derives_type_and_version() {
        let e = new_event(status_changed());
        assert_eq!(e.known_type(), Some(EventType::SessionStatusChanged));
        assert_eq!(e.schema_version, CURRENT_SCHEMA_VERSION);
        e.validate().unwrap();
    }

    #[test]
    fn unknown_payload_cannot_be_created() {
        let r = NewEvent::new(
            SessionId::new(),
            EventPayload::Unknown(json!({})),
            CorrelationId::new(),
            CausationId::new(),
            test_epoch(),
        );
        assert!(r.is_err());
    }

    #[test]
    fn validation_catches_inconsistencies() {
        let mut e = new_event(status_changed());
        e.runtime_generation = Some(Generation::INITIAL);
        assert!(e.validate().is_err(), "generation without runtime");
        e.runtime_id = Some(RuntimeId::new());
        assert!(e.validate().is_ok());
        e.event_type = EventKind::Known(EventType::TurnQueued);
        assert!(e.validate().is_err(), "type/payload mismatch");
        let mut e = new_event(status_changed());
        e.schema_version = 0;
        assert!(e.validate().is_err());
    }

    #[test]
    fn envelope_json_shape_matches_prd() {
        let e = new_event(status_changed())
            .with_turn(TurnId::new())
            .with_runtime(RuntimeId::new(), Generation::new(2).unwrap());
        let ev = Event::from_new(e, Sequence::new(104).unwrap());
        let v = serde_json::to_value(&ev).unwrap();
        for key in [
            "event_id",
            "event_type",
            "schema_version",
            "sequence",
            "session_id",
            "turn_id",
            "runtime_id",
            "runtime_generation",
            "timestamp",
            "correlation_id",
            "causation_id",
            "payload",
        ] {
            assert!(v.get(key).is_some(), "missing {key}");
        }
        assert_eq!(v["event_type"], "session.status.changed");
        assert_eq!(v["sequence"], 104);
        assert_eq!(v["schema_version"], 1);
        assert_eq!(v["runtime_generation"], 2);
        assert_eq!(v["payload"]["to"], "running");
        assert!(v["event_id"].as_str().unwrap().starts_with("evt_"));
        assert!(v["session_id"].as_str().unwrap().starts_with("ses_"));
    }

    #[test]
    fn new_event_has_no_sequence_on_the_wire() {
        let v = serde_json::to_value(new_event(status_changed())).unwrap();
        assert!(v.get("sequence").is_none());
    }

    #[test]
    fn persisted_event_requires_sequence() {
        let v = serde_json::to_value(new_event(status_changed())).unwrap();
        assert!(serde_json::from_value::<Event>(v.clone()).is_err());
        assert!(serde_json::from_value::<NewEvent>(v).is_ok());
    }

    #[test]
    fn roundtrip_typed_event() {
        let ev = Event::from_new(
            new_event(status_changed()).with_turn(TurnId::new()),
            Sequence::new(7).unwrap(),
        );
        let j = serde_json::to_string(&ev).unwrap();
        let back: Event = serde_json::from_str(&j).unwrap();
        assert_eq!(back, ev);
        assert!(!back.is_opaque());
        assert_eq!(back.cursor().sequence.get(), 7);
    }

    #[test]
    fn unknown_event_type_is_preserved() {
        let session = SessionId::new();
        let raw = json!({
            "event_id": EventId::new(),
            "event_type": "workflow.step.finished",
            "schema_version": 3,
            "sequence": 9,
            "session_id": session,
            "timestamp": "2026-12-01T10:00:00Z",
            "correlation_id": CorrelationId::new(),
            "causation_id": CausationId::new(),
            "payload": {"step": "build", "nested": {"a": [1, 2, 3]}},
            "some_future_envelope_field": true
        });
        let ev: Event = serde_json::from_value(raw.clone()).unwrap();
        assert!(ev.is_opaque());
        assert_eq!(ev.event_type().as_str(), "workflow.step.finished");
        assert_eq!(ev.session_id(), session);
        // Re-serializing preserves the payload byte-for-byte semantically.
        let again = serde_json::to_value(&ev).unwrap();
        assert_eq!(again["payload"], raw["payload"]);
        assert_eq!(again["schema_version"], 3);
        assert_eq!(again["event_type"], "workflow.step.finished");
    }

    #[test]
    fn known_type_with_future_schema_version_is_opaque_not_error() {
        let raw = json!({
            "event_id": EventId::new(),
            "event_type": "turn.completed",
            "schema_version": 2,
            "sequence": 1,
            "session_id": SessionId::new(),
            "timestamp": "2026-12-01T10:00:00Z",
            "correlation_id": CorrelationId::new(),
            "causation_id": CausationId::new(),
            "payload": {"totally": "different shape"}
        });
        let ev: Event = serde_json::from_value(raw).unwrap();
        assert!(ev.is_opaque());
        assert_eq!(ev.event_type().known(), Some(EventType::TurnCompleted));
    }

    #[test]
    fn extra_payload_fields_are_ignored_for_known_types() {
        let raw = json!({
            "event_id": EventId::new(),
            "event_type": "session.status.changed",
            "schema_version": 1,
            "sequence": 1,
            "session_id": SessionId::new(),
            "timestamp": "2026-12-01T10:00:00Z",
            "correlation_id": CorrelationId::new(),
            "causation_id": CausationId::new(),
            "payload": {"from": "queued", "to": "running", "added_later": 42}
        });
        let ev: Event = serde_json::from_value(raw).unwrap();
        assert!(!ev.is_opaque());
        assert!(matches!(
            ev.payload(),
            EventPayload::SessionStatusChanged(p) if p.to == SessionStatus::Running
        ));
    }

    #[test]
    fn malformed_known_payload_is_an_error() {
        let raw = json!({
            "event_id": EventId::new(),
            "event_type": "session.status.changed",
            "schema_version": 1,
            "sequence": 1,
            "session_id": SessionId::new(),
            "timestamp": "2026-12-01T10:00:00Z",
            "correlation_id": CorrelationId::new(),
            "causation_id": CausationId::new(),
            "payload": {"from": "queued"}
        });
        assert!(serde_json::from_value::<Event>(raw).is_err());
    }

    #[test]
    fn schema_version_zero_is_rejected() {
        let raw = json!({
            "event_id": EventId::new(),
            "event_type": "session.status.changed",
            "schema_version": 0,
            "sequence": 1,
            "session_id": SessionId::new(),
            "timestamp": "2026-12-01T10:00:00Z",
            "correlation_id": CorrelationId::new(),
            "causation_id": CausationId::new(),
            "payload": {"from": "queued", "to": "running"}
        });
        assert!(serde_json::from_value::<Event>(raw).is_err());
    }
}
