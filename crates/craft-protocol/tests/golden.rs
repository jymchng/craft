//! Golden JSON fixtures: every fixture must deserialize into its wire type and
//! serialize back to exactly the same JSON value. Fixtures double as the
//! reference examples for third-party client implementers.

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use craft_protocol::capabilities::CapabilitySet;
use craft_protocol::dto::{
    AgentDelegation, ApprovalRequest, Item, ItemKind, ItemPayload, Presence, Process, Runtime,
    Session, SessionSnapshot, Turn,
};
use craft_protocol::error::ErrorKind;
use craft_protocol::events::{
    CursorExpiredDetails, EventBatch, EventEnvelope, ServerNotification, ServerRequest,
    SubscribeParams, SubscribeResult, event_types,
};
use craft_protocol::jsonrpc::{Message, ResponsePayload};
use craft_protocol::methods::{
    ClientHelloParams, ClientHelloResult, Method, Request, Response, SessionSortField,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(format!("{name}.json"))
}

fn load(name: &str) -> Value {
    let raw = std::fs::read_to_string(fixture_path(name))
        .unwrap_or_else(|e| panic!("cannot read fixture {name}: {e}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("fixture {name} is not JSON: {e}"))
}

/// Deserialize + re-serialize + compare against the original JSON value.
fn golden<T: Serialize + DeserializeOwned>(name: &str) -> T {
    let original = load(name);
    let typed: T = serde_json::from_value(original.clone())
        .unwrap_or_else(|e| panic!("fixture {name} does not deserialize: {e}"));
    let again = serde_json::to_value(&typed).expect("serialize");
    assert_eq!(
        again,
        original,
        "fixture {name} changed after a roundtrip:\n--- expected\n{}\n--- actual\n{}",
        serde_json::to_string_pretty(&original).unwrap(),
        serde_json::to_string_pretty(&again).unwrap()
    );
    typed
}

/// Parse as a JSON-RPC frame, re-serialize and compare.
fn golden_frame(name: &str) -> Message {
    let original = load(name);
    let message = Message::from_value(original.clone())
        .unwrap_or_else(|e| panic!("frame {name} rejected: {e:?}"));
    let again: Value = serde_json::from_str(&message.to_json_string()).unwrap();
    assert_eq!(again, original, "frame {name} changed after a roundtrip");
    message
}

#[test]
fn skill_fixtures_roundtrip() {
    use craft_protocol::methods::{CatalogScopeParams, SkillListResult};
    let params: CatalogScopeParams = golden("skill_list_params");
    assert!(params.session_id.is_some() && params.workspace_id.is_none());
    let result: SkillListResult = golden("skill_list_result");
    assert_eq!(result.items.len(), 3);
    assert!(!result.items[0].trusted);
    assert!(result.items[1].user_invocable_only);
    assert!(!result.items[2].available);
    assert_eq!(result.shadowed.len(), 1);
    assert_eq!(result.missing.len(), 1);
    assert_eq!(result.items[0].integrity.as_deref(), Some("tracked"));
    assert_eq!(result.items[0].lock_source_type.as_deref(), Some("github"));
    assert_eq!(result.workspace_trusted, Some(false));
    // The pre-skills shape (name, description, scope) still decodes, with
    // the defaults of the added fields.
    let old: SkillListResult = serde_json::from_value(serde_json::json!({
        "items": [{"name": "x", "description": "d", "scope": "user"}]
    }))
    .unwrap();
    assert!(old.items[0].trusted && old.items[0].available);
    assert!(old.shadowed.is_empty() && old.workspace_trusted.is_none());
    let empty: CatalogScopeParams = serde_json::from_value(serde_json::json!({})).unwrap();
    assert_eq!(empty, CatalogScopeParams::default());
}

#[test]
fn turn_start_with_skills_roundtrips_and_stays_optional() {
    use craft_protocol::methods::TurnStartParams;
    let p: TurnStartParams = golden("turn_start_params_skills");
    assert_eq!(p.skills.len(), 2);
    assert_eq!(p.skills[0].name, "release-check");
    assert_eq!(p.skills[0].arguments.as_deref(), Some("v1.2.0"));
    assert!(p.skills[1].arguments.is_none());
    // Without `skills` the field defaults to empty and is not serialized.
    let plain: TurnStartParams = serde_json::from_value(serde_json::json!({
        "session_id": "ses_01JSESSION",
        "input": {"text": "hi"}
    }))
    .unwrap();
    assert!(plain.skills.is_empty());
    assert!(
        serde_json::to_value(&plain)
            .unwrap()
            .get("skills")
            .is_none()
    );
}

#[test]
fn dto_fixtures_roundtrip() {
    let session: Session = golden("session");
    assert_eq!(session.last_event_sequence, 104);
    let _: Turn = golden("turn");
    let _: Runtime = golden("runtime");
    let approval: ApprovalRequest = golden("approval_request");
    assert_eq!(approval.requested_permissions.len(), 1);
    let _: Process = golden("process");
    let _: AgentDelegation = golden("agent_delegation");
    let _: Presence = golden("presence");
    let snapshot: SessionSnapshot = golden("session_snapshot");
    assert_eq!(snapshot.pending_approvals.len(), 1);
}

#[test]
fn item_with_known_kind_decodes_typed_payload_and_keeps_raw() {
    let item: Item = golden("item_file_change");
    assert_eq!(item.kind, ItemKind::FileChange);
    match item.typed_payload().unwrap() {
        ItemPayload::FileChange(p) => {
            assert_eq!(p.path, "src/main.rs");
            assert_eq!(p.additions, 1);
        }
        other => panic!("unexpected payload {other:?}"),
    }
    assert_eq!(item.fallback_text(), "modified src/main.rs (+1 -1)");
}

#[test]
fn item_with_unknown_kind_survives_and_falls_back_to_raw() {
    let item: Item = golden("item_unknown_kind");
    assert_eq!(item.kind, ItemKind::Other("hologram_projection".into()));
    assert!(!item.kind.is_known());
    // The typed view degrades to the raw JSON instead of failing.
    let payload = item.typed_payload().unwrap();
    assert!(matches!(payload, ItemPayload::Other(_)));
    // A client that cannot render it can still display the serialized form.
    assert_eq!(item.fallback_text(), "3-frame hologram");
}

#[test]
fn handshake_fixtures_roundtrip() {
    let params: ClientHelloParams = golden("client_hello_params");
    assert!(params.capabilities.contains("permission.approve"));
    let result: ClientHelloResult = golden("client_hello_result");
    assert_eq!(result.protocol_version.get(), 1);
    let sub: SubscribeParams = golden("subscribe_params");
    assert_eq!(sub.after_sequence, Some(100));
    assert!(sub.filter.unwrap().matches_type("item.completed"));
    let res: SubscribeResult = golden("subscribe_result");
    assert_eq!(res.replayed_through, 104);
}

#[test]
fn event_fixtures_roundtrip() {
    let event: EventEnvelope = golden("event_envelope");
    assert_eq!(event.event_type, event_types::TURN_STARTED);
    assert_eq!(event.sequence, 104);
    assert_eq!(event.runtime_generation, Some(2));
    assert!(event.is_known_type());

    let batch: EventBatch = golden("event_batch");
    batch
        .validate()
        .expect("fixture batch is structurally valid");
    assert_eq!(batch.events.len(), 3);

    // Unknown event types are preserved verbatim, not rejected.
    let unknown: EventEnvelope = golden("event_unknown_type");
    assert!(!unknown.is_known_type());
}

#[test]
fn jsonrpc_frames_roundtrip_and_type() {
    // request -> typed Request
    let Message::Request(raw) = golden_frame("rpc_request_turn_start") else {
        panic!("expected request");
    };
    let meta = raw.meta.clone().expect("meta present");
    assert_eq!(meta.idempotency_key.unwrap().as_str(), "idem-9f2c");
    let typed = Request::from_jsonrpc(&raw).unwrap();
    assert_eq!(typed.method(), Method::TurnStart);
    assert!(matches!(typed, Request::TurnStart(_)));

    // list request exercises nested filter + flattened pagination
    let Message::Request(list) = golden_frame("rpc_request_session_list") else {
        panic!("expected request");
    };
    let Request::SessionList(params) = Request::from_jsonrpc(&list).unwrap() else {
        panic!("expected session.list");
    };
    assert_eq!(params.page.limit, Some(25));
    assert_eq!(params.sort.unwrap().field, SessionSortField::LastActivity);
    assert_eq!(params.filter.status.len(), 2);

    // success response -> typed Response (client side) and idempotent replay flag
    let Message::Response(resp) = golden_frame("rpc_response_success") else {
        panic!("expected response");
    };
    assert!(resp.meta.as_ref().unwrap().idempotent_replay);
    let value = resp.into_result().unwrap();
    let typed = Response::parse(Method::TurnStart, value).unwrap();
    assert_eq!(typed.method(), Method::TurnStart);

    // error response carries structured data
    let Message::Response(err) = golden_frame("rpc_response_error_cursor_expired") else {
        panic!("expected response");
    };
    let ResponsePayload::Error(error) = err.payload else {
        panic!("expected error");
    };
    assert_eq!(error.code.as_i64(), -32008);
    assert_eq!(error.kind(), ErrorKind::CursorExpired);
    assert!(!error.is_retryable());
    let details: CursorExpiredDetails =
        serde_json::from_value(error.error_data().unwrap().details.unwrap()).unwrap();
    assert!(details.snapshot_required);
    assert_eq!(details.earliest_available_sequence, 120);

    // parse error with null id
    let Message::Response(parse_err) = golden_frame("rpc_response_parse_error") else {
        panic!("expected response");
    };
    assert!(parse_err.id.is_none());
}

#[test]
fn server_initiated_frames_roundtrip_and_type() {
    let Message::Request(req) = golden_frame("rpc_server_request_permission") else {
        panic!("expected server request");
    };
    let parsed = ServerRequest::parse(&req.method, req.params).unwrap();
    let ServerRequest::PermissionRequest(p) = &parsed else {
        panic!("expected permission.request");
    };
    assert_eq!(p.approval.id.as_str(), "apr_01JAPPROVAL");
    assert_eq!(parsed.required_capability(), Some("interactive_approval"));

    let Message::Notification(n) = golden_frame("rpc_notification_event_notify") else {
        panic!("expected notification");
    };
    let parsed = ServerNotification::parse(&n.method, n.params)
        .unwrap()
        .unwrap();
    assert!(matches!(parsed, ServerNotification::Event(ref b) if b.events.len() == 3));

    let Message::Notification(c) = golden_frame("rpc_notification_cancel") else {
        panic!("expected notification");
    };
    let parsed = ServerNotification::parse(&c.method, c.params)
        .unwrap()
        .unwrap();
    assert!(matches!(parsed, ServerNotification::CancelRequest(_)));
}

#[test]
fn hello_fixture_capabilities_are_sorted_sets() {
    let params: ClientHelloParams = golden("client_hello_params");
    let again: CapabilitySet = params.capabilities.clone();
    let names: Vec<&str> = again.iter().map(|c| c.as_str()).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted, "capabilities serialize in sorted order");
}
