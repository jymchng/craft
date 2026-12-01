//! Typed domain error taxonomy.
//!
//! Every fallible domain operation returns [`DomainResult`]. The variants of
//! [`DomainError`] are deliberately coarse so that outer layers (protocol,
//! server) can map them onto transport-level error codes without inspecting
//! messages:
//!
//! | Variant | Meaning | Typical transport mapping |
//! |---|---|---|
//! | [`DomainError::Validation`] | input violates a domain invariant | 400 / invalid params |
//! | [`DomainError::Transition`] | state machine rejected a transition | 409 / conflict |
//! | [`DomainError::Conflict`] | concurrency, fencing or idempotency violation | 409 / conflict |
//! | [`DomainError::NotFound`] | referenced entity does not exist | 404 |
//! | [`DomainError::Unauthorized`] | actor lacks the required access | 403 |

use chrono::{DateTime, Utc};
use thiserror::Error;

use crate::authz::{AccessLevel, Operation};
use crate::sequence::{Generation, Sequence};

/// Result alias used throughout the domain layer.
pub type DomainResult<T> = Result<T, DomainError>;

/// Top-level domain error.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DomainError {
    /// Input violated a domain validation rule.
    #[error(transparent)]
    Validation(#[from] ValidationError),
    /// A state machine rejected a requested transition.
    #[error(transparent)]
    Transition(#[from] TransitionError),
    /// A concurrency, fencing, ordering or idempotency conflict.
    #[error(transparent)]
    Conflict(#[from] ConflictError),
    /// A referenced entity does not exist.
    #[error("{entity} not found: {id}")]
    NotFound {
        /// Entity kind, e.g. `"session"`.
        entity: &'static str,
        /// Identifier that was looked up (string form).
        id: String,
    },
    /// The actor is not allowed to perform the operation.
    #[error(transparent)]
    Unauthorized(#[from] UnauthorizedError),
}

impl DomainError {
    /// Convenience constructor for [`DomainError::NotFound`].
    pub fn not_found(entity: &'static str, id: impl ToString) -> Self {
        Self::NotFound {
            entity,
            id: id.to_string(),
        }
    }

    /// Stable machine-readable category name for this error.
    pub fn category(&self) -> &'static str {
        match self {
            Self::Validation(_) => "validation",
            Self::Transition(_) => "transition",
            Self::Conflict(_) => "conflict",
            Self::NotFound { .. } => "not_found",
            Self::Unauthorized(_) => "unauthorized",
        }
    }
}

/// An input value violated a domain invariant.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid {field}: {message}")]
pub struct ValidationError {
    /// Name of the offending field or value.
    pub field: String,
    /// Human-readable explanation.
    pub message: String,
}

impl ValidationError {
    /// Create a validation error for `field`.
    pub fn new(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            message: message.into(),
        }
    }
}

/// A state machine rejected a transition.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid {machine} transition: {from} -> {to}")]
pub struct TransitionError {
    /// State machine name, e.g. `"session_status"`.
    pub machine: &'static str,
    /// State the machine was in.
    pub from: String,
    /// State that was requested.
    pub to: String,
}

/// A concurrency, fencing, ordering or idempotency violation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ConflictError {
    /// A writer presented an older runtime generation than the current one.
    #[error("stale runtime generation: presented {presented}, current {current}")]
    StaleGeneration {
        /// Generation the writer presented.
        presented: Generation,
        /// Generation currently authoritative.
        current: Generation,
    },
    /// The fencing token did not match the lease.
    #[error("lease fencing mismatch on {field}")]
    LeaseMismatch {
        /// Which component of the fencing token differed.
        field: &'static str,
    },
    /// The execution lease has expired.
    #[error("execution lease expired at {expired_at} (now {now})")]
    LeaseExpired {
        /// Expiry timestamp of the lease.
        expired_at: DateTime<Utc>,
        /// Time of the check.
        now: DateTime<Utc>,
    },
    /// An event sequence number was not the expected next value.
    #[error("sequence out of order: expected {expected}, got {actual}")]
    SequenceMismatch {
        /// Sequence that was expected.
        expected: Sequence,
        /// Sequence that was supplied.
        actual: Sequence,
    },
    /// A streamed delta arrived with a gap.
    #[error("delta gap: expected index {expected}, got {actual}")]
    DeltaGap {
        /// Delta index that was expected.
        expected: u64,
        /// Delta index that was supplied.
        actual: u64,
    },
    /// The entity is already in the requested (idempotent) final state.
    #[error("{entity} already {state}")]
    AlreadyInState {
        /// Entity kind.
        entity: &'static str,
        /// State description.
        state: &'static str,
    },
    /// The operation is not allowed while the entity is in its current state.
    #[error("{entity} is {state}; operation not permitted")]
    InvalidState {
        /// Entity kind.
        entity: &'static str,
        /// Current state description.
        state: String,
    },
    /// An approver attempted to vote twice.
    #[error("duplicate approval vote")]
    DuplicateVote,
    /// A worker has no free capacity.
    #[error("worker at capacity ({max} runtimes)")]
    CapacityExceeded {
        /// Maximum concurrent runtimes.
        max: u32,
    },
    /// Delegation depth or fan-out limit would be exceeded.
    #[error("delegation limit exceeded: {message}")]
    DelegationLimit {
        /// Explanation of which limit was exceeded.
        message: String,
    },
}

/// The actor lacks the access required for an operation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("access level {access:?} may not perform {operation}")]
pub struct UnauthorizedError {
    /// Access level the actor holds.
    pub access: AccessLevel,
    /// Operation that was attempted.
    pub operation: Operation,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_are_stable() {
        assert_eq!(
            DomainError::not_found("session", "x").category(),
            "not_found"
        );
        assert_eq!(
            DomainError::from(ValidationError::new("a", "b")).category(),
            "validation"
        );
        let e = DomainError::from(TransitionError {
            machine: "m",
            from: "a".into(),
            to: "b".into(),
        });
        assert_eq!(e.category(), "transition");
        assert_eq!(e.to_string(), "invalid m transition: a -> b");
    }
}
