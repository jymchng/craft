//! [`ServiceError`]: the one error type every service returns.
//!
//! The kinds mirror the public wire taxonomy (`docs/api/errors.md`) without
//! depending on `craft-protocol`: the server maps [`ErrorKind`] one-to-one onto
//! the protocol's `ErrorKind`. Messages are **sanitized** (no secrets, no
//! backend detail); the underlying cause of an `Internal` error is kept in
//! [`ServiceError::cause`] for logs only and is never part of `Display`.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use craft_domain::errors::DomainError;
use craft_domain::events::{CursorResolution, EventCursor};
use craft_domain::sequence::Sequence;
use serde_json::Value;

use crate::ports::{PortError, is_cursor_expired};

/// Result alias used across the services.
pub type ServiceResult<T> = Result<T, ServiceError>;

/// Stable error taxonomy (mirrors the wire `kind` values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// Missing, invalid, expired or revoked credentials.
    Authentication,
    /// Authenticated, but the access level or grant is insufficient.
    Authorization,
    /// Semantically invalid request.
    Validation,
    /// Resource does not exist or is not visible to the caller.
    NotFound,
    /// Conflicts with current state (active turn, stale revision, lost race,
    /// invalid state transition).
    SessionConflict,
    /// Idempotency key reused with different parameters.
    IdempotencyConflict,
    /// Malformed cursor, or `after_sequence` beyond the session head.
    CursorInvalid,
    /// Requested history was compacted or archived.
    CursorExpired,
    /// The operation or a required capability is not supported.
    Unsupported,
    /// Rate limit exceeded.
    RateLimited,
    /// Backend or runtime temporarily unavailable.
    Unavailable,
    /// Unclassified internal failure.
    Internal,
}

impl ErrorKind {
    /// Stable snake_case name (identical to the protocol's `kind`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Authentication => "authentication",
            Self::Authorization => "authorization",
            Self::Validation => "validation",
            Self::NotFound => "not_found",
            Self::SessionConflict => "session_conflict",
            Self::IdempotencyConflict => "idempotency_conflict",
            Self::CursorInvalid => "cursor_invalid",
            Self::CursorExpired => "cursor_expired",
            Self::Unsupported => "unsupported_capability",
            Self::RateLimited => "rate_limited",
            Self::Unavailable => "unavailable",
            Self::Internal => "internal",
        }
    }

    /// Whether repeating the identical request after a backoff may succeed.
    #[must_use]
    pub const fn default_retryable(self) -> bool {
        matches!(self, Self::RateLimited | Self::Unavailable)
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A service failure: kind, sanitized message, retry hint and structured
/// details.
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceError {
    kind: ErrorKind,
    message: String,
    retryable: bool,
    retry_after: Option<Duration>,
    details: BTreeMap<String, Value>,
    race: bool,
    cause: Option<String>,
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

impl std::error::Error for ServiceError {}

impl ServiceError {
    /// Build an error of `kind` with a sanitized `message`.
    #[must_use]
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            retryable: kind.default_retryable(),
            retry_after: None,
            details: BTreeMap::new(),
            race: false,
            cause: None,
        }
    }

    /// Attach a structured detail (must not contain secrets).
    #[must_use]
    pub fn with_detail(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.details.insert(key.to_owned(), value.into());
        self
    }

    /// Suggest a minimum retry delay (also marks the error retryable).
    #[must_use]
    pub fn with_retry_after(mut self, after: Duration) -> Self {
        self.retry_after = Some(after);
        self.retryable = true;
        self
    }

    /// Record the internal cause (logs only; never shown to clients).
    #[must_use]
    pub fn with_cause(mut self, cause: impl ToString) -> Self {
        self.cause = Some(cause.to_string());
        self
    }

    // ---- constructors -----------------------------------------------------

    /// `authentication`.
    #[must_use]
    pub fn authentication(reason: &str) -> Self {
        Self::new(ErrorKind::Authentication, "authentication required")
            .with_detail("reason", reason)
    }

    /// `authorization`: the caller lacks `required` to perform `operation`.
    #[must_use]
    pub fn authorization(operation: &str, required: &str) -> Self {
        Self::new(
            ErrorKind::Authorization,
            format!("not permitted to perform {operation}"),
        )
        .with_detail("operation", operation)
        .with_detail("required_access", required)
    }

    /// `validation` of `field`.
    #[must_use]
    pub fn validation(field: &str, reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self::new(ErrorKind::Validation, format!("invalid {field}: {reason}"))
            .with_detail("field", field)
            .with_detail("reason", reason)
    }

    /// `not_found` (also used for "not visible to the caller").
    #[must_use]
    pub fn not_found(resource: &str, id: impl ToString) -> Self {
        Self::new(ErrorKind::NotFound, format!("{resource} not found"))
            .with_detail("resource", resource)
            .with_detail("id", id.to_string())
    }

    /// `session_conflict`.
    #[must_use]
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::SessionConflict, message)
    }

    /// `idempotency_conflict`.
    #[must_use]
    pub fn idempotency_conflict(key: &str) -> Self {
        Self::new(
            ErrorKind::IdempotencyConflict,
            "idempotency key was already used with different parameters",
        )
        .with_detail("idempotency_key", key)
    }

    /// `unsupported_capability`.
    #[must_use]
    pub fn unsupported(what: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unsupported, what)
    }

    /// `unavailable` (retryable).
    #[must_use]
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unavailable, message)
    }

    /// `internal`: the message is generic, `cause` is kept for logs.
    #[must_use]
    pub fn internal(cause: impl ToString) -> Self {
        Self::new(ErrorKind::Internal, "internal error").with_cause(cause)
    }

    /// `cursor_invalid`.
    #[must_use]
    pub fn cursor_invalid(reason: &str, head: Option<Sequence>) -> Self {
        let mut e = Self::new(ErrorKind::CursorInvalid, "event cursor is invalid")
            .with_detail("reason", reason);
        if let Some(h) = head {
            e = e.with_detail("head_sequence", h.get());
        }
        e
    }

    /// `cursor_expired`: history before the cursor is no longer available.
    #[must_use]
    pub fn cursor_expired(
        requested_after: Option<Sequence>,
        earliest_available: Option<Sequence>,
        head: Option<Sequence>,
    ) -> Self {
        let mut e = Self::new(
            ErrorKind::CursorExpired,
            "event history before the requested cursor is no longer available; fetch a snapshot and resubscribe",
        )
        .with_detail("snapshot_required", true);
        if let Some(a) = requested_after {
            e = e.with_detail("requested_after_sequence", a.get());
        }
        if let Some(a) = earliest_available {
            e = e.with_detail("earliest_available_sequence", a.get());
        }
        if let Some(h) = head {
            e = e.with_detail("head_sequence", h.get());
        }
        e
    }

    /// Map a [`CursorResolution`] that is not replayable onto its error.
    #[must_use]
    pub fn from_cursor_resolution(
        after: Option<Sequence>,
        resolution: CursorResolution,
        head: Option<Sequence>,
    ) -> Option<Self> {
        match resolution {
            CursorResolution::Replay { .. } | CursorResolution::UpToDate => None,
            CursorResolution::SnapshotRequired { earliest_available } => {
                Some(Self::cursor_expired(after, Some(earliest_available), head))
            }
            CursorResolution::Invalid { head } => Some(Self::cursor_invalid(
                "cursor is ahead of the session head",
                head,
            )),
        }
    }

    // ---- accessors --------------------------------------------------------

    /// The taxonomy kind.
    #[must_use]
    pub const fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Sanitized, human-readable message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Whether repeating the identical request after a backoff may succeed.
    #[must_use]
    pub const fn retryable(&self) -> bool {
        self.retryable
    }

    /// Suggested minimum delay before retrying.
    #[must_use]
    pub const fn retry_after(&self) -> Option<Duration> {
        self.retry_after
    }

    /// Structured, kind-specific details (no secrets).
    #[must_use]
    pub const fn details(&self) -> &BTreeMap<String, Value> {
        &self.details
    }

    /// Internal cause, for logs only.
    #[must_use]
    pub fn cause(&self) -> Option<&str> {
        self.cause.as_deref()
    }

    /// Whether the failure was a lost optimistic-concurrency race (re-read and
    /// decide again).
    #[must_use]
    pub const fn is_race(&self) -> bool {
        self.race
    }

    pub(crate) const fn marked_race(mut self) -> Self {
        self.race = true;
        self
    }
}

impl From<PortError> for ServiceError {
    fn from(e: PortError) -> Self {
        let race = e.is_race();
        let out = match &e {
            PortError::NotFound { entity, id } => Self::not_found(entity, id),
            PortError::Conflict { .. } if is_cursor_expired(&e) => {
                Self::cursor_expired(None, None, None)
            }
            PortError::Conflict {
                entity,
                expected,
                actual,
            } => Self::conflict(format!(
                "{entity} conflict: expected {expected}, found {actual}"
            ))
            .with_detail("entity", *entity),
            PortError::AlreadyExists { entity, id } => {
                Self::conflict(format!("{entity} already exists")).with_detail("id", id.clone())
            }
            PortError::Constraint(m) => Self::new(ErrorKind::Validation, m.clone()),
            PortError::Unavailable(m) => {
                Self::unavailable("storage temporarily unavailable").with_cause(m)
            }
            PortError::Unsupported(m) => Self::unsupported(m.clone()),
            PortError::Corrupt(m) | PortError::Other(m) => Self::internal(m),
        };
        if race { out.marked_race() } else { out }
    }
}

impl From<DomainError> for ServiceError {
    fn from(e: DomainError) -> Self {
        match e {
            DomainError::Validation(v) => Self::validation(&v.field, v.message),
            DomainError::Transition(t) => Self::conflict(t.to_string())
                .with_detail("machine", t.machine)
                .with_detail("from", t.from)
                .with_detail("to", t.to),
            DomainError::Conflict(c) => Self::conflict(c.to_string()),
            DomainError::NotFound { entity, id } => Self::not_found(entity, id),
            DomainError::Unauthorized(u) => {
                Self::authorization(u.operation.as_str(), &format!("{:?}", u.access))
            }
        }
    }
}

impl From<craft_domain::errors::ValidationError> for ServiceError {
    fn from(v: craft_domain::errors::ValidationError) -> Self {
        Self::validation(&v.field, v.message)
    }
}

impl From<EventCursor> for ServiceError {
    fn from(c: EventCursor) -> Self {
        Self::cursor_invalid(&format!("cursor {c} cannot be served"), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_errors_map_to_kinds() {
        let nf: ServiceError = PortError::not_found("session", "x").into();
        assert_eq!(nf.kind(), ErrorKind::NotFound);
        let c: ServiceError = PortError::conflict("session", 1, 2).into();
        assert_eq!(c.kind(), ErrorKind::SessionConflict);
        assert!(c.is_race());
        let u: ServiceError = PortError::Unavailable("db locked: secret".into()).into();
        assert_eq!(u.kind(), ErrorKind::Unavailable);
        assert!(u.retryable());
        assert!(
            !u.to_string().contains("secret"),
            "causes are not displayed"
        );
        let i: ServiceError = PortError::Corrupt("row 7".into()).into();
        assert_eq!(i.kind(), ErrorKind::Internal);
        assert_eq!(i.message(), "internal error");
    }

    #[test]
    fn cursor_expiry_is_recognised() {
        let s = Sequence::new(5).unwrap();
        let e: ServiceError = crate::ports::cursor_expired(None, s).into();
        assert_eq!(e.kind(), ErrorKind::CursorExpired);
        assert!(!e.retryable());
    }

    #[test]
    fn domain_errors_map() {
        let e: ServiceError = DomainError::not_found("turn", "t").into();
        assert_eq!(e.kind(), ErrorKind::NotFound);
        let v: ServiceError = craft_domain::errors::ValidationError::new("title", "blank").into();
        assert_eq!(v.kind(), ErrorKind::Validation);
        assert_eq!(v.details()["field"], "title");
    }
}
