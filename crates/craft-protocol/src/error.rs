//! Error taxonomy, numeric codes and structured error data.
//!
//! Every error returned to a client is a JSON-RPC error object
//! ([`crate::jsonrpc::RpcError`]) whose `code` is an [`ErrorCode`] and whose
//! `data` is an [`ErrorData`]. The taxonomy follows PRD §24.1.
//!
//! # Code ranges
//!
//! | Range | Owner |
//! |---|---|
//! | `-32700`, `-32600`..`-32603` | JSON-RPC 2.0 standard errors |
//! | `-32001`..`-32019` | craft request-level errors (auth, validation, conflicts, cursors, rate limits...) |
//! | `-32020`..`-32039` | craft subsystem failures (runtime, provider, tool, execution, database...) |
//! | `-32040`..`-32099` | reserved for future craft codes |
//! | everything else | not used by craft; surfaced as [`ErrorCode::Other`] |
//!
//! Codes are stable: a code is never reassigned. Unknown codes MUST be handled
//! by clients through [`ErrorCode::Other`] and the `kind` in [`ErrorData`].
//!
//! ```
//! use craft_protocol::error::{ErrorCode, ErrorKind};
//!
//! assert_eq!(ErrorCode::CursorExpired.as_i64(), -32008);
//! assert_eq!(ErrorCode::from_i64(-32008), ErrorCode::CursorExpired);
//! assert_eq!(ErrorCode::CursorExpired.kind(), ErrorKind::CursorExpired);
//! ```

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ids::CorrelationId;

/// Machine-readable error category (PRD §24.1), carried in [`ErrorData::kind`].
///
/// Serialized as `snake_case` strings. Unknown strings deserialize to
/// [`ErrorKind::Unknown`] so older clients survive new kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorKind {
    /// Missing, invalid or expired credentials.
    Authentication,
    /// Authenticated but not permitted (insufficient access level, resource not shared).
    Authorization,
    /// Request parameters or state transition inputs are invalid.
    Validation,
    /// The operation conflicts with current session state (active turn, stale revision,
    /// concurrent decision, stale runtime generation).
    SessionConflict,
    /// The agent runtime failed.
    RuntimeFailure,
    /// A model provider failed.
    ProviderFailure,
    /// A tool failed.
    ToolFailure,
    /// An execution backend failed.
    ExecutionFailure,
    /// The persistence layer failed.
    DatabaseFailure,
    /// The peer violated the protocol (malformed JSON, unknown method, bad envelope).
    ProtocolFailure,
    /// Runtime or session recovery failed.
    RecoveryFailure,
    /// Server configuration is invalid or missing.
    ConfigurationFailure,
    /// The addressed resource does not exist (or is not visible to the caller).
    NotFound,
    /// An idempotency key was reused with different parameters.
    IdempotencyConflict,
    /// A cursor or sequence number is malformed or refers to the future.
    CursorInvalid,
    /// A cursor referred to history that has been compacted or retired.
    CursorExpired,
    /// The client lacks, or the server does not offer, a required capability.
    UnsupportedCapability,
    /// No overlap between client and server protocol versions.
    UnsupportedProtocolVersion,
    /// The caller exceeded a rate limit; see `retry_after_ms`.
    RateLimited,
    /// The request was cancelled before completing.
    Cancelled,
    /// The server is temporarily unable to serve the request (starting, draining).
    Unavailable,
    /// Unclassified internal server error.
    Internal,
    /// The requested replay is not permitted: the mode or configuration would
    /// cause side effects that were not explicitly confirmed, the source history
    /// is unavailable, or replay is disabled by policy.
    ReplayNotAllowed,
    /// The caller may access the session but lacks the separate grant needed
    /// for raw or diagnostic payloads (`raw_payload.read`).
    RawPayloadAccessDenied,
    /// An artifact exists in the record but its content cannot be served
    /// (expired by retention, deleted, redacted, or in offline storage).
    ArtifactUnavailable,
    /// A kind this client version does not know about.
    #[serde(other)]
    Unknown,
}

impl ErrorKind {
    /// The stable wire code that carries this kind.
    #[must_use]
    pub const fn default_code(self) -> ErrorCode {
        match self {
            Self::Authentication => ErrorCode::Authentication,
            Self::Authorization => ErrorCode::Authorization,
            Self::Validation => ErrorCode::Validation,
            Self::NotFound => ErrorCode::NotFound,
            Self::SessionConflict => ErrorCode::SessionConflict,
            Self::IdempotencyConflict => ErrorCode::IdempotencyConflict,
            Self::CursorInvalid => ErrorCode::CursorInvalid,
            Self::CursorExpired => ErrorCode::CursorExpired,
            Self::UnsupportedCapability => ErrorCode::UnsupportedCapability,
            Self::RateLimited => ErrorCode::RateLimited,
            Self::UnsupportedProtocolVersion => ErrorCode::UnsupportedProtocolVersion,
            Self::Cancelled => ErrorCode::Cancelled,
            Self::Unavailable => ErrorCode::Unavailable,
            Self::RuntimeFailure => ErrorCode::RuntimeFailure,
            Self::ProviderFailure => ErrorCode::ProviderFailure,
            Self::ToolFailure => ErrorCode::ToolFailure,
            Self::ExecutionFailure => ErrorCode::ExecutionFailure,
            Self::DatabaseFailure => ErrorCode::DatabaseFailure,
            Self::ProtocolFailure => ErrorCode::ProtocolFailure,
            Self::RecoveryFailure => ErrorCode::RecoveryFailure,
            Self::ConfigurationFailure => ErrorCode::ConfigurationFailure,
            Self::ReplayNotAllowed => ErrorCode::ReplayNotAllowed,
            Self::RawPayloadAccessDenied => ErrorCode::RawPayloadAccessDenied,
            Self::ArtifactUnavailable => ErrorCode::ArtifactUnavailable,
            Self::Internal | Self::Unknown => ErrorCode::InternalError,
        }
    }

    /// Whether repeating the *identical* request after a backoff may succeed.
    ///
    /// This is a transport-level hint only. It never implies that a destructive
    /// operation (for example a shell command) is safe to re-run; use
    /// idempotency keys for that (PRD §24.2).
    #[must_use]
    pub const fn default_retryable(self) -> bool {
        matches!(
            self,
            Self::RateLimited | Self::Unavailable | Self::DatabaseFailure | Self::ProviderFailure
        )
    }
}

/// Numeric JSON-RPC error code. See the [module documentation](self) for ranges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorCode {
    /// `-32700`: invalid JSON was received.
    ParseError,
    /// `-32600`: the JSON is not a valid JSON-RPC request object.
    InvalidRequest,
    /// `-32601`: the method does not exist or is not available.
    MethodNotFound,
    /// `-32602`: invalid method parameters.
    InvalidParams,
    /// `-32603`: internal JSON-RPC error.
    InternalError,
    /// `-32001`: authentication required or failed.
    Authentication,
    /// `-32002`: caller is not allowed to perform the operation.
    Authorization,
    /// `-32003`: request validation failed.
    Validation,
    /// `-32004`: resource not found.
    NotFound,
    /// `-32005`: conflict with session state.
    SessionConflict,
    /// `-32006`: idempotency key reused with different parameters.
    IdempotencyConflict,
    /// `-32007`: cursor / sequence invalid.
    CursorInvalid,
    /// `-32008`: cursor / sequence expired (history compacted).
    CursorExpired,
    /// `-32009`: unsupported capability.
    UnsupportedCapability,
    /// `-32010`: rate limited.
    RateLimited,
    /// `-32011`: protocol version negotiation failed.
    UnsupportedProtocolVersion,
    /// `-32012`: request cancelled.
    Cancelled,
    /// `-32013`: server temporarily unavailable.
    Unavailable,
    /// `-32020`: runtime failure.
    RuntimeFailure,
    /// `-32021`: provider failure.
    ProviderFailure,
    /// `-32022`: tool failure.
    ToolFailure,
    /// `-32023`: execution backend failure.
    ExecutionFailure,
    /// `-32024`: database failure.
    DatabaseFailure,
    /// `-32025`: protocol-level failure not covered by a JSON-RPC standard code.
    ProtocolFailure,
    /// `-32026`: recovery failure.
    RecoveryFailure,
    /// `-32027`: configuration failure.
    ConfigurationFailure,
    /// `-32028`: replay not allowed.
    ReplayNotAllowed,
    /// `-32029`: raw payload access denied.
    RawPayloadAccessDenied,
    /// `-32030`: artifact content unavailable.
    ArtifactUnavailable,
    /// A code outside the craft-defined set.
    Other(i64),
}

impl ErrorCode {
    /// All craft-defined codes (standard and application), in numeric order of
    /// definition. Useful for documentation generation and exhaustive tests.
    pub const ALL: [Self; 29] = [
        Self::ParseError,
        Self::InvalidRequest,
        Self::MethodNotFound,
        Self::InvalidParams,
        Self::InternalError,
        Self::Authentication,
        Self::Authorization,
        Self::Validation,
        Self::NotFound,
        Self::SessionConflict,
        Self::IdempotencyConflict,
        Self::CursorInvalid,
        Self::CursorExpired,
        Self::UnsupportedCapability,
        Self::RateLimited,
        Self::UnsupportedProtocolVersion,
        Self::Cancelled,
        Self::Unavailable,
        Self::RuntimeFailure,
        Self::ProviderFailure,
        Self::ToolFailure,
        Self::ExecutionFailure,
        Self::DatabaseFailure,
        Self::ProtocolFailure,
        Self::RecoveryFailure,
        Self::ConfigurationFailure,
        Self::ReplayNotAllowed,
        Self::RawPayloadAccessDenied,
        Self::ArtifactUnavailable,
    ];

    /// Returns the numeric wire value.
    #[must_use]
    pub const fn as_i64(self) -> i64 {
        match self {
            Self::ParseError => -32700,
            Self::InvalidRequest => -32600,
            Self::MethodNotFound => -32601,
            Self::InvalidParams => -32602,
            Self::InternalError => -32603,
            Self::Authentication => -32001,
            Self::Authorization => -32002,
            Self::Validation => -32003,
            Self::NotFound => -32004,
            Self::SessionConflict => -32005,
            Self::IdempotencyConflict => -32006,
            Self::CursorInvalid => -32007,
            Self::CursorExpired => -32008,
            Self::UnsupportedCapability => -32009,
            Self::RateLimited => -32010,
            Self::UnsupportedProtocolVersion => -32011,
            Self::Cancelled => -32012,
            Self::Unavailable => -32013,
            Self::RuntimeFailure => -32020,
            Self::ProviderFailure => -32021,
            Self::ToolFailure => -32022,
            Self::ExecutionFailure => -32023,
            Self::DatabaseFailure => -32024,
            Self::ProtocolFailure => -32025,
            Self::RecoveryFailure => -32026,
            Self::ConfigurationFailure => -32027,
            Self::ReplayNotAllowed => -32028,
            Self::RawPayloadAccessDenied => -32029,
            Self::ArtifactUnavailable => -32030,
            Self::Other(code) => code,
        }
    }

    /// Maps a numeric wire value to a code; unknown values become [`ErrorCode::Other`].
    #[must_use]
    pub const fn from_i64(code: i64) -> Self {
        match code {
            -32700 => Self::ParseError,
            -32600 => Self::InvalidRequest,
            -32601 => Self::MethodNotFound,
            -32602 => Self::InvalidParams,
            -32603 => Self::InternalError,
            -32001 => Self::Authentication,
            -32002 => Self::Authorization,
            -32003 => Self::Validation,
            -32004 => Self::NotFound,
            -32005 => Self::SessionConflict,
            -32006 => Self::IdempotencyConflict,
            -32007 => Self::CursorInvalid,
            -32008 => Self::CursorExpired,
            -32009 => Self::UnsupportedCapability,
            -32010 => Self::RateLimited,
            -32011 => Self::UnsupportedProtocolVersion,
            -32012 => Self::Cancelled,
            -32013 => Self::Unavailable,
            -32020 => Self::RuntimeFailure,
            -32021 => Self::ProviderFailure,
            -32022 => Self::ToolFailure,
            -32023 => Self::ExecutionFailure,
            -32024 => Self::DatabaseFailure,
            -32025 => Self::ProtocolFailure,
            -32026 => Self::RecoveryFailure,
            -32027 => Self::ConfigurationFailure,
            -32028 => Self::ReplayNotAllowed,
            -32029 => Self::RawPayloadAccessDenied,
            -32030 => Self::ArtifactUnavailable,
            other => Self::Other(other),
        }
    }

    /// The taxonomy kind implied by this code.
    #[must_use]
    pub const fn kind(self) -> ErrorKind {
        match self {
            Self::ParseError
            | Self::InvalidRequest
            | Self::MethodNotFound
            | Self::ProtocolFailure => ErrorKind::ProtocolFailure,
            Self::InvalidParams | Self::Validation => ErrorKind::Validation,
            Self::InternalError => ErrorKind::Internal,
            Self::Authentication => ErrorKind::Authentication,
            Self::Authorization => ErrorKind::Authorization,
            Self::NotFound => ErrorKind::NotFound,
            Self::SessionConflict => ErrorKind::SessionConflict,
            Self::IdempotencyConflict => ErrorKind::IdempotencyConflict,
            Self::CursorInvalid => ErrorKind::CursorInvalid,
            Self::CursorExpired => ErrorKind::CursorExpired,
            Self::UnsupportedCapability => ErrorKind::UnsupportedCapability,
            Self::RateLimited => ErrorKind::RateLimited,
            Self::UnsupportedProtocolVersion => ErrorKind::UnsupportedProtocolVersion,
            Self::Cancelled => ErrorKind::Cancelled,
            Self::Unavailable => ErrorKind::Unavailable,
            Self::RuntimeFailure => ErrorKind::RuntimeFailure,
            Self::ProviderFailure => ErrorKind::ProviderFailure,
            Self::ToolFailure => ErrorKind::ToolFailure,
            Self::ExecutionFailure => ErrorKind::ExecutionFailure,
            Self::DatabaseFailure => ErrorKind::DatabaseFailure,
            Self::RecoveryFailure => ErrorKind::RecoveryFailure,
            Self::ConfigurationFailure => ErrorKind::ConfigurationFailure,
            Self::ReplayNotAllowed => ErrorKind::ReplayNotAllowed,
            Self::RawPayloadAccessDenied => ErrorKind::RawPayloadAccessDenied,
            Self::ArtifactUnavailable => ErrorKind::ArtifactUnavailable,
            Self::Other(_) => ErrorKind::Unknown,
        }
    }

    /// Short stable symbolic name, e.g. `cursor_expired`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::ParseError => "parse_error",
            Self::InvalidRequest => "invalid_request",
            Self::MethodNotFound => "method_not_found",
            Self::InvalidParams => "invalid_params",
            Self::InternalError => "internal_error",
            Self::Authentication => "authentication",
            Self::Authorization => "authorization",
            Self::Validation => "validation",
            Self::NotFound => "not_found",
            Self::SessionConflict => "session_conflict",
            Self::IdempotencyConflict => "idempotency_conflict",
            Self::CursorInvalid => "cursor_invalid",
            Self::CursorExpired => "cursor_expired",
            Self::UnsupportedCapability => "unsupported_capability",
            Self::RateLimited => "rate_limited",
            Self::UnsupportedProtocolVersion => "unsupported_protocol_version",
            Self::Cancelled => "cancelled",
            Self::Unavailable => "unavailable",
            Self::RuntimeFailure => "runtime_failure",
            Self::ProviderFailure => "provider_failure",
            Self::ToolFailure => "tool_failure",
            Self::ExecutionFailure => "execution_failure",
            Self::DatabaseFailure => "database_failure",
            Self::ProtocolFailure => "protocol_failure",
            Self::RecoveryFailure => "recovery_failure",
            Self::ConfigurationFailure => "configuration_failure",
            Self::ReplayNotAllowed => "replay_not_allowed",
            Self::RawPayloadAccessDenied => "raw_payload_access_denied",
            Self::ArtifactUnavailable => "artifact_unavailable",
            Self::Other(_) => "other",
        }
    }
}

impl From<i64> for ErrorCode {
    fn from(code: i64) -> Self {
        Self::from_i64(code)
    }
}

impl From<ErrorCode> for i64 {
    fn from(code: ErrorCode) -> Self {
        code.as_i64()
    }
}

impl Serialize for ErrorCode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(self.as_i64())
    }
}

impl<'de> Deserialize<'de> for ErrorCode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        i64::deserialize(deserializer).map(Self::from_i64)
    }
}

/// Structured payload of the JSON-RPC error `data` member.
///
/// ```
/// use craft_protocol::error::{ErrorData, ErrorKind};
///
/// let data = ErrorData::new(ErrorKind::RateLimited).with_retry_after_ms(1500);
/// assert!(data.retryable);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorData {
    /// Taxonomy category.
    pub kind: ErrorKind,
    /// Whether repeating the identical request after a backoff may succeed.
    /// Never implies that a non-idempotent side effect is safe to repeat.
    #[serde(default)]
    pub retryable: bool,
    /// Correlation id of the failed request, for log lookup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<CorrelationId>,
    /// Suggested minimum delay before retrying, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    /// Kind-specific structured details (for example `{"earliest_sequence": 120}`
    /// for [`ErrorKind::CursorExpired`]). Schema per kind is documented in
    /// `docs/api/errors.md`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl ErrorData {
    /// Creates error data for `kind` with the kind's default retryability.
    #[must_use]
    pub fn new(kind: ErrorKind) -> Self {
        Self {
            kind,
            retryable: kind.default_retryable(),
            correlation_id: None,
            retry_after_ms: None,
            details: None,
        }
    }

    /// Overrides the retryable flag.
    #[must_use]
    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    /// Sets the correlation id.
    #[must_use]
    pub fn with_correlation_id(mut self, id: CorrelationId) -> Self {
        self.correlation_id = Some(id);
        self
    }

    /// Sets the suggested retry delay.
    #[must_use]
    pub fn with_retry_after_ms(mut self, ms: u64) -> Self {
        self.retry_after_ms = Some(ms);
        self
    }

    /// Sets kind-specific details.
    #[must_use]
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }
}
