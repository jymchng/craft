//! Golden fixtures of the session controls, catalog and workspace views:
//! every fixture deserializes into its wire type and serializes back to the
//! same JSON value; requests parse into their typed `Request` variants.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use craft_protocol::jsonrpc::Message;
use craft_protocol::methods::{
    FileListingSource, Method, ModelListResult, ModelSource, Request, SessionContextResult,
    SessionUsageResult, WorkspaceChangeKind, WorkspaceDiffResult, WorkspaceEntryKind,
    WorkspaceListFilesResult, WorkspaceStatusResult,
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
fn set_model_request_distinguishes_absent_and_null() {
    let Request::SessionSetModel(p) = request("rpc_request_session_set_model") else {
        panic!("wrong variant");
    };
    assert_eq!(p.model, Some(Some("claude-sonnet-x".to_owned())));
    assert_eq!(p.reasoning_effort, Some(None), "null clears");
    assert_eq!(p.expected_revision, Some(12));
    // Typed -> JSON keeps the explicit null.
    let back = Request::SessionSetModel(p).to_params().unwrap();
    assert_eq!(back["reasoning_effort"], Value::Null);
    let absent =
        Request::parse("session.set_model", Some(json!({"session_id": "ses_01J"}))).unwrap();
    let Request::SessionSetModel(p) = absent else {
        panic!("wrong variant");
    };
    assert_eq!(
        (p.provider, p.model, p.reasoning_effort),
        (None, None, None)
    );
}

#[test]
fn compact_request_parses() {
    let Request::SessionCompact(p) = request("rpc_request_session_compact") else {
        panic!("wrong variant");
    };
    assert!(p.instructions.unwrap().contains("parser API"));
    assert_eq!(
        Method::SessionCompact.spec().idempotency,
        craft_protocol::methods::Idempotency::Keyed
    );
}

#[test]
fn result_fixtures_roundtrip() {
    let ctx: SessionContextResult = golden("session_context_result");
    assert_eq!(ctx.model_source, Some(ModelSource::Session));
    assert_eq!(ctx.compaction_threshold, Some(0.8));
    assert_eq!(ctx.last_compaction.unwrap().tokens_after, Some(9120));

    let usage: SessionUsageResult = golden("session_usage_result");
    assert_eq!(usage.by_model.len(), 1);

    let models: ModelListResult = golden("model_list_result");
    assert_eq!(models.items[0].context_window, Some(200_000));

    let files: WorkspaceListFilesResult = golden("workspace_list_files_result");
    assert_eq!(files.source, FileListingSource::Git);
    assert_eq!(files.items[0].kind, WorkspaceEntryKind::Directory);
    assert!(!files.truncated);

    let status: WorkspaceStatusResult = golden("workspace_status_result");
    assert_eq!(status.files[1].change, WorkspaceChangeKind::Renamed);

    let diff: WorkspaceDiffResult = golden("workspace_diff_result");
    assert!(diff.files[0].binary && diff.files[0].diff.is_none());
    assert!(diff.truncated);
}

#[test]
fn unknown_enum_values_degrade_to_unknown() {
    let v: WorkspaceChangeKind = serde_json::from_value(json!("exploded")).unwrap();
    assert_eq!(v, WorkspaceChangeKind::Unknown);
    let v: ModelSource = serde_json::from_value(json!("telepathy")).unwrap();
    assert_eq!(v, ModelSource::Unknown);
    // Unknown fields are ignored.
    let ctx: SessionContextResult = serde_json::from_value(json!({
        "session_id": "ses_01J", "compaction_strategy": "summarize",
        "summary_active": false, "future_field": 1
    }))
    .unwrap();
    assert!(ctx.model_id.is_none());
}

#[test]
fn access_and_idempotency_of_the_new_methods() {
    use craft_protocol::methods::{AccessRequirement as A, Idempotency as I};
    for (m, access, idem) in [
        (Method::SessionSetModel, A::Editor, I::Natural),
        (Method::SessionCompact, A::Editor, I::Keyed),
        (Method::SessionContext, A::Observer, I::ReadOnly),
        (Method::SessionUsage, A::Observer, I::ReadOnly),
        (Method::WorkspaceListFiles, A::Observer, I::ReadOnly),
        (Method::WorkspaceStatus, A::Observer, I::ReadOnly),
        (Method::WorkspaceDiff, A::Observer, I::ReadOnly),
    ] {
        let spec = m.spec();
        assert_eq!((spec.access, spec.idempotency), (access, idem), "{m}");
        assert_eq!(spec.capability, None, "{m}");
    }
}
