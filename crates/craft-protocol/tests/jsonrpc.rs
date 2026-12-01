//! Strict JSON-RPC 2.0 parsing behaviour and the structured error taxonomy.

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_protocol::error::{ErrorCode, ErrorData, ErrorKind};
use craft_protocol::ids::{CorrelationId, IdempotencyKey};
use craft_protocol::jsonrpc::{
    Message, Request, RequestId, RequestMeta, Response, ResponsePayload, RpcError,
};
use craft_protocol::methods::{AuthAuthenticateParams, Credentials, Secret};
use serde_json::json;

fn parse_err(input: &str) -> craft_protocol::jsonrpc::ParseFailure {
    Message::parse(input).expect_err("should be rejected")
}

#[test]
fn invalid_json_is_a_parse_error() {
    for bad in ["", "{", "{not json}", "nul", "[1,2"] {
        let f = parse_err(bad);
        assert_eq!(f.error.code, ErrorCode::ParseError, "{bad:?}");
        assert!(f.id.is_none());
    }
    // Rendered as a response it carries a null id, per JSON-RPC.
    let resp = parse_err("{").into_response();
    assert!(resp.id.is_none());
    assert!(resp.to_json_string().contains("\"id\":null"));
    let bytes = Message::parse_slice(&[0xff, 0xfe]).unwrap_err();
    assert_eq!(bytes.error.code, ErrorCode::ParseError);
}

#[test]
fn structurally_invalid_frames_are_invalid_requests() {
    let cases = [
        r#"[]"#,                                        // batch unsupported
        r#"[{"jsonrpc":"2.0","method":"a.b","id":1}]"#, // batch unsupported
        r#"42"#,                                        // not an object
        r#""str""#,
        r#"{"jsonrpc":"1.0","method":"a.b","id":1}"#, // wrong version
        r#"{"method":"a.b","id":1}"#,                 // missing version
        r#"{"jsonrpc":"2.0","id":1}"#,                // no method / result
        r#"{"jsonrpc":"2.0","method":"","id":1}"#,    // empty method
        r#"{"jsonrpc":"2.0","method":5,"id":1}"#,     // method not a string
        r#"{"jsonrpc":"2.0","method":"a.b","id":1,"params":3}"#, // params must be structured
        r#"{"jsonrpc":"2.0","method":"a.b","id":1.5}"#, // fractional id
        r#"{"jsonrpc":"2.0","method":"a.b","id":true}"#, // bool id
        r#"{"jsonrpc":"2.0","method":"a.b","id":1,"result":1}"#, // both
        r#"{"jsonrpc":"2.0","id":1,"result":1,"error":{"code":1,"message":"x"}}"#,
        r#"{"jsonrpc":"2.0","result":1}"#, // result without id
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":"x","message":"m"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1}}"#, // error needs message
    ];
    for bad in cases {
        let f = parse_err(bad);
        assert_eq!(f.error.code, ErrorCode::InvalidRequest, "{bad}");
        assert_eq!(f.error.kind(), ErrorKind::ProtocolFailure, "{bad}");
    }
}

#[test]
fn failure_response_echoes_a_recoverable_id() {
    let f = parse_err(r#"{"jsonrpc":"2.0","method":"","id":"abc"}"#);
    assert_eq!(f.id, Some(RequestId::String("abc".into())));
    let f = parse_err(r#"{"jsonrpc":"2.0","method":"a.b","id":9,"params":1}"#);
    assert_eq!(f.id, Some(RequestId::Number(9)));
}

#[test]
fn requests_notifications_and_responses_are_classified() {
    assert!(matches!(
        Message::parse(r#"{"jsonrpc":"2.0","id":1,"method":"system.health"}"#).unwrap(),
        Message::Request(_)
    ));
    assert!(matches!(
        Message::parse(r#"{"jsonrpc":"2.0","method":"event.notify","params":{}}"#).unwrap(),
        Message::Notification(_)
    ));
    assert!(matches!(
        Message::parse(r#"{"jsonrpc":"2.0","id":1,"result":null}"#).unwrap(),
        Message::Response(_)
    ));
    // `id: null` on a call is rejected, not downgraded to a notification.
    assert_eq!(
        parse_err(r#"{"jsonrpc":"2.0","id":null,"method":"a.b"}"#)
            .error
            .code,
        ErrorCode::InvalidRequest
    );
}

#[test]
fn null_result_is_a_valid_success() {
    let Message::Response(r) = Message::parse(r#"{"jsonrpc":"2.0","id":3,"result":null}"#).unwrap()
    else {
        panic!()
    };
    assert_eq!(r.payload, ResponsePayload::Result(serde_json::Value::Null));
    assert!(r.to_json_string().contains("\"result\":null"));
}

#[test]
fn unknown_top_level_members_are_ignored() {
    let m = Message::parse(
        r#"{"jsonrpc":"2.0","id":1,"method":"a.b","params":{},"x_trace":"abc","meta":{"future":1}}"#,
    )
    .unwrap();
    let Message::Request(req) = m else { panic!() };
    assert!(req.meta.unwrap().is_empty());
}

#[test]
fn meta_serializes_only_when_populated() {
    let plain = Request::new(1, "system.health", None);
    assert!(!serde_json::to_string(&plain).unwrap().contains("meta"));
    let with = Request::new(1, "turn.start", Some(json!({}))).with_meta(RequestMeta {
        correlation_id: Some(CorrelationId::new("c-1").unwrap()),
        idempotency_key: Some(IdempotencyKey::new("k-1").unwrap()),
        protocol_version: Some(craft_protocol::PROTOCOL_VERSION),
    });
    let v = serde_json::to_value(&with).unwrap();
    assert_eq!(
        v["meta"],
        json!({"correlation_id": "c-1", "idempotency_key": "k-1", "protocol_version": 1})
    );
    // An empty meta is dropped.
    let empty = Request::new(1, "a.b", None).with_meta(RequestMeta::default());
    assert!(empty.meta.is_none());
}

#[test]
fn error_taxonomy_covers_prd_section_24_1() {
    let required = [
        ErrorKind::Authentication,
        ErrorKind::Authorization,
        ErrorKind::Validation,
        ErrorKind::SessionConflict,
        ErrorKind::RuntimeFailure,
        ErrorKind::ProviderFailure,
        ErrorKind::ToolFailure,
        ErrorKind::ExecutionFailure,
        ErrorKind::DatabaseFailure,
        ErrorKind::ProtocolFailure,
        ErrorKind::RecoveryFailure,
        ErrorKind::ConfigurationFailure,
        ErrorKind::NotFound,
        ErrorKind::IdempotencyConflict,
        ErrorKind::CursorInvalid,
        ErrorKind::CursorExpired,
        ErrorKind::UnsupportedCapability,
        ErrorKind::RateLimited,
    ];
    for kind in required {
        let code = kind.default_code();
        assert_eq!(code.kind(), kind, "{kind:?} <-> {code:?}");
        let n = code.as_i64();
        assert!(
            (-32099..=-32000).contains(&n),
            "{kind:?} uses code {n} outside the reserved range"
        );
        let err = RpcError::from_kind(kind, "boom");
        assert_eq!(err.kind(), kind);
        assert_eq!(err.error_data().unwrap().kind, kind);
    }
}

#[test]
fn error_codes_are_unique_and_follow_json_rpc_ranges() {
    let mut seen = std::collections::BTreeSet::new();
    for code in ErrorCode::ALL {
        let n = code.as_i64();
        assert!(seen.insert(n), "duplicate code {n}");
        assert_eq!(ErrorCode::from_i64(n), code);
        let standard = matches!(n, -32700 | -32603..=-32600);
        assert!(
            standard || (-32099..=-32000).contains(&n),
            "{n} out of range"
        );
    }
    assert_eq!(ErrorCode::ParseError.as_i64(), -32700);
    assert_eq!(ErrorCode::InvalidRequest.as_i64(), -32600);
    assert_eq!(ErrorCode::MethodNotFound.as_i64(), -32601);
    assert_eq!(ErrorCode::InvalidParams.as_i64(), -32602);
    assert_eq!(ErrorCode::InternalError.as_i64(), -32603);
}

#[test]
fn rpc_error_data_carries_structure() {
    let err = RpcError::from_kind(ErrorKind::RateLimited, "slow down").with_error_data(
        &ErrorData::new(ErrorKind::RateLimited)
            .with_retry_after_ms(2_000)
            .with_correlation_id(CorrelationId::new("c-9").unwrap())
            .with_details(json!({"limit": "turn.start", "window_secs": 60})),
    );
    let wire = serde_json::to_value(&err).unwrap();
    assert_eq!(wire["code"], json!(-32010));
    assert_eq!(wire["data"]["kind"], json!("rate_limited"));
    assert_eq!(wire["data"]["retryable"], json!(true));
    assert_eq!(wire["data"]["retry_after_ms"], json!(2000));
    assert_eq!(wire["data"]["correlation_id"], json!("c-9"));
    assert_eq!(wire["data"]["details"]["window_secs"], json!(60));

    // Builders preserve existing data.
    let updated = err.with_details(json!({"x": 1})).with_retryable(false);
    assert!(!updated.is_retryable());
    assert_eq!(updated.error_data().unwrap().retry_after_ms, Some(2000));

    // Non-retryable defaults for destructive-looking kinds.
    assert!(!RpcError::from_kind(ErrorKind::ToolFailure, "x").is_retryable());
    assert!(!RpcError::from_kind(ErrorKind::ExecutionFailure, "x").is_retryable());
    assert!(RpcError::from_kind(ErrorKind::Unavailable, "x").is_retryable());
}

#[test]
fn response_into_result() {
    let ok = Response::success(1, json!({"a": 1}));
    assert_eq!(ok.into_result().unwrap(), json!({"a": 1}));
    let err = Response::failure(1, RpcError::method_not_found("x.y"));
    let e = err.into_result().unwrap_err();
    assert_eq!(e.code, ErrorCode::MethodNotFound);
    assert_eq!(
        e.error_data().unwrap().details.unwrap()["method"],
        json!("x.y")
    );
}

#[test]
fn secrets_never_appear_in_debug_output() {
    let params = AuthAuthenticateParams {
        credentials: Credentials::ApiToken {
            token: Secret::new("sk-super-secret"),
        },
    };
    let dbg = format!("{params:?}");
    assert!(!dbg.contains("sk-super-secret"), "{dbg}");
    assert_eq!(format!("{}", Secret::new("x")), "<redacted>");
    // ...but they do serialize, because they must reach the server.
    let wire = serde_json::to_value(&params).unwrap();
    assert_eq!(wire["credentials"]["token"], json!("sk-super-secret"));
    assert_eq!(wire["credentials"]["type"], json!("api_token"));
}
