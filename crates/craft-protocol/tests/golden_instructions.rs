//! Golden fixtures of `instructions.resolve` (WP12 T2): the request parses
//! into its typed variant, the result round-trips unchanged, and the method
//! is an observer-level read.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use craft_protocol::jsonrpc::Message;
use craft_protocol::methods::{
    AccessRequirement, Idempotency, InstructionEntryKind, InstructionScope, InstructionTrust,
    InstructionsResolveResult, Method, Request,
};
use serde_json::Value;

fn load(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(format!("{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn request_parses_into_its_variant() {
    let original = load("rpc_request_instructions_resolve");
    let Message::Request(raw) = Message::from_value(original).unwrap() else {
        panic!("not a request");
    };
    let Request::InstructionsResolve(p) = Request::from_jsonrpc(&raw).unwrap() else {
        panic!("wrong variant");
    };
    assert!(p.include_content);
    assert_eq!(p.session_id.as_str(), "ses_01JSESSION");
}

#[test]
fn result_round_trips_and_omits_absent_fields() {
    let original = load("instructions_resolve_result");
    let typed: InstructionsResolveResult = serde_json::from_value(original.clone()).unwrap();
    assert_eq!(serde_json::to_value(&typed).unwrap(), original);
    assert_eq!(typed.entries.len(), 4);
    assert_eq!(typed.entries[0].scope, InstructionScope::User);
    assert_eq!(typed.entries[0].trust, InstructionTrust::Operator);
    assert_eq!(typed.entries[2].kind, InstructionEntryKind::Import);
    assert_eq!(typed.entries[3].kind, InstructionEntryKind::PathRule);
    assert!(typed.entries[3].truncated);
    assert!(typed.entries[0].content.is_none());
    assert_eq!(typed.diagnostics[0].code, "external_import_untrusted");
}

#[test]
fn an_unknown_diagnostic_code_is_accepted() {
    let mut v = load("instructions_resolve_result");
    v["diagnostics"][0]["code"] = Value::String("from_the_future".into());
    let typed: InstructionsResolveResult = serde_json::from_value(v).unwrap();
    assert_eq!(typed.diagnostics[0].code, "from_the_future");
}

#[test]
fn the_method_is_an_observer_read() {
    let spec = Method::InstructionsResolve.spec();
    assert_eq!(spec.access, AccessRequirement::Observer);
    assert_eq!(spec.idempotency, Idempotency::ReadOnly);
    assert_eq!(Method::InstructionsResolve.as_str(), "instructions.resolve");
    assert_eq!(Method::InstructionsResolve.namespace(), "instructions");
}
