//! The error type shared by every port.
//!
//! Ports are implemented by very different backends (SQLite, Postgres, memory,
//! a remote control plane). They all report failures with [`PortError`] so that
//! services can react to the *kind* of failure without knowing the backend:
//!
//! | Kind | Meaning | Typical reaction |
//! |---|---|---|
//! | [`NotFound`](PortError::NotFound) | the referenced record does not exist | 404 |
//! | [`Conflict`](PortError::Conflict) | optimistic-concurrency, fencing, CAS or sequence precondition failed; `expected`/`actual` describe both sides | re-read and retry, or 409 |
//! | [`AlreadyExists`](PortError::AlreadyExists) | create of an existing record | return the existing one or 409 |
//! | [`Constraint`](PortError::Constraint) | a data invariant would be violated (uniqueness, foreign key, durability class) | 400/409 |
//! | [`Unavailable`](PortError::Unavailable) | backend temporarily unusable (I/O, locked, connection) | retry with backoff |
//! | [`Corrupt`](PortError::Corrupt) | stored data cannot be decoded | surface loudly; never mask |
//! | [`Unsupported`](PortError::Unsupported) | the backend does not implement the operation | fall back or fail |
//! | [`Other`](PortError::Other) | anything else | 500 |

use craft_domain::errors::{ConflictError, DomainError};
use thiserror::Error;

/// Result alias for port operations.
pub type PortResult<T> = Result<T, PortError>;

/// Failure of a port operation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PortError {
    /// The referenced record does not exist.
    #[error("{entity} not found: {id}")]
    NotFound {
        /// Entity kind, e.g. `"session"`.
        entity: &'static str,
        /// Identifier that was looked up.
        id: String,
    },
    /// A precondition failed: stale revision, stale fencing token, lost
    /// compare-and-set, unexpected last sequence.
    #[error("{entity} conflict: expected {expected}, found {actual}")]
    Conflict {
        /// Entity kind.
        entity: &'static str,
        /// What the caller expected (revision, sequence, state, ...).
        expected: String,
        /// What is actually stored.
        actual: String,
    },
    /// Create of a record that already exists.
    #[error("{entity} already exists: {id}")]
    AlreadyExists {
        /// Entity kind.
        entity: &'static str,
        /// Identifier of the existing record.
        id: String,
    },
    /// A data constraint would be violated.
    #[error("constraint violated: {0}")]
    Constraint(String),
    /// The backend is temporarily unavailable.
    #[error("backend unavailable: {0}")]
    Unavailable(String),
    /// Stored data is corrupt or cannot be decoded.
    #[error("stored data is corrupt: {0}")]
    Corrupt(String),
    /// The backend does not support the operation.
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// Anything else. Backend-specific detail must not include secrets.
    #[error("{0}")]
    Other(String),
}

/// The kind of a [`PortError`] without its payload, for matching in tests and
/// error mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PortErrorKind {
    /// See [`PortError::NotFound`].
    NotFound,
    /// See [`PortError::Conflict`].
    Conflict,
    /// See [`PortError::AlreadyExists`].
    AlreadyExists,
    /// See [`PortError::Constraint`].
    Constraint,
    /// See [`PortError::Unavailable`].
    Unavailable,
    /// See [`PortError::Corrupt`].
    Corrupt,
    /// See [`PortError::Unsupported`].
    Unsupported,
    /// See [`PortError::Other`].
    Other,
}

impl PortError {
    /// Build a [`PortError::NotFound`].
    pub fn not_found(entity: &'static str, id: impl ToString) -> Self {
        Self::NotFound {
            entity,
            id: id.to_string(),
        }
    }

    /// Build a [`PortError::Conflict`].
    pub fn conflict(entity: &'static str, expected: impl ToString, actual: impl ToString) -> Self {
        Self::Conflict {
            entity,
            expected: expected.to_string(),
            actual: actual.to_string(),
        }
    }

    /// Build a [`PortError::AlreadyExists`].
    pub fn already_exists(entity: &'static str, id: impl ToString) -> Self {
        Self::AlreadyExists {
            entity,
            id: id.to_string(),
        }
    }

    /// The payload-free kind.
    #[must_use]
    pub const fn kind(&self) -> PortErrorKind {
        match self {
            Self::NotFound { .. } => PortErrorKind::NotFound,
            Self::Conflict { .. } => PortErrorKind::Conflict,
            Self::AlreadyExists { .. } => PortErrorKind::AlreadyExists,
            Self::Constraint(_) => PortErrorKind::Constraint,
            Self::Unavailable(_) => PortErrorKind::Unavailable,
            Self::Corrupt(_) => PortErrorKind::Corrupt,
            Self::Unsupported(_) => PortErrorKind::Unsupported,
            Self::Other(_) => PortErrorKind::Other,
        }
    }

    /// Whether retrying the *same* call later may succeed without any other
    /// change (only transient backend unavailability).
    #[must_use]
    pub const fn is_transient(&self) -> bool {
        matches!(self, Self::Unavailable(_))
    }

    /// Whether the caller should re-read state and re-evaluate (lost a race).
    #[must_use]
    pub const fn is_race(&self) -> bool {
        matches!(self, Self::Conflict { .. } | Self::AlreadyExists { .. })
    }
}

impl From<DomainError> for PortError {
    fn from(e: DomainError) -> Self {
        match e {
            DomainError::NotFound { entity, id } => Self::NotFound { entity, id },
            DomainError::Conflict(c) => Self::from(c),
            DomainError::Transition(t) => Self::Conflict {
                entity: t.machine,
                expected: format!("transition to {}", t.to),
                actual: format!("state {}", t.from),
            },
            DomainError::Validation(v) => Self::Constraint(v.to_string()),
            DomainError::Unauthorized(u) => Self::Constraint(u.to_string()),
        }
    }
}

impl From<ConflictError> for PortError {
    fn from(c: ConflictError) -> Self {
        let (expected, actual) = match &c {
            ConflictError::StaleGeneration { presented, current } => (
                format!("generation {current}"),
                format!("presented {presented}"),
            ),
            ConflictError::SequenceMismatch { expected, actual } => {
                (format!("sequence {expected}"), format!("sequence {actual}"))
            }
            other => ("valid state".to_owned(), other.to_string()),
        };
        Self::Conflict {
            entity: "domain",
            expected,
            actual,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_domain::errors::{TransitionError, ValidationError};

    #[test]
    fn kinds_and_predicates() {
        assert_eq!(
            PortError::not_found("session", "x").kind(),
            PortErrorKind::NotFound
        );
        assert!(PortError::conflict("s", 1, 2).is_race());
        assert!(PortError::already_exists("s", "x").is_race());
        assert!(PortError::Unavailable("db".into()).is_transient());
        assert!(!PortError::Corrupt("x".into()).is_transient());
        assert_eq!(
            PortError::Unsupported("x".into()).kind(),
            PortErrorKind::Unsupported
        );
        assert_eq!(PortError::Other("x".into()).kind(), PortErrorKind::Other);
    }

    #[test]
    fn domain_errors_map_onto_kinds() {
        let nf: PortError = DomainError::not_found("session", "ses_1").into();
        assert_eq!(nf.kind(), PortErrorKind::NotFound);
        let v: PortError = DomainError::from(ValidationError::new("f", "m")).into();
        assert_eq!(v.kind(), PortErrorKind::Constraint);
        let t: PortError = DomainError::from(TransitionError {
            machine: "turn_status",
            from: "completed".into(),
            to: "running".into(),
        })
        .into();
        assert_eq!(t.kind(), PortErrorKind::Conflict);
        let c: PortError = DomainError::from(ConflictError::DuplicateVote).into();
        assert_eq!(c.kind(), PortErrorKind::Conflict);
    }

    #[test]
    fn messages_are_readable() {
        assert_eq!(
            PortError::conflict("session", "revision 3", "revision 4").to_string(),
            "session conflict: expected revision 3, found revision 4"
        );
    }
}
