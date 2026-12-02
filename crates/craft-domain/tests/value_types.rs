//! Public-API tests of the validated value types: prefixed identifiers,
//! names, idempotency keys, W3C trace identifiers and redaction targets.
//!
//! These cover the conversions every boundary relies on (`FromStr`,
//! `TryFrom<String>`, serde, `Display`/`Debug`) and the rejection paths that
//! keep malformed client input out of the domain.

use std::str::FromStr;

use craft_domain::entities::RedactionTarget;
use craft_domain::idempotency::{IdempotencyKey, MAX_IDEMPOTENCY_KEY_LEN};
use craft_domain::ids::{
    ArtifactId, CausationId, EventId, IdParseError, ItemId, ProviderInvocationId, SessionId,
    ToolExecutionId, TurnId,
};
use craft_domain::names::{AgentId, MAX_NAME_LEN, ModelId, ToolId};
use craft_domain::trace::{SpanId, TraceId, TraceIdParseError};

// ---------------------------------------------------------------- identifiers

#[test]
fn id_string_form_round_trips_through_every_conversion() {
    let id = SessionId::new();
    let text = id.to_string();
    assert!(text.starts_with("ses_"), "{text}");

    assert_eq!(SessionId::from_str(&text).unwrap(), id);
    assert_eq!(SessionId::try_from(text.clone()).unwrap(), id);
    assert_eq!(String::from(id), text);
    assert_eq!(format!("{id:?}"), format!("SessionId({text})"));

    let json = serde_json::to_string(&id).unwrap();
    assert_eq!(json, format!("\"{text}\""));
    assert_eq!(serde_json::from_str::<SessionId>(&json).unwrap(), id);
}

#[test]
fn id_parse_rejects_wrong_prefix_and_non_canonical_uuids() {
    let turn = TurnId::new().to_string();
    // An identifier of another kind is rejected at the boundary.
    assert!(matches!(
        SessionId::from_str(&turn),
        Err(IdParseError::WrongPrefix {
            expected: "ses",
            ..
        })
    ));
    // Prefix without the separating underscore.
    let session = SessionId::new().to_string();
    let no_sep = session.replacen('_', "", 1);
    assert!(matches!(
        SessionId::from_str(&no_sep),
        Err(IdParseError::WrongPrefix { .. })
    ));
    // Garbage after the prefix.
    assert!(matches!(
        SessionId::from_str("ses_not-a-uuid"),
        Err(IdParseError::InvalidUuid { .. })
    ));
    // Upper-case hex parses as a UUID but is not the canonical spelling, so
    // the roundtrip would not be exact: rejected.
    let upper = format!("ses_{}", session["ses_".len()..].to_uppercase());
    assert!(matches!(
        SessionId::from_str(&upper),
        Err(IdParseError::InvalidUuid { .. })
    ));
    // The same rules apply through serde.
    assert!(serde_json::from_str::<SessionId>(&format!("\"{turn}\"")).is_err());
    assert!(SessionId::try_from(String::from("ses_")).is_err());
}

#[test]
fn event_id_converts_into_causation_id_with_the_same_uuid() {
    let event = EventId::new();
    let causation = CausationId::from(event);
    assert_eq!(causation.as_uuid(), event.as_uuid());
}

// ---------------------------------------------------------------- names

#[test]
fn names_accept_the_documented_alphabet() {
    for ok in [
        "fs.read",
        "mcp:github/create_issue",
        "claude-sonnet-4-5",
        "a",
        "user@host+tag",
        "9lives",
    ] {
        let tool = ToolId::new(ok).unwrap();
        assert_eq!(tool.as_str(), ok);
        assert_eq!(tool.to_string(), ok);
        assert_eq!(AsRef::<str>::as_ref(&tool), ok);
        assert_eq!(ToolId::from_str(ok).unwrap(), tool);
        assert_eq!(ToolId::try_from(ok.to_owned()).unwrap(), tool);
        assert_eq!(String::from(tool.clone()), ok);
        assert_eq!(format!("{tool:?}"), format!("ToolId({ok:?})"));
    }
}

#[test]
fn names_reject_empty_long_and_disallowed_characters() {
    let too_long = "a".repeat(MAX_NAME_LEN + 1);
    for bad in ["", "-leading-dash", ".dot", "has space", "semi;colon", "é"] {
        let err = AgentId::new(bad).unwrap_err();
        assert_eq!(err.field, "agent_id", "{bad:?}");
    }
    assert!(AgentId::new(too_long).is_err());
    assert!(AgentId::new("a".repeat(MAX_NAME_LEN)).is_ok());
    // The kind in the error identifies which name failed.
    assert_eq!(ModelId::new("").unwrap_err().field, "model_id");
}

#[test]
fn names_validate_on_deserialization() {
    let id: ModelId = serde_json::from_str("\"gpt-4.1\"").unwrap();
    assert_eq!(serde_json::to_string(&id).unwrap(), "\"gpt-4.1\"");
    assert!(serde_json::from_str::<ModelId>("\"bad name\"").is_err());
    assert!(serde_json::from_str::<ModelId>("\"\"").is_err());
}

// ---------------------------------------------------------------- idempotency

#[test]
fn idempotency_key_bounds_and_alphabet() {
    let key = IdempotencyKey::new("req-42:retry").unwrap();
    assert_eq!(key.as_str(), "req-42:retry");
    assert_eq!(key.to_string(), "req-42:retry");
    assert_eq!(format!("{key:?}"), "IdempotencyKey(\"req-42:retry\")");
    assert_eq!(IdempotencyKey::from_str("req-42:retry").unwrap(), key);

    assert!(IdempotencyKey::new("").is_err());
    assert!(IdempotencyKey::new("x".repeat(MAX_IDEMPOTENCY_KEY_LEN)).is_ok());
    assert!(IdempotencyKey::new("x".repeat(MAX_IDEMPOTENCY_KEY_LEN + 1)).is_err());
    // Whitespace, control characters and non-ASCII are all rejected.
    for bad in ["a b", "tab\t", "nl\n", "\u{7f}", "ключ"] {
        let err = IdempotencyKey::new(bad).unwrap_err();
        assert_eq!(err.field, "idempotency_key", "{bad:?}");
    }
}

#[test]
fn idempotency_key_serde_is_a_validated_string() {
    let key = IdempotencyKey::new("abc").unwrap();
    let json = serde_json::to_string(&key).unwrap();
    assert_eq!(json, "\"abc\"");
    assert_eq!(serde_json::from_str::<IdempotencyKey>(&json).unwrap(), key);
    assert!(serde_json::from_str::<IdempotencyKey>("\"has space\"").is_err());
    assert!(serde_json::from_str::<IdempotencyKey>("\"\"").is_err());
}

// ---------------------------------------------------------------- trace ids

#[test]
fn trace_ids_round_trip_as_lowercase_hex() {
    let trace = TraceId::new();
    let text = trace.to_string();
    assert_eq!(text.len(), 32);
    assert!(
        text.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    assert_eq!(text.parse::<TraceId>().unwrap(), trace);
    assert_eq!(TraceId::try_from(text.clone()).unwrap(), trace);
    assert_eq!(String::from(trace), text);
    assert_eq!(format!("{trace:?}"), format!("TraceId({text})"));
    let json = serde_json::to_string(&trace).unwrap();
    assert_eq!(serde_json::from_str::<TraceId>(&json).unwrap(), trace);

    let span = SpanId::default();
    assert_eq!(span.to_string().len(), 16);
    assert_eq!(span.to_string().parse::<SpanId>().unwrap(), span);
    assert_eq!(SpanId::from_bytes(*span.as_bytes()).unwrap(), span);
    assert_ne!(TraceId::default(), TraceId::default());
}

#[test]
fn trace_id_parse_errors_are_specific() {
    assert_eq!(
        "abc".parse::<SpanId>().unwrap_err(),
        TraceIdParseError::Length {
            expected: 16,
            actual: 3
        }
    );
    assert_eq!(
        "00F0000000000001".parse::<SpanId>().unwrap_err(),
        TraceIdParseError::NotLowerHex
    );
    assert_eq!(
        "0000000000000000".parse::<SpanId>().unwrap_err(),
        TraceIdParseError::AllZero
    );
    assert_eq!(
        TraceId::from_bytes([0; 16]).unwrap_err(),
        TraceIdParseError::AllZero
    );
    let mut bytes = [0u8; 16];
    bytes[15] = 1;
    let id = TraceId::from_bytes(bytes).unwrap();
    assert_eq!(id.to_string(), "00000000000000000000000000000001");
    assert!(serde_json::from_str::<TraceId>("\"zz\"").is_err());
}

// ---------------------------------------------------------------- redaction targets

#[test]
fn redaction_target_kind_names_and_ids_are_stable() {
    let item = ItemId::new();
    let event = EventId::new();
    let artifact = ArtifactId::new();
    let invocation = ProviderInvocationId::new();
    let tool = ToolExecutionId::new();
    let cases = [
        (RedactionTarget::Item(item), "item", item.to_string()),
        (
            RedactionTarget::EventPayload(event),
            "event_payload",
            event.to_string(),
        ),
        (
            RedactionTarget::Artifact(artifact),
            "artifact",
            artifact.to_string(),
        ),
        (
            RedactionTarget::ProviderRawPayload(invocation),
            "provider_raw_payload",
            invocation.to_string(),
        ),
        (RedactionTarget::ToolIo(tool), "tool_io", tool.to_string()),
    ];
    for (target, kind, id) in cases {
        assert_eq!(target.kind_name(), kind);
        assert_eq!(target.id_string(), id);
    }
}
