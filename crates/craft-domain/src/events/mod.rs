//! Versioned event model (PRD §8).
//!
//! * [`EventType`] -- every event name of PRD §8.3, with `as_str`/`FromStr`.
//! * [`EventKind`] -- an event type on the wire: known or forward-compatible
//!   unknown.
//! * [`EventPayload`] -- typed payload per event type, plus
//!   [`EventPayload::Unknown`].
//! * [`NewEvent`] / [`Event`] -- envelope before and after persistence.
//! * [`EventCursor`], [`detect_gap`], [`resolve_cursor`] -- replay primitives.
//!
//! # Schema versioning rules
//!
//! 1. Every envelope carries `schema_version` (>= 1) describing its
//!    **payload** schema for that event type.
//! 2. Within a version only *additive, optional* changes are allowed (new
//!    `Option`/`#[serde(default)]` fields). Readers ignore unknown fields.
//! 3. Any other change (remove/rename a field, change a type or meaning) needs
//!    a new version for that event type. Producers write the newest version
//!    they know; readers decode versions `1..=their_current` and treat newer
//!    versions as opaque ([`EventPayload::Unknown`]) -- never as errors.
//! 4. Unknown event types are likewise carried unchanged; persistence, replay
//!    and forwarding must not drop or rewrite them.
//! 5. Stored events are immutable. A reader that needs an old version
//!    up-converts on read; history is never rewritten.
//! 6. Private model reasoning is **not representable** as a general event
//!    payload: there is no event or payload type for it. Only
//!    `ItemKind::ReasoningSummary` (a safe summary) may travel in `item.*`.

mod catalog;
mod cursor;
mod envelope;
mod execution_payloads;
mod kind;
mod memory_payloads;
mod messaging_payloads;
pub mod payloads;
mod rewind_payloads;
mod upcast;

pub use catalog::{
    CURRENT_SCHEMA_VERSION, EventCategory, EventDurability, EventPayload, EventType,
};
pub use cursor::{CursorResolution, EventCursor, Gap, detect_gap, resolve_cursor};
pub use envelope::{Event, NewEvent};
pub use kind::{EventKind, MAX_EVENT_TYPE_LEN, UnknownEventType};
pub use upcast::{FnUpcaster, UpcastError, Upcaster, UpcasterRegistry};
