//! Server-initiated requests and notifications: method names, capability
//! gating, parsing (including error codes for unknown methods and invalid
//! params) and envelope construction.

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use craft_protocol::capabilities::names;
use craft_protocol::dto::{ApprovalRequest, Presence};
use craft_protocol::error::ErrorCode;
use craft_protocol::events::{
    CancelRequestParams, InputRequestParams, METHOD_CANCEL_REQUEST, METHOD_INPUT_REQUEST,
    METHOD_PERMISSION_REQUEST, METHOD_PING, METHOD_PRESENCE_NOTIFY, PermissionRequestParams,
    PermissionRequestResult, PresenceNotifyParams, ServerNotification, ServerRequest,
};
use craft_protocol::jsonrpc::RequestId;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn input_params() -> InputRequestParams {
    serde_json::from_value(json!({ "session_id": "ses_1", "prompt": "Which branch?" })).unwrap()
}

#[test]
fn server_requests_name_their_method_and_required_capability() {
    let approval: ApprovalRequest = serde_json::from_value(fixture("approval_request")).unwrap();
    let cases = [
        (
            ServerRequest::PermissionRequest(PermissionRequestParams { approval }),
            METHOD_PERMISSION_REQUEST,
            Some(names::INTERACTIVE_APPROVAL),
        ),
        (
            ServerRequest::InputRequest(input_params()),
            METHOD_INPUT_REQUEST,
            Some(names::MESSAGE_INPUT),
        ),
        (ServerRequest::Ping, METHOD_PING, None),
    ];
    for (request, method, capability) in cases {
        assert_eq!(request.method(), method);
        assert_eq!(request.required_capability(), capability);

        // The envelope carries the method and params that parse back to the
        // same typed request.
        let envelope = request.clone().into_request(RequestId::from(7));
        assert_eq!(envelope.method, method);
        assert_eq!(envelope.id, RequestId::Number(7));
        let parsed = ServerRequest::parse(&envelope.method, envelope.params).unwrap();
        assert_eq!(parsed, request);
    }
}

#[test]
fn server_request_parse_errors_use_json_rpc_codes() {
    let err = ServerRequest::parse("client.unknown", None).unwrap_err();
    assert_eq!(err.code, ErrorCode::MethodNotFound);

    let err = ServerRequest::parse(METHOD_INPUT_REQUEST, Some(json!({ "prompt": 1 }))).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidParams);
    assert!(
        err.message.contains(METHOD_INPUT_REQUEST),
        "{}",
        err.message
    );

    // Absent params are treated as `{}`: fine for ping, invalid for the rest.
    assert_eq!(
        ServerRequest::parse(METHOD_PING, None).unwrap(),
        ServerRequest::Ping
    );
    let err = ServerRequest::parse(METHOD_PERMISSION_REQUEST, None).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidParams);
}

#[test]
fn permission_result_scope_defaults_to_once() {
    let result: PermissionRequestResult =
        serde_json::from_value(json!({ "decision": "approve" })).unwrap();
    assert_eq!(serde_json::to_value(result.scope).unwrap(), json!("once"));
    assert_eq!(result.comment, None);
}

#[test]
fn notifications_round_trip_and_gate_on_capabilities() {
    let presence: Presence = serde_json::from_value(fixture("presence")).unwrap();
    let cases = [
        (
            ServerNotification::Presence(PresenceNotifyParams {
                session_id: None,
                presence,
            }),
            METHOD_PRESENCE_NOTIFY,
        ),
        (
            ServerNotification::CancelRequest(CancelRequestParams {
                id: RequestId::from("srv-1"),
                reason: Some("approval decided elsewhere".into()),
            }),
            METHOD_CANCEL_REQUEST,
        ),
    ];
    for (notification, method) in cases {
        assert_eq!(notification.method(), method);
        // Presence and cancellation reach every client.
        assert_eq!(notification.required_capability(), None);
        let envelope = notification.clone().into_notification();
        assert_eq!(envelope.method, method);
        let parsed = ServerNotification::parse(&envelope.method, envelope.params)
            .unwrap()
            .expect("known notification");
        assert_eq!(parsed, notification);
    }
}

#[test]
fn unknown_notifications_are_ignored_but_invalid_known_ones_are_errors() {
    assert_eq!(
        ServerNotification::parse("vendor.custom", Some(json!({ "x": 1 }))).unwrap(),
        None
    );
    for method in [METHOD_PRESENCE_NOTIFY, METHOD_CANCEL_REQUEST] {
        let err = ServerNotification::parse(method, None).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidParams, "{method}");
    }
}
