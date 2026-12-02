//! `ServiceError`: the public error taxonomy every service returns.
//!
//! Checks the wire names of every kind, the retry semantics, that internal
//! causes never reach `Display`, and the mapping of every `PortError` and
//! `DomainError` variant (the server maps these one-to-one onto protocol
//! errors, so a wrong mapping is a client-visible bug).

use std::collections::BTreeSet;
use std::time::Duration;

use craft_application::ports::PortError;
use craft_application::services::{ErrorKind, ServiceError};
use craft_domain::Sequence;
use craft_domain::authz::{AccessLevel, Operation};
use craft_domain::errors::{DomainError, UnauthorizedError, ValidationError};
use craft_domain::events::EventCursor;
use craft_domain::ids::SessionId;
use craft_domain::state::SessionStatus;

const ALL_KINDS: [ErrorKind; 12] = [
    ErrorKind::Authentication,
    ErrorKind::Authorization,
    ErrorKind::Validation,
    ErrorKind::NotFound,
    ErrorKind::SessionConflict,
    ErrorKind::IdempotencyConflict,
    ErrorKind::CursorInvalid,
    ErrorKind::CursorExpired,
    ErrorKind::Unsupported,
    ErrorKind::RateLimited,
    ErrorKind::Unavailable,
    ErrorKind::Internal,
];

#[test]
fn kind_wire_names_are_distinct_and_match_the_protocol_taxonomy() {
    let names: BTreeSet<&str> = ALL_KINDS.iter().map(|k| k.as_str()).collect();
    assert_eq!(names.len(), ALL_KINDS.len(), "wire names must be distinct");
    for kind in ALL_KINDS {
        assert_eq!(kind.to_string(), kind.as_str());
        // Wire names are snake_case.
        assert!(
            kind.as_str()
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'_'),
            "{kind}"
        );
    }
    // The capability kind keeps the protocol's spelling.
    assert_eq!(ErrorKind::Unsupported.as_str(), "unsupported_capability");
    // Only transient kinds are retryable by default.
    let retryable: Vec<ErrorKind> = ALL_KINDS
        .into_iter()
        .filter(|k| k.default_retryable())
        .collect();
    assert_eq!(
        retryable,
        vec![ErrorKind::RateLimited, ErrorKind::Unavailable]
    );
}

#[test]
fn retry_after_makes_an_error_retryable_and_causes_stay_out_of_display() {
    let e = ServiceError::new(ErrorKind::Validation, "bad input");
    assert!(!e.retryable());
    assert_eq!(e.retry_after(), None);
    let e = e.with_retry_after(Duration::from_secs(3));
    assert!(e.retryable());
    assert_eq!(e.retry_after(), Some(Duration::from_secs(3)));

    let e = ServiceError::new(ErrorKind::Internal, "internal error")
        .with_cause("db path /var/lib/craft/state.db is locked");
    assert_eq!(e.cause(), Some("db path /var/lib/craft/state.db is locked"));
    assert_eq!(e.to_string(), "internal: internal error");
}

#[test]
fn every_port_error_variant_maps_to_a_sanitized_kind() {
    let cases: Vec<(PortError, ErrorKind)> = vec![
        (PortError::not_found("turn", "t1"), ErrorKind::NotFound),
        (
            PortError::conflict("session", 1, 2),
            ErrorKind::SessionConflict,
        ),
        (
            PortError::AlreadyExists {
                entity: "project",
                id: "prj_1".into(),
            },
            ErrorKind::SessionConflict,
        ),
        (
            PortError::Constraint("title too long".into()),
            ErrorKind::Validation,
        ),
        (
            PortError::Unavailable("busy".into()),
            ErrorKind::Unavailable,
        ),
        (
            PortError::Unsupported("postgres listen".into()),
            ErrorKind::Unsupported,
        ),
        (
            PortError::Corrupt("row 7 of sessions".into()),
            ErrorKind::Internal,
        ),
        (
            PortError::Other("sqlite code 1".into()),
            ErrorKind::Internal,
        ),
    ];
    for (port, kind) in cases {
        let shown = port.to_string();
        let service = ServiceError::from(port);
        assert_eq!(service.kind(), kind, "{shown}");
        if kind == ErrorKind::Internal {
            // Backend detail never reaches the client-facing message.
            assert_eq!(service.message(), "internal error", "{shown}");
        }
    }

    let exists = ServiceError::from(PortError::AlreadyExists {
        entity: "project",
        id: "prj_1".into(),
    });
    assert_eq!(exists.details()["id"], "prj_1");
    assert!(!exists.message().contains("prj_1"));

    let constraint = ServiceError::from(PortError::Constraint("title too long".into()));
    assert_eq!(constraint.message(), "title too long");
}

#[test]
fn optimistic_concurrency_races_are_flagged_for_retry_by_the_caller() {
    let lost = ServiceError::from(PortError::conflict("session", 3, 4));
    assert!(lost.is_race());
    assert_eq!(lost.details()["entity"], "session");
    let other = ServiceError::from(PortError::not_found("session", "s"));
    assert!(!other.is_race());
}

#[test]
fn domain_errors_map_with_structured_details() {
    let transition = SessionStatus::Completed
        .transition(SessionStatus::Running)
        .unwrap_err();
    let e = ServiceError::from(DomainError::from(transition));
    assert_eq!(e.kind(), ErrorKind::SessionConflict);
    assert_eq!(e.details()["from"], "completed");
    assert_eq!(e.details()["to"], "running");
    assert!(e.details().contains_key("machine"));

    let unauthorized = UnauthorizedError {
        access: AccessLevel::Observer,
        operation: Operation::Delete,
    };
    let e = ServiceError::from(DomainError::from(unauthorized));
    assert_eq!(e.kind(), ErrorKind::Authorization);
    assert_eq!(e.details()["operation"], Operation::Delete.as_str());

    let e = ServiceError::from(DomainError::from(ValidationError::new("title", "blank")));
    assert_eq!(e.kind(), ErrorKind::Validation);
    assert_eq!(e.details()["field"], "title");
}

#[test]
fn an_unservable_cursor_is_invalid_not_expired() {
    let cursor = EventCursor {
        session_id: SessionId::new(),
        sequence: Sequence::new(9).unwrap(),
    };
    let e = ServiceError::from(cursor);
    assert_eq!(e.kind(), ErrorKind::CursorInvalid);
    assert!(!e.retryable());
}
