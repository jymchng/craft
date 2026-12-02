//! Schema-version upcasting (PRD 04 §4.4).
//!
//! Stored events are immutable. When an event type's payload schema moves from
//! version *n* to *n + 1* in a non-additive way, the producer starts writing
//! *n + 1* and the code registers an [`Upcaster`] that converts a stored *n*
//! payload (JSON) into the *n + 1* shape **on read**. History is never
//! rewritten.
//!
//! Decoding applies upcasters one version at a time until the payload reaches
//! the type's current version ([`UpcasterRegistry::upcast`]). A missing link in
//! the chain is an error, not a guess: the event is *known but unreadable*, which
//! is different from a *future* version (which is carried opaquely).
//!
//! All event types are at schema version 1 today, so [`UpcasterRegistry::builtin`]
//! is empty. The fixtures in `tests/fixtures/historical/` pin that every v1
//! payload written by an earlier build still decodes; when a type is bumped to
//! v2, add its upcaster to `builtin()` **and** keep its v1 fixture.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use thiserror::Error;

use super::catalog::EventType;

/// Why an upcast failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UpcastError {
    /// No upcaster is registered for a version in the chain.
    #[error("no upcaster registered for {event_type} v{from_version} -> next version")]
    Missing {
        /// Event type.
        event_type: EventType,
        /// Version that has no successor registered.
        from_version: u32,
    },
    /// An upcaster for this `(type, version)` is already registered.
    #[error("upcaster for {event_type} v{from_version} is already registered")]
    Duplicate {
        /// Event type.
        event_type: EventType,
        /// Version.
        from_version: u32,
    },
    /// The payload did not have the shape the upcaster expects.
    #[error("cannot upcast {event_type} v{from_version}: {message}")]
    Invalid {
        /// Event type.
        event_type: EventType,
        /// Version being upcast.
        from_version: u32,
        /// What was wrong.
        message: String,
    },
    /// `from` is not below `to`, or is zero.
    #[error("invalid upcast range v{from} -> v{to}")]
    BadRange {
        /// Starting version.
        from: u32,
        /// Target version.
        to: u32,
    },
}

/// Converts the payload of one event type from version `source_version()` to
/// `source_version() + 1`.
pub trait Upcaster: Send + Sync + fmt::Debug {
    /// Event type handled.
    fn event_type(&self) -> EventType;
    /// Version this upcaster reads; it produces `source_version() + 1`.
    fn source_version(&self) -> u32;
    /// Convert the payload JSON. Must be pure and total on valid v-old input.
    fn upcast(&self, payload: serde_json::Value) -> Result<serde_json::Value, UpcastError>;
}

/// An [`Upcaster`] backed by a plain function.
#[derive(Clone, Copy)]
pub struct FnUpcaster {
    event_type: EventType,
    from_version: u32,
    f: fn(serde_json::Value) -> Result<serde_json::Value, String>,
}

impl FnUpcaster {
    /// Create an upcaster from a conversion function. The function reports
    /// problems as a message, which becomes [`UpcastError::Invalid`].
    #[must_use]
    pub const fn new(
        event_type: EventType,
        from_version: u32,
        f: fn(serde_json::Value) -> Result<serde_json::Value, String>,
    ) -> Self {
        Self {
            event_type,
            from_version,
            f,
        }
    }
}

impl fmt::Debug for FnUpcaster {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FnUpcaster")
            .field("event_type", &self.event_type)
            .field("from_version", &self.from_version)
            .finish()
    }
}

impl Upcaster for FnUpcaster {
    fn event_type(&self) -> EventType {
        self.event_type
    }

    fn source_version(&self) -> u32 {
        self.from_version
    }

    fn upcast(&self, payload: serde_json::Value) -> Result<serde_json::Value, UpcastError> {
        (self.f)(payload).map_err(|message| UpcastError::Invalid {
            event_type: self.event_type,
            from_version: self.from_version,
            message,
        })
    }
}

/// Registry of upcasters, keyed by `(event type, from version)`.
#[derive(Debug, Clone, Default)]
pub struct UpcasterRegistry {
    upcasters: HashMap<(EventType, u32), Arc<dyn Upcaster>>,
}

impl UpcasterRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The registry of this build. Empty while every event type is at
    /// schema version 1.
    #[must_use]
    pub fn builtin() -> Self {
        Self::new()
    }

    /// Register an upcaster.
    pub fn register(&mut self, upcaster: Arc<dyn Upcaster>) -> Result<(), UpcastError> {
        let key = (upcaster.event_type(), upcaster.source_version());
        if key.1 == 0 {
            return Err(UpcastError::BadRange { from: 0, to: 1 });
        }
        if self.upcasters.contains_key(&key) {
            return Err(UpcastError::Duplicate {
                event_type: key.0,
                from_version: key.1,
            });
        }
        self.upcasters.insert(key, upcaster);
        Ok(())
    }

    /// Number of registered upcasters.
    #[must_use]
    pub fn len(&self) -> usize {
        self.upcasters.len()
    }

    /// Whether no upcaster is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.upcasters.is_empty()
    }

    /// Whether a complete chain `from -> to` exists for `event_type`.
    #[must_use]
    pub fn has_path(&self, event_type: EventType, from: u32, to: u32) -> bool {
        from >= 1 && from <= to && (from..to).all(|v| self.upcasters.contains_key(&(event_type, v)))
    }

    /// Upcast `payload` of `event_type` from version `from` to version `to`
    /// (one registered step at a time). `from == to` returns the payload
    /// unchanged.
    pub fn upcast(
        &self,
        event_type: EventType,
        from: u32,
        to: u32,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, UpcastError> {
        if from == 0 || from > to {
            return Err(UpcastError::BadRange { from, to });
        }
        let mut value = payload;
        for version in from..to {
            let step = self
                .upcasters
                .get(&(event_type, version))
                .ok_or(UpcastError::Missing {
                    event_type,
                    from_version: version,
                })?;
            value = step.upcast(value)?;
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn add_field(v: Value) -> Result<Value, String> {
        let mut o = match v {
            Value::Object(o) => o,
            other => return Err(format!("expected object, got {other}")),
        };
        o.insert("v2_field".into(), json!(true));
        Ok(Value::Object(o))
    }

    fn rename(v: Value) -> Result<Value, String> {
        let mut o = match v {
            Value::Object(o) => o,
            other => return Err(format!("expected object, got {other}")),
        };
        let old = o.remove("v2_field").ok_or("missing v2_field")?;
        o.insert("renamed".into(), old);
        Ok(Value::Object(o))
    }

    fn registry() -> UpcasterRegistry {
        let mut r = UpcasterRegistry::new();
        r.register(Arc::new(FnUpcaster::new(
            EventType::TurnCompleted,
            1,
            add_field,
        )))
        .unwrap();
        r.register(Arc::new(FnUpcaster::new(
            EventType::TurnCompleted,
            2,
            rename,
        )))
        .unwrap();
        r
    }

    #[test]
    fn chains_through_every_version() {
        let r = registry();
        assert!(r.has_path(EventType::TurnCompleted, 1, 3));
        let out = r
            .upcast(EventType::TurnCompleted, 1, 3, json!({"cost_micro_usd": 5}))
            .unwrap();
        assert_eq!(out, json!({"cost_micro_usd": 5, "renamed": true}));
        // Starting mid-chain only applies the later steps.
        let out = r
            .upcast(EventType::TurnCompleted, 2, 3, json!({"v2_field": 1}))
            .unwrap();
        assert_eq!(out, json!({"renamed": 1}));
        // No-op when already current.
        assert_eq!(
            r.upcast(EventType::TurnCompleted, 3, 3, json!({"a": 1}))
                .unwrap(),
            json!({"a": 1})
        );
    }

    #[test]
    fn missing_links_and_bad_ranges_are_errors() {
        let r = registry();
        assert!(matches!(
            r.upcast(EventType::TurnCompleted, 1, 4, json!({})),
            Err(UpcastError::Missing {
                from_version: 3,
                ..
            })
        ));
        assert!(matches!(
            r.upcast(EventType::TurnFailed, 1, 2, json!({})),
            Err(UpcastError::Missing {
                from_version: 1,
                ..
            })
        ));
        assert!(matches!(
            r.upcast(EventType::TurnCompleted, 0, 2, json!({})),
            Err(UpcastError::BadRange { .. })
        ));
        assert!(matches!(
            r.upcast(EventType::TurnCompleted, 3, 2, json!({})),
            Err(UpcastError::BadRange { .. })
        ));
        assert!(!r.has_path(EventType::TurnCompleted, 1, 4));
    }

    #[test]
    fn upcaster_failures_are_reported_with_context() {
        let r = registry();
        let err = r
            .upcast(EventType::TurnCompleted, 1, 2, json!("not an object"))
            .unwrap_err();
        assert!(matches!(
            err,
            UpcastError::Invalid {
                from_version: 1,
                event_type: EventType::TurnCompleted,
                ..
            }
        ));
        assert!(err.to_string().contains("turn.completed"));
    }

    #[test]
    fn duplicates_and_zero_versions_are_rejected() {
        let mut r = registry();
        assert!(matches!(
            r.register(Arc::new(FnUpcaster::new(
                EventType::TurnCompleted,
                1,
                add_field
            ))),
            Err(UpcastError::Duplicate { .. })
        ));
        assert!(
            r.register(Arc::new(FnUpcaster::new(
                EventType::TurnFailed,
                0,
                add_field
            )))
            .is_err()
        );
        assert_eq!(r.len(), 2);
        assert!(UpcasterRegistry::builtin().is_empty());
    }
}
