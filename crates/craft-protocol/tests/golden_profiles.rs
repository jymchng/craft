//! Configuration profiles (ADR 0031) on the wire: `profile.list`,
//! `session.set_profile`, `profile` on `session.create` and
//! `configuration.profile`. Every fixture roundtrips; the additions are
//! backward-compatible (old payloads still parse, absent fields stay absent).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use craft_protocol::dto::{ConfigProfileKeyScope, PermissionMode, Session, SessionConfig};
use craft_protocol::jsonrpc::Message;
use craft_protocol::methods::{
    AccessRequirement, Idempotency, Method, ProfileListResult, Request, SessionCreateParams,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn load(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(format!("{name}.json"));
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read fixture {name}: {e}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("fixture {name} is not JSON: {e}"))
}

fn golden<T: Serialize + DeserializeOwned>(name: &str) -> T {
    let original = load(name);
    let typed: T = serde_json::from_value(original.clone())
        .unwrap_or_else(|e| panic!("fixture {name} does not deserialize: {e}"));
    assert_eq!(
        serde_json::to_value(&typed).unwrap(),
        original,
        "fixture {name} changed after a roundtrip"
    );
    typed
}

fn request(name: &str) -> Request {
    let original = load(name);
    let message = Message::from_value(original.clone()).unwrap();
    let again: Value = serde_json::from_str(&message.to_json_string()).unwrap();
    assert_eq!(again, original, "frame {name} changed after a roundtrip");
    let Message::Request(raw) = message else {
        panic!("{name} is not a request");
    };
    Request::from_jsonrpc(&raw).unwrap()
}

#[test]
fn profile_list_request_and_result() {
    let Request::ProfileList(p) = request("rpc_request_profile_list") else {
        panic!("wrong variant");
    };
    assert_eq!(p.session_id.unwrap().as_str(), "ses_01JSESSION");
    assert!(p.workspace_id.is_none());
    // No params at all: the daemon's own files.
    assert!(matches!(
        Request::parse("profile.list", None).unwrap(),
        Request::ProfileList(_)
    ));

    let result: ProfileListResult = golden("profile_list_result");
    assert_eq!(result.default_profile.as_deref(), Some("cautious"));
    let ops = &result.items[1];
    assert_eq!(ops.ignored_keys, vec!["server.port"]);
    assert_eq!(ops.keys[2].scope, ConfigProfileKeyScope::Client);
    assert_eq!(ops.sources[1].layer, "project");
    assert!(result.items[0].problems.is_empty());
}

#[test]
fn unknown_key_scopes_degrade_to_unknown() {
    let scope: ConfigProfileKeyScope = serde_json::from_value(json!("galaxy")).unwrap();
    assert_eq!(scope, ConfigProfileKeyScope::Unknown);
}

#[test]
fn set_profile_request_distinguishes_a_name_and_null() {
    let Request::SessionSetProfile(p) = request("rpc_request_session_set_profile") else {
        panic!("wrong variant");
    };
    assert_eq!(p.profile, Some(Some("fast".to_owned())));
    assert_eq!(p.expected_revision, Some(8));

    let clear = Request::parse(
        "session.set_profile",
        Some(json!({"session_id": "ses_01J", "profile": null})),
    )
    .unwrap();
    let Request::SessionSetProfile(p) = clear else {
        panic!("wrong variant");
    };
    assert_eq!(p.profile, Some(None), "null clears the label");
    // Typed -> JSON keeps the explicit null.
    let back = Request::SessionSetProfile(p).to_params().unwrap();
    assert_eq!(back["profile"], Value::Null);

    // `profile` is required: an absent member is invalid params.
    let err = Request::parse("session.set_profile", Some(json!({"session_id": "ses_01J"})))
        .unwrap_err();
    assert_eq!(err.code.as_i64(), -32602);
}

#[test]
fn session_create_takes_a_profile() {
    let Request::SessionCreate(p) = request("rpc_request_session_create_profile") else {
        panic!("wrong variant");
    };
    assert_eq!(p.profile.as_deref(), Some("cautious"));
    assert_eq!(p.configuration.model.as_deref(), Some("claude-sonnet"));
    // Without it nothing changes on the wire.
    let plain = SessionCreateParams {
        title: Some("x".into()),
        ..SessionCreateParams::default()
    };
    assert!(serde_json::to_value(&plain).unwrap().get("profile").is_none());
}

#[test]
fn sessions_carry_their_configuration_profile() {
    let session: Session = golden("session_with_profile");
    assert_eq!(session.configuration.profile.as_deref(), Some("cautious"));
    assert_eq!(session.permission_mode, Some(PermissionMode::Plan));
    // Sessions of older servers have none, and it stays absent.
    let old: Session = golden("session");
    assert_eq!(old.configuration.profile, None);
    let config = serde_json::to_value(SessionConfig::default()).unwrap();
    assert_eq!(config, json!({}));
}

#[test]
fn access_and_idempotency() {
    assert_eq!(Method::ProfileList.namespace(), "profile");
    assert_eq!(Method::SessionSetProfile.namespace(), "session");
    for (m, access, idem) in [
        (
            Method::ProfileList,
            AccessRequirement::Authenticated,
            Idempotency::ReadOnly,
        ),
        (
            Method::SessionSetProfile,
            AccessRequirement::Editor,
            Idempotency::Natural,
        ),
    ] {
        let spec = m.spec();
        assert_eq!((spec.access, spec.idempotency), (access, idem), "{m}");
        assert_eq!(spec.capability, None, "{m}");
    }
}
