//! Mapping of application-layer failures to protocol errors.
//!
//! | `ServiceError` kind | protocol kind | code | retryable |
//! |---|---|---|---|
//! | `Authentication` | `authentication` | -32001 | no |
//! | `Authorization` | `authorization` | -32002 | no |
//! | `Validation` | `validation` | -32003 | no |
//! | `NotFound` | `not_found` | -32004 | no |
//! | `SessionConflict` | `session_conflict` | -32005 | no |
//! | `IdempotencyConflict` | `idempotency_conflict` | -32006 | no |
//! | `CursorInvalid` | `cursor_invalid` | -32007 | no |
//! | `CursorExpired` | `cursor_expired` | -32008 | no |
//! | `Unsupported` | `unsupported_capability` | -32009 | no |
//! | `RateLimited` | `rate_limited` | -32010 | yes (`retry_after_ms`) |
//! | `Unavailable` | `unavailable` | -32013 | yes (`retry_after_ms`) |
//! | `Internal` | `internal` | -32603 | no |
//!
//! `PortError` and `DomainError` reach this module through
//! `ServiceError::from`, so storage and invariant failures follow the same
//! table. Messages and detail strings are passed through the secret redactor;
//! the *cause* of an internal error (SQL text, file paths, OS errors) is
//! logged server side under an `error_id` and never put on the wire.

use std::sync::OnceLock;

use craft_application::services::{ErrorKind as SvcKind, ServiceError};
use craft_observability::Redactor;
use craft_protocol::error::{ErrorData, ErrorKind};
use craft_protocol::events::{
    CursorExpiredDetails, CursorInvalidDetails, cursor_expired_error, cursor_invalid_error,
};
use craft_protocol::ids::{CorrelationId, SessionId};
use craft_protocol::jsonrpc::RpcError;
use serde_json::{Map, Value, json};

const MAX_MESSAGE_CHARS: usize = 512;

fn redactor() -> &'static Redactor {
    static R: OnceLock<Redactor> = OnceLock::new();
    R.get_or_init(|| Redactor::new().unwrap_or_else(|_| Redactor::disabled()))
}

/// Request-scoped facts used to enrich error details.
#[derive(Debug, Clone, Copy, Default)]
pub struct ErrorContext<'a> {
    /// The session the request addressed, when known (cursor errors need it).
    pub session_id: Option<&'a str>,
    /// The request's correlation id; echoed in `error.data.correlation_id`.
    pub correlation_id: Option<&'a str>,
}

/// Redacts and bounds a human-readable message.
#[must_use]
pub fn sanitize_message(message: &str) -> String {
    let redacted = redactor().redact_str(message);
    let mut out: String = redacted.chars().take(MAX_MESSAGE_CHARS).collect();
    if redacted.chars().count() > MAX_MESSAGE_CHARS {
        out.push('…');
    }
    out
}

fn sanitize_value(value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(sanitize_message(s)),
        other => redactor().redact_value(other),
    }
}

/// Maps a service error to the protocol error.
#[must_use]
pub fn service_error_to_rpc(err: &ServiceError, ctx: ErrorContext<'_>) -> RpcError {
    let rpc = build(err, ctx);
    match ctx.correlation_id.and_then(|c| CorrelationId::new(c).ok()) {
        Some(c) => rpc.with_correlation_id(c),
        None => rpc,
    }
}

fn details_object(err: &ServiceError) -> Map<String, Value> {
    err.details()
        .iter()
        .map(|(k, v)| (k.clone(), sanitize_value(v)))
        .collect()
}

fn build(err: &ServiceError, ctx: ErrorContext<'_>) -> RpcError {
    let message = sanitize_message(err.message());
    let retry_ms = err
        .retry_after()
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let mut details = details_object(err);
    let kind = match err.kind() {
        SvcKind::Authentication => ErrorKind::Authentication,
        SvcKind::Authorization => ErrorKind::Authorization,
        SvcKind::Validation if message.contains("page cursor") => {
            // The repositories report a malformed list cursor as a plain
            // constraint failure; the protocol has a dedicated kind for it.
            return cursor_invalid_error(&CursorInvalidDetails {
                reason: "malformed page cursor".to_owned(),
                head_sequence: None,
            });
        }
        SvcKind::Validation => ErrorKind::Validation,
        SvcKind::NotFound => ErrorKind::NotFound,
        SvcKind::SessionConflict => ErrorKind::SessionConflict,
        SvcKind::IdempotencyConflict => ErrorKind::IdempotencyConflict,
        // The memory change feed (`memory.changes`) answers a cursor it cannot
        // serve with its own details (`feed`, `resync_from`, bounds); they are
        // passed through as they are.
        SvcKind::CursorInvalid | SvcKind::CursorExpired
            if details.get("feed").and_then(Value::as_str) == Some("memory") =>
        {
            if err.kind() == SvcKind::CursorInvalid {
                ErrorKind::CursorInvalid
            } else {
                ErrorKind::CursorExpired
            }
        }
        SvcKind::CursorInvalid => {
            let reason = details
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("cursor is invalid")
                .to_owned();
            let head = details.get("head_sequence").and_then(Value::as_u64);
            return cursor_invalid_error(&CursorInvalidDetails {
                reason,
                head_sequence: head,
            });
        }
        SvcKind::CursorExpired => {
            let num = |k: &str| details.get(k).and_then(Value::as_u64);
            let sid = ctx.session_id.and_then(|s| SessionId::new(s).ok());
            if let (Some(sid), Some(req), Some(earliest), Some(head)) = (
                sid,
                num("requested_after_sequence"),
                num("earliest_available_sequence"),
                num("head_sequence"),
            ) {
                return cursor_expired_error(&CursorExpiredDetails {
                    session_id: sid,
                    requested_after_sequence: req,
                    earliest_available_sequence: earliest,
                    head_sequence: head,
                    snapshot_required: true,
                });
            }
            ErrorKind::CursorExpired
        }
        SvcKind::Unsupported => {
            details.insert("reason".to_owned(), json!(message));
            ErrorKind::UnsupportedCapability
        }
        SvcKind::RateLimited => ErrorKind::RateLimited,
        SvcKind::Unavailable => ErrorKind::Unavailable,
        SvcKind::Internal => {
            return internal_error(err.cause().unwrap_or("unknown"), ctx.correlation_id);
        }
    };
    let mut data = ErrorData::new(kind).with_retryable(err.retryable());
    if let Some(ms) = retry_ms {
        data = data.with_retry_after_ms(ms);
    } else if matches!(kind, ErrorKind::Unavailable | ErrorKind::RateLimited) {
        data = data.with_retry_after_ms(250);
    }
    if !details.is_empty() {
        data = data.with_details(Value::Object(details));
    }
    RpcError::new(kind.default_code(), message).with_error_data(&data)
}

/// An opaque internal error: the cause is logged under a fresh `error_id`
/// (returned in `details.error_id` so support can find the log line) and is
/// never sent to the client.
#[must_use]
pub fn internal_error(cause: &str, correlation_id: Option<&str>) -> RpcError {
    let error_id = uuid::Uuid::new_v4().simple().to_string();
    tracing::error!(
        component = "server",
        error_id = %error_id,
        correlation_id = correlation_id.unwrap_or(""),
        cause = %redactor().redact_str(cause),
        "internal error while handling request"
    );
    RpcError::from_kind(ErrorKind::Internal, "internal error")
        .with_details(json!({ "error_id": error_id }))
}

/// The protocol error for a method that exists in the registry but whose
/// backing service is not available yet.
#[must_use]
pub fn not_implemented(method: &str, reason: &str) -> RpcError {
    RpcError::from_kind(
        ErrorKind::UnsupportedCapability,
        format!("`{method}` is not implemented by this server: {reason}"),
    )
    .with_details(json!({
        "method": method,
        "reason": reason,
        "not_implemented": true,
    }))
}

/// `-32001` authentication failure with a coarse, non-enumerating reason.
#[must_use]
pub fn authentication_error(reason: &str) -> RpcError {
    RpcError::from_kind(ErrorKind::Authentication, "authentication required")
        .with_details(json!({ "reason": reason }))
}

/// `-32002` authorization failure.
#[must_use]
pub fn authorization_error(required: &str) -> RpcError {
    RpcError::from_kind(ErrorKind::Authorization, "not permitted")
        .with_details(json!({ "required_access": required }))
}

/// `-32003` validation failure.
#[must_use]
pub fn validation_error(field: &str, reason: &str) -> RpcError {
    RpcError::from_kind(ErrorKind::Validation, format!("invalid {field}: {reason}"))
        .with_details(json!({ "field": field, "reason": reason }))
}

/// `-32013` unavailable (draining, overloaded).
#[must_use]
pub fn unavailable_error(reason: &str, retry_after_ms: u64) -> RpcError {
    RpcError::from_kind(
        ErrorKind::Unavailable,
        "server is not accepting this request",
    )
    .with_error_data(
        &ErrorData::new(ErrorKind::Unavailable)
            .with_retry_after_ms(retry_after_ms)
            .with_details(json!({ "reason": reason })),
    )
}

/// `-32010` rate limited.
#[must_use]
pub fn rate_limited_error(limit: &str, retry_after_ms: u64) -> RpcError {
    RpcError::from_kind(ErrorKind::RateLimited, "rate limit exceeded").with_error_data(
        &ErrorData::new(ErrorKind::RateLimited)
            .with_retry_after_ms(retry_after_ms)
            .with_details(json!({ "limit": limit })),
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use craft_application::ports::PortError;
    use craft_domain::errors::DomainError;

    use super::*;

    fn map(e: impl Into<ServiceError>) -> RpcError {
        service_error_to_rpc(&e.into(), ErrorContext::default())
    }

    #[test]
    fn table_codes_and_retryability() {
        let cases: Vec<(ServiceError, i64, ErrorKind, bool)> = vec![
            (
                ServiceError::authentication("x"),
                -32001,
                ErrorKind::Authentication,
                false,
            ),
            (
                ServiceError::authorization("op", "owner"),
                -32002,
                ErrorKind::Authorization,
                false,
            ),
            (
                ServiceError::validation("f", "bad"),
                -32003,
                ErrorKind::Validation,
                false,
            ),
            (
                ServiceError::not_found("session", "ses_1"),
                -32004,
                ErrorKind::NotFound,
                false,
            ),
            (
                ServiceError::conflict("busy"),
                -32005,
                ErrorKind::SessionConflict,
                false,
            ),
            (
                ServiceError::idempotency_conflict("k"),
                -32006,
                ErrorKind::IdempotencyConflict,
                false,
            ),
            (
                ServiceError::unsupported("nope"),
                -32009,
                ErrorKind::UnsupportedCapability,
                false,
            ),
            (
                ServiceError::unavailable("later"),
                -32013,
                ErrorKind::Unavailable,
                true,
            ),
        ];
        for (err, code, kind, retryable) in cases {
            let rpc = map(err);
            assert_eq!(rpc.code.as_i64(), code);
            assert_eq!(rpc.kind(), kind);
            assert_eq!(rpc.is_retryable(), retryable, "{kind:?}");
        }
    }

    #[test]
    fn rate_limited_carries_retry_after() {
        let e = ServiceError::new(SvcKind::RateLimited, "slow down")
            .with_retry_after(Duration::from_millis(1500));
        let rpc = map(e);
        assert_eq!(rpc.code.as_i64(), -32010);
        assert_eq!(rpc.error_data().unwrap().retry_after_ms, Some(1500));
    }

    #[test]
    fn internal_errors_never_leak_causes() {
        let rpc = map(PortError::Corrupt(
            "SELECT * FROM sessions WHERE path='/home/alice/.craft/db.sqlite'".into(),
        ));
        assert_eq!(rpc.code.as_i64(), -32603);
        let text = serde_json::to_string(&rpc).unwrap();
        assert!(!text.contains("SELECT"), "{text}");
        assert!(!text.contains("/home/alice"), "{text}");
        assert!(text.contains("error_id"));
    }

    #[test]
    fn storage_unavailable_hides_cause() {
        let rpc = map(PortError::Unavailable("db locked: /var/secret".into()));
        assert_eq!(rpc.kind(), ErrorKind::Unavailable);
        assert!(!serde_json::to_string(&rpc).unwrap().contains("/var/secret"));
    }

    #[test]
    fn domain_errors_map() {
        assert_eq!(
            map(DomainError::not_found("turn", "t")).code.as_i64(),
            -32004
        );
    }

    #[test]
    fn cursor_expired_gets_typed_details_when_session_known() {
        let err = ServiceError::cursor_expired(
            craft_domain::sequence::Sequence::new(5).ok(),
            craft_domain::sequence::Sequence::new(120).ok(),
            craft_domain::sequence::Sequence::new(400).ok(),
        );
        let ctx = ErrorContext {
            session_id: Some("ses_abc"),
            correlation_id: Some("cor-1"),
        };
        let rpc = service_error_to_rpc(&err, ctx);
        assert_eq!(rpc.code.as_i64(), -32008);
        let data = rpc.error_data().unwrap();
        assert_eq!(data.correlation_id.unwrap().as_str(), "cor-1");
        let d: CursorExpiredDetails = serde_json::from_value(data.details.unwrap()).unwrap();
        assert_eq!(d.earliest_available_sequence, 120);
    }

    #[test]
    fn secrets_in_messages_are_redacted() {
        let msg = sanitize_message("failed with Authorization: Bearer abcdefghijklmnop1234567890");
        assert!(!msg.contains("abcdefghijklmnop1234567890"), "{msg}");
    }
}
