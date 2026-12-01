//! Error types.

use craft_domain::errors::{ConflictError, DomainError, UnauthorizedError, ValidationError};
use craft_domain::ids::ApprovalId;

/// Failure reported by an [`ApprovalSink`](crate::ApprovalSink).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SinkError {
    /// A domain rule rejected the operation (authorization, conflict, ...).
    #[error(transparent)]
    Domain(#[from] DomainError),
    /// No such approval.
    #[error("approval {0} not found")]
    NotFound(ApprovalId),
    /// The backing store failed. The broker fails closed.
    #[error("approval backend unavailable: {0}")]
    Backend(String),
}

/// Failure reported by a [`PolicyStore`](crate::PolicyStore).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("policy store unavailable: {0}")]
pub struct StoreError(pub String);

/// Failure reported by an [`AuditSink`](crate::AuditSink).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("audit sink unavailable: {0}")]
pub struct AuditError(pub String);

/// Error returned by the broker.
///
/// Every variant means "the action must not run": the broker fails closed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PermissionError {
    /// The approver may not resolve this approval.
    #[error(transparent)]
    Unauthorized(#[from] UnauthorizedError),
    /// A concurrent or conflicting decision already won, or the approval is
    /// in a state that no longer accepts decisions.
    #[error(transparent)]
    Conflict(#[from] ConflictError),
    /// Invalid input.
    #[error(transparent)]
    Invalid(#[from] ValidationError),
    /// The approval does not exist.
    #[error("approval not found: {0}")]
    NotFound(String),
    /// Any other domain error.
    #[error(transparent)]
    Domain(DomainError),
    /// The approval store failed.
    #[error(transparent)]
    Sink(SinkError),
    /// The policy store failed.
    #[error(transparent)]
    Policy(#[from] StoreError),
    /// The audit trail could not be written for a grant; nothing may run
    /// without an audit record.
    #[error(transparent)]
    Audit(#[from] AuditError),
    /// The waiter was cancelled before the approval resolved. The approval
    /// itself is unchanged and stays pending.
    #[error("wait for approval cancelled")]
    WaitCancelled,
}

impl From<DomainError> for PermissionError {
    fn from(e: DomainError) -> Self {
        match e {
            DomainError::Unauthorized(u) => Self::Unauthorized(u),
            DomainError::Conflict(c) => Self::Conflict(c),
            DomainError::Validation(v) => Self::Invalid(v),
            DomainError::NotFound { id, .. } => Self::NotFound(id),
            other => Self::Domain(other),
        }
    }
}

impl From<SinkError> for PermissionError {
    fn from(e: SinkError) -> Self {
        match e {
            SinkError::Domain(d) => d.into(),
            SinkError::NotFound(id) => Self::NotFound(id.to_string()),
            other @ SinkError::Backend(_) => Self::Sink(other),
        }
    }
}
