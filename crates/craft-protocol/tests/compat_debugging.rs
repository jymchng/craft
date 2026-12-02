//! Forward compatibility of the PRD 04 surface: unknown fields are ignored,
//! unknown enum values degrade to `unknown` (failing closed where it matters),
//! and records written before the additions still read.

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_protocol::capabilities::CapabilitySet;
use craft_protocol::dto::{
    ArtifactSensitivity, CaptureLevel, Checkpoint, CheckpointTrigger, CheckpointValidity,
    ContentKind, EntityKind, Execution, ExecutionKind, ExecutionStatus, MessageState,
    ProviderInvocation, ProviderInvocationStatus, ReplayManifest, ReplayMode, ReplayPolicy,
    ReplayStatus, Severity, SideEffectClass, TimelineEntry, ToolInvocation, ToolInvocationStatus,
    TranscriptEntry, TranscriptEntryKind,
};
use craft_protocol::events::EventEnvelope;
use craft_protocol::jsonrpc::Message;
use craft_protocol::methods::{
    ProviderInvocationGetResult, Request, RetentionResult, TraceGetResult,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Keys whose values are maps of a closed value type, where an extra member
/// would be a *value of the wrong type* rather than an unknown field.
const TYPED_MAPS: &[&str] = &["tool_policies"];

/// Recursively adds an unknown field to every JSON object.
fn add_unknown_fields(v: &mut Value) {
    match v {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                if !TYPED_MAPS.contains(&key.as_str()) {
                    add_unknown_fields(child);
                }
            }
            map.insert("x_future_field".into(), json!({"nested": [1, 2, 3]}));
        }
        Value::Array(items) => items.iter_mut().for_each(add_unknown_fields),
        _ => {}
    }
}

/// Free-form maps (`parameters`, `attributes`, `payload`...) legitimately keep
/// extra members, so only successful decoding is asserted, not equality.
fn tolerant<T: DeserializeOwned>(name: &str) {
    let mut value = fixture(name);
    add_unknown_fields(&mut value);
    serde_json::from_value::<T>(value)
        .unwrap_or_else(|e| panic!("{name} must ignore unknown fields: {e}"));
}

#[test]
fn unknown_fields_are_ignored_in_every_new_dto() {
    tolerant::<TranscriptEntry>("transcript_entry");
    tolerant::<TranscriptEntry>("transcript_entry_subagent");
    tolerant::<TranscriptEntry>("transcript_entry_interrupted");
    tolerant::<Execution>("execution");
    tolerant::<ProviderInvocation>("provider_invocation");
    tolerant::<ProviderInvocationGetResult>("provider_invocation_get_result");
    tolerant::<ToolInvocation>("tool_invocation");
    tolerant::<TraceGetResult>("trace_get_result");
    tolerant::<Checkpoint>("checkpoint");
    tolerant::<ReplayManifest>("replay_manifest");
    tolerant::<craft_protocol::dto::ReplayComparison>("replay_comparison");
    tolerant::<TimelineEntry>("timeline_entry");
    tolerant::<craft_protocol::dto::CapturePolicy>("capture_policy");
    tolerant::<RetentionResult>("retention_result");
    tolerant::<craft_protocol::dto::DiagnosticBundleInfo>("diagnostic_bundle_info");
    tolerant::<craft_protocol::dto::RedactionOutcome>("redaction_outcome");
    tolerant::<EventEnvelope>("event_envelope_debug");
}

#[test]
fn unknown_fields_are_ignored_in_new_request_params() {
    for name in [
        "rpc_request_transcript_get",
        "rpc_request_replay_create",
        "rpc_request_diagnostics_export",
    ] {
        let mut frame = fixture(name);
        add_unknown_fields(&mut frame);
        let Message::Request(req) = Message::from_value(frame).unwrap() else {
            panic!("{name}: expected request");
        };
        Request::from_jsonrpc(&req)
            .unwrap_or_else(|e| panic!("{name}: typed params must tolerate extra fields: {e:?}"));
    }
}

fn with(name: &str, pointer: &str, value: Value) -> Value {
    let mut v = fixture(name);
    *v.pointer_mut(pointer)
        .unwrap_or_else(|| panic!("{name} has no {pointer}")) = value;
    v
}

#[test]
fn unknown_enum_values_degrade_to_unknown() {
    let quantum = || json!("quantum");

    let e: TranscriptEntry =
        serde_json::from_value(with("transcript_entry", "/kind", quantum())).unwrap();
    assert_eq!(e.kind, TranscriptEntryKind::Unknown);
    let e: TranscriptEntry =
        serde_json::from_value(with("transcript_entry", "/state", quantum())).unwrap();
    assert_eq!(e.state, MessageState::Unknown);
    assert!(
        !e.state.is_in_progress(),
        "unknown state is not assumed to stream"
    );

    // An unknown content part still renders through its fallback text.
    let e: TranscriptEntry =
        serde_json::from_value(with("transcript_entry", "/content/1/kind", quantum())).unwrap();
    assert_eq!(e.content[1].kind, ContentKind::Unknown);
    assert_eq!(
        e.content[1].display_text(),
        "[image: failure.png, 1280x720]"
    );

    let x: Execution = serde_json::from_value(with("execution", "/kind", quantum())).unwrap();
    assert_eq!(x.kind, ExecutionKind::Unknown);
    let x: Execution = serde_json::from_value(with("execution", "/status", quantum())).unwrap();
    assert_eq!(x.status, ExecutionStatus::Unknown);
    assert!(!x.status.is_terminal());

    let p: ProviderInvocation =
        serde_json::from_value(with("provider_invocation", "/status", quantum())).unwrap();
    assert_eq!(p.status, ProviderInvocationStatus::Unknown);

    let t: ToolInvocation =
        serde_json::from_value(with("tool_invocation", "/status", quantum())).unwrap();
    assert_eq!(t.status, ToolInvocationStatus::Unknown);
    let t: ToolInvocation =
        serde_json::from_value(with("tool_invocation", "/replay_policy", quantum())).unwrap();
    assert_eq!(t.replay_policy, ReplayPolicy::Unknown);
    assert!(
        !t.replay_policy.may_reexecute(),
        "unknown policy never re-executes"
    );
    let t: ToolInvocation =
        serde_json::from_value(with("tool_invocation", "/side_effect_class", quantum())).unwrap();
    assert_eq!(t.side_effect_class, SideEffectClass::Unknown);
    let t: ToolInvocation = serde_json::from_value(with(
        "tool_invocation",
        "/output_ref/sensitivity",
        quantum(),
    ))
    .unwrap();
    assert_eq!(
        t.output_ref.unwrap().sensitivity,
        ArtifactSensitivity::Unknown
    );

    let c: Checkpoint = serde_json::from_value(with("checkpoint", "/trigger", quantum())).unwrap();
    assert_eq!(c.trigger, CheckpointTrigger::Unknown);
    let c: Checkpoint = serde_json::from_value(with("checkpoint", "/validity", quantum())).unwrap();
    assert_eq!(c.validity, CheckpointValidity::Unknown);

    let r: ReplayManifest =
        serde_json::from_value(with("replay_manifest", "/mode", quantum())).unwrap();
    assert_eq!(r.mode, ReplayMode::Unknown);
    let r: ReplayManifest =
        serde_json::from_value(with("replay_manifest", "/status", quantum())).unwrap();
    assert_eq!(r.status, ReplayStatus::Unknown);
    assert!(!r.status.is_terminal());

    let tl: TimelineEntry =
        serde_json::from_value(with("timeline_entry", "/severity", quantum())).unwrap();
    assert_eq!(tl.severity, Severity::Unknown);
    let tl: TimelineEntry =
        serde_json::from_value(with("timeline_entry", "/subject/kind", quantum())).unwrap();
    assert_eq!(tl.subject.unwrap().kind, EntityKind::Unknown);

    let p: craft_protocol::dto::CapturePolicy =
        serde_json::from_value(with("capture_policy", "/level", quantum())).unwrap();
    assert_eq!(p.level, CaptureLevel::Unknown);
    assert!(p.level.is_elevated(), "unknown capture level fails closed");
}

#[test]
fn unknown_event_types_in_the_new_namespaces_pass_every_filter() {
    let mut event = fixture("event_envelope_debug");
    event["event_type"] = json!("replay.teleported");
    let e: EventEnvelope = serde_json::from_value(event).unwrap();
    assert!(!e.is_known_type());
    // Additive evolution: a client without capabilities still accepts types it
    // does not know and skips them while keeping its cursor moving.
    assert!(CapabilitySet::new().accepts_event_type(&e.event_type));
}

#[test]
fn records_written_before_the_additions_still_read() {
    // Pre-PRD 04 envelope: only `timestamp`.
    let old: EventEnvelope = serde_json::from_value(fixture("event_envelope")).unwrap();
    assert_eq!(old.recorded_at(), old.timestamp);
    assert_eq!(old.occurred_at(), old.timestamp);

    // A minimal DTO from a sparse producer: schema_version and all optional
    // fields absent.
    let minimal: TranscriptEntry = serde_json::from_value(json!({
        "id": "msg_1", "session_id": "ses_01J", "kind": "user_message", "state": "finalized",
        "sequence": 1, "updated_sequence": 1, "created_at": "2026-12-01T10:00:00Z"
    }))
    .unwrap();
    assert_eq!(minimal.schema_version, 1);
    assert!(minimal.content.is_empty() && !minimal.partial);

    let sparse_tool: ToolInvocation = serde_json::from_value(json!({
        "id": "tli_1", "session_id": "ses_01J", "execution_id": "exn_1",
        "tool_name": "read_file", "status": "completed"
    }))
    .unwrap();
    assert_eq!(sparse_tool.schema_version, 1);
    assert!(sparse_tool.approvals.is_empty());
}
