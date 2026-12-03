//! Static method metadata (`MethodSpec`) and the typed request/response
//! JSON-RPC envelope helpers.

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::path::PathBuf;

use craft_protocol::jsonrpc::{self, RequestId, ResponsePayload};
use craft_protocol::methods::{AccessRequirement, Idempotency, Method, Request, Response};
use serde_json::Value;

fn fixture(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn every_spec_is_consistent_with_its_method() {
    for &method in Method::ALL {
        let spec = method.spec();
        assert_eq!(spec.method, method);
        assert_eq!(spec.name(), method.as_str());
        let expected_ns = method.as_str().split('.').next().unwrap();
        assert_eq!(spec.namespace(), expected_ns, "{}", method.as_str());
        assert_eq!(
            spec.requires_auth(),
            spec.access != AccessRequirement::Public,
            "{}",
            method.as_str()
        );
        // Only keyed methods need an idempotency key to be retried safely.
        assert_eq!(
            spec.idempotency.safe_to_retry_without_key(),
            spec.idempotency != Idempotency::Keyed,
            "{}",
            method.as_str()
        );
    }
}

#[test]
fn access_and_idempotency_names_are_stable_and_distinct() {
    let access = [
        (AccessRequirement::Public, "public"),
        (AccessRequirement::Authenticated, "authenticated"),
        (AccessRequirement::Observer, "observer"),
        (AccessRequirement::Editor, "editor"),
        (AccessRequirement::Approver, "approver"),
        (AccessRequirement::Owner, "owner"),
        (AccessRequirement::Admin, "admin"),
    ];
    for (requirement, name) in access {
        assert_eq!(requirement.as_str(), name);
    }
    let idempotency = [
        (Idempotency::ReadOnly, "read_only"),
        (Idempotency::Natural, "natural"),
        (Idempotency::Keyed, "keyed"),
    ];
    for (class, name) in idempotency {
        assert_eq!(class.as_str(), name);
    }
    // The registry actually uses more than one class of each (a registry where
    // every method had the same access would make the spec meaningless).
    let used_access: BTreeSet<&str> = Method::ALL
        .iter()
        .map(|m| m.spec().access.as_str())
        .collect();
    let used_idem: BTreeSet<&str> = Method::ALL
        .iter()
        .map(|m| m.spec().idempotency.as_str())
        .collect();
    assert!(used_access.len() > 1, "{used_access:?}");
    assert_eq!(used_idem.len(), 3, "{used_idem:?}");
}

#[test]
fn typed_request_round_trips_through_the_jsonrpc_envelope() {
    let envelope: jsonrpc::Request =
        serde_json::from_value(fixture("rpc_request_turn_start")).unwrap();
    let typed = Request::from_jsonrpc(&envelope).unwrap();
    assert_eq!(typed.method(), Method::TurnStart);

    let meta = envelope.meta.clone().unwrap();
    let rebuilt = typed
        .clone()
        .into_jsonrpc(envelope.id.clone(), meta.clone())
        .unwrap();
    assert_eq!(rebuilt.method, "turn.start");
    assert_eq!(rebuilt.id, RequestId::from("req-42"));
    assert_eq!(rebuilt.meta, Some(meta));
    assert_eq!(Request::from_jsonrpc(&rebuilt).unwrap(), typed);

    // An envelope for an unknown method is rejected with method-not-found.
    let mut unknown = envelope;
    unknown.method = "turn.teleport".into();
    let err = Request::from_jsonrpc(&unknown).unwrap_err();
    assert_eq!(err.code, craft_protocol::ErrorCode::MethodNotFound);
}

#[test]
fn typed_response_builds_a_success_envelope() {
    let wire = fixture("rpc_response_success");
    let result = wire["result"].clone();
    let typed = Response::parse(Method::TurnStart, result.clone()).unwrap();
    assert_eq!(typed.method(), Method::TurnStart);
    let envelope = typed.into_jsonrpc("req-42").unwrap();
    assert_eq!(envelope.id, Some(RequestId::from("req-42")));
    match envelope.payload {
        ResponsePayload::Result(value) => assert_eq!(value, result),
        other => panic!("expected a success payload, got {other:?}"),
    }
}
