//! [`EventKind`]: the event type as seen on the wire, known or not.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::catalog::EventType;
use crate::errors::ValidationError;

/// An event type name that is not part of this build's catalog.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown event type `{0}`")]
pub struct UnknownEventType(pub String);

/// Maximum length of an event type name.
pub const MAX_EVENT_TYPE_LEN: usize = 128;

/// The `event_type` of an envelope: either a type from this build's catalog or
/// an unknown (future / foreign) name that is carried through unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EventKind {
    /// A type this build understands.
    Known(EventType),
    /// A well-formed but unrecognized type name.
    Unknown(String),
}

impl EventKind {
    /// The dotted wire name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Known(t) => t.as_str(),
            Self::Unknown(s) => s,
        }
    }

    /// The known type, if any.
    #[must_use]
    pub const fn known(&self) -> Option<EventType> {
        match self {
            Self::Known(t) => Some(*t),
            Self::Unknown(_) => None,
        }
    }

    /// Parse any syntactically valid event type name; unrecognized names
    /// become [`EventKind::Unknown`].
    ///
    /// Syntax: 1-128 chars, dot-separated segments of `[a-z][a-z0-9_]*`.
    pub fn parse(s: &str) -> Result<Self, ValidationError> {
        if let Ok(t) = s.parse::<EventType>() {
            return Ok(Self::Known(t));
        }
        let valid = !s.is_empty()
            && s.len() <= MAX_EVENT_TYPE_LEN
            && s.split('.').all(|seg| {
                let mut b = seg.bytes();
                b.next().is_some_and(|c| c.is_ascii_lowercase())
                    && b.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            });
        if valid {
            Ok(Self::Unknown(s.to_owned()))
        } else {
            Err(ValidationError::new(
                "event_type",
                format!("`{s}` is not a valid dotted event type name"),
            ))
        }
    }
}

impl From<EventType> for EventKind {
    fn from(t: EventType) -> Self {
        Self::Known(t)
    }
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EventKind {
    type Err = ValidationError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for EventKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for EventKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = <std::borrow::Cow<'de, str> as Deserialize>::deserialize(deserializer)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_and_unknown() {
        assert_eq!(
            EventKind::parse("turn.started").unwrap(),
            EventKind::Known(EventType::TurnStarted)
        );
        let k = EventKind::parse("workflow.step.finished").unwrap();
        assert_eq!(k, EventKind::Unknown("workflow.step.finished".into()));
        assert_eq!(k.known(), None);
        assert_eq!(k.to_string(), "workflow.step.finished");
    }

    #[test]
    fn syntax_is_enforced() {
        for bad in ["", ".", "a.", ".a", "A.b", "a..b", "a b", "1a", "a-b", "é"] {
            assert!(EventKind::parse(bad).is_err(), "{bad:?}");
        }
        assert!(EventKind::parse(&"a".repeat(MAX_EVENT_TYPE_LEN + 1)).is_err());
        assert!(EventKind::parse("a1_b.c2").is_ok());
    }
}
