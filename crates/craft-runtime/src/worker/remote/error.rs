//! Typed errors of the worker channel and their mapping onto the port errors
//! both ends speak.
//!
//! The mapping preserves the one distinction the agent loop depends on
//! (`docs/architecture/runtime-supervision.md` §5): a **fenced** refusal stays
//! a `PortError::Conflict` with the fencing entity, so `worker::is_fenced`
//! answers the same on both sides of the wire. Transport failures (timeout,
//! closed channel) become `PortError::Unavailable`, which is transient: a
//! worker never abandons a turn because the channel hiccuped, it self-fences
//! after the lease TTL instead.

use std::fmt;

use craft_application::ports::PortError;
use craft_permissions::{SinkError, StoreError};
use serde::{Deserialize, Serialize};

use super::super::fenced::{FENCED_ENTITY, fenced, is_fenced};

/// Stable error codes of the worker channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireErrorCode {
    /// `PortError::NotFound`.
    NotFound,
    /// `PortError::Conflict` that is *not* a fencing refusal.
    Conflict,
    /// The writer is fenced out (stale token, wrong worker, foreign session).
    Fenced,
    /// `PortError::AlreadyExists`.
    AlreadyExists,
    /// `PortError::Constraint`.
    Constraint,
    /// `PortError::Unavailable` (transient).
    Unavailable,
    /// `PortError::Corrupt`.
    Corrupt,
    /// `PortError::Unsupported`, or a call the peer does not allow.
    Unsupported,
    /// Anything else.
    Other,
    /// No common protocol version.
    VersionMismatch,
    /// The connection could not be authenticated.
    Unauthenticated,
    /// The request was malformed or not allowed in this state.
    BadRequest,
    /// The call did not complete in time.
    Timeout,
    /// The channel closed before the call completed.
    Closed,
}

/// An error as it travels on the wire. Messages never contain secrets: they
/// are built from port errors, whose contract already forbids them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireError {
    /// What kind of failure.
    pub code: WireErrorCode,
    /// Entity of a `NotFound` / `Conflict` / `AlreadyExists`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity: Option<String>,
    /// Human-readable detail (bounded).
    pub message: String,
    /// `expected` side of a conflict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    /// `actual` side of a conflict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
}

/// Longest message kept from a peer.
const MAX_MESSAGE: usize = 512;

fn bounded(text: &str) -> String {
    text.chars().take(MAX_MESSAGE).collect()
}

impl WireError {
    /// An error with only a code and a message.
    pub fn new(code: WireErrorCode, message: impl fmt::Display) -> Self {
        Self {
            code,
            entity: None,
            message: bounded(&message.to_string()),
            expected: None,
            actual: None,
        }
    }

    /// Malformed or disallowed request.
    pub fn bad_request(message: impl fmt::Display) -> Self {
        Self::new(WireErrorCode::BadRequest, message)
    }

    /// The channel closed.
    #[must_use]
    pub fn closed() -> Self {
        Self::new(WireErrorCode::Closed, "worker channel closed")
    }

    /// The call timed out.
    #[must_use]
    pub fn timeout() -> Self {
        Self::new(WireErrorCode::Timeout, "worker channel call timed out")
    }

    /// The caller is not allowed to touch what it named: mapped onto the
    /// fenced error on the other side, so the runner stops.
    pub fn fenced(reason: impl fmt::Display) -> Self {
        Self::from(fenced(reason))
    }

    /// Convert into the port error the receiving side reports.
    #[must_use]
    pub fn into_port(self) -> PortError {
        let entity = static_entity(self.entity.as_deref());
        match self.code {
            WireErrorCode::NotFound => PortError::NotFound {
                entity,
                id: self.message,
            },
            WireErrorCode::Fenced => fenced(self.actual.unwrap_or(self.message)),
            WireErrorCode::Conflict => PortError::Conflict {
                entity,
                expected: self.expected.unwrap_or_default(),
                actual: self.actual.unwrap_or(self.message),
            },
            WireErrorCode::AlreadyExists => PortError::AlreadyExists {
                entity,
                id: self.message,
            },
            WireErrorCode::Constraint => PortError::Constraint(self.message),
            WireErrorCode::Unavailable | WireErrorCode::Timeout | WireErrorCode::Closed => {
                PortError::Unavailable(self.message)
            }
            WireErrorCode::Corrupt => PortError::Corrupt(self.message),
            WireErrorCode::Unsupported => PortError::Unsupported(self.message),
            WireErrorCode::Other
            | WireErrorCode::VersionMismatch
            | WireErrorCode::Unauthenticated
            | WireErrorCode::BadRequest => PortError::Other(self.message),
        }
    }

    /// As an approval-sink error. Domain refusals cannot be rebuilt
    /// faithfully on this side; they become `Backend`, which the broker treats
    /// as "fail closed".
    #[must_use]
    pub fn into_sink(self) -> SinkError {
        SinkError::Backend(self.message)
    }

    /// As a policy-store error.
    #[must_use]
    pub fn into_store(self) -> StoreError {
        StoreError(self.message)
    }
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for WireError {}

impl From<PortError> for WireError {
    fn from(e: PortError) -> Self {
        if is_fenced(&e) {
            let PortError::Conflict {
                expected, actual, ..
            } = e
            else {
                return Self::new(WireErrorCode::Fenced, "fenced");
            };
            return Self {
                code: WireErrorCode::Fenced,
                entity: Some(FENCED_ENTITY.to_owned()),
                message: bounded(&actual),
                expected: Some(bounded(&expected)),
                actual: Some(bounded(&actual)),
            };
        }
        match e {
            PortError::NotFound { entity, id } => Self {
                code: WireErrorCode::NotFound,
                entity: Some(entity.to_owned()),
                message: bounded(&id),
                expected: None,
                actual: None,
            },
            PortError::Conflict {
                entity,
                expected,
                actual,
            } => Self {
                code: WireErrorCode::Conflict,
                entity: Some(entity.to_owned()),
                message: bounded(&actual),
                expected: Some(bounded(&expected)),
                actual: Some(bounded(&actual)),
            },
            PortError::AlreadyExists { entity, id } => Self {
                code: WireErrorCode::AlreadyExists,
                entity: Some(entity.to_owned()),
                message: bounded(&id),
                expected: None,
                actual: None,
            },
            PortError::Constraint(m) => Self::new(WireErrorCode::Constraint, m),
            PortError::Unavailable(m) => Self::new(WireErrorCode::Unavailable, m),
            PortError::Corrupt(m) => Self::new(WireErrorCode::Corrupt, m),
            PortError::Unsupported(m) => Self::new(WireErrorCode::Unsupported, m),
            PortError::Other(m) => Self::new(WireErrorCode::Other, m),
        }
    }
}

impl From<SinkError> for WireError {
    fn from(e: SinkError) -> Self {
        match e {
            SinkError::NotFound(id) => Self {
                code: WireErrorCode::NotFound,
                entity: Some("approval".to_owned()),
                message: id.to_string(),
                expected: None,
                actual: None,
            },
            other => Self::new(WireErrorCode::Other, other),
        }
    }
}

impl From<StoreError> for WireError {
    fn from(e: StoreError) -> Self {
        Self::new(WireErrorCode::Unavailable, e.0)
    }
}

/// Port errors carry `&'static str` entity names. A name from the wire is
/// mapped onto the fixed set craft uses; anything else becomes `"remote"`
/// (never leaked: hostile input must not grow memory).
fn static_entity(name: Option<&str>) -> &'static str {
    const KNOWN: &[&str] = &[
        "session",
        "turn",
        "item",
        "attachment",
        "execution",
        "runtime",
        "project",
        "config",
        "approval",
        "worker",
        "client",
        "workspace",
        "tool_execution",
        "provider_invocation",
        "delegation",
        "replay",
        "process",
        "event_log",
        "snapshot",
        "idempotency_key",
        "checkpoint",
        "user",
        "record",
        "policy",
        "organization",
        "execution_lease",
        "artifact_blob",
        "event",
        "lease",
        FENCED_ENTITY,
    ];
    name.and_then(|n| KNOWN.iter().copied().find(|k| *k == n))
        .unwrap_or("remote")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fenced_survives_the_wire() {
        let e = fenced("stale generation 1 (current 2)");
        let wire = WireError::from(e);
        assert_eq!(wire.code, WireErrorCode::Fenced);
        let json = serde_json::to_string(&wire).unwrap_or_default();
        let back: WireError = serde_json::from_str(&json).unwrap_or_else(|_| WireError::closed());
        assert!(is_fenced(&back.into_port()));
    }

    #[test]
    fn kinds_round_trip() {
        for e in [
            PortError::not_found("session", "ses_x"),
            PortError::conflict("session", 1, 2),
            PortError::already_exists("item", "itm_x"),
            PortError::Constraint("c".into()),
            PortError::Unavailable("u".into()),
            PortError::Corrupt("x".into()),
            PortError::Unsupported("s".into()),
            PortError::Other("o".into()),
        ] {
            let kind = e.kind();
            let back = WireError::from(e).into_port();
            assert_eq!(back.kind(), kind);
            assert!(!is_fenced(&back));
        }
        assert!(matches!(
            WireError::timeout().into_port(),
            PortError::Unavailable(_)
        ));
        assert!(matches!(
            WireError::closed().into_port(),
            PortError::Unavailable(_)
        ));
    }

    #[test]
    fn unknown_entities_do_not_leak() {
        let wire = WireError {
            code: WireErrorCode::NotFound,
            entity: Some("x".repeat(10_000)),
            message: "m".into(),
            expected: None,
            actual: None,
        };
        assert!(matches!(
            wire.into_port(),
            PortError::NotFound {
                entity: "remote",
                ..
            }
        ));
    }
}
