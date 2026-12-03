//! Golden fixtures for the PRD 04 transcript, execution, inspection, trace,
//! checkpoint, replay and governance messages. Every fixture must deserialize
//! into its wire type and serialize back to exactly the same JSON value; they are
//! the reference examples for third-party client implementers.

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use craft_protocol::dto::{
    CapturePolicy, Checkpoint, CheckpointTrigger, ContentKind, DiagnosticBundleInfo, EntityKind,
    Execution, ExecutionKind, ExecutionStatus, MessageState, ProviderInvocation, RedactionOutcome,
    ReplayComparison, ReplayManifest, ReplayMode, ReplayPolicy, SideEffectClass, TimelineEntry,
    ToolInvocation, TranscriptEntry, TranscriptEntryKind,
};
use craft_protocol::error::ErrorKind;
use craft_protocol::events::{EventEnvelope, ProviderRetryScheduledPayload, event_types};
use craft_protocol::jsonrpc::{Message, ResponsePayload};
use craft_protocol::methods::{
    DiagnosticsExportParams, Method, ProviderInvocationGetResult, Request, RetentionResult,
    TraceGetResult, TranscriptAnchor,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn load(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(format!("{name}.json"));
    let raw = std::fs::read_to_string(&path)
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
fn transcript_entry_fixtures_roundtrip() {
    let entry: TranscriptEntry = golden("transcript_entry");
    assert_eq!(entry.kind, TranscriptEntryKind::AssistantMessage);
    assert_eq!(entry.state, MessageState::Finalized);
    assert_eq!(entry.content[1].kind, ContentKind::Image);
    // A client that cannot render images shows the fallback, never nothing.
    assert_eq!(
        entry.content[1].display_text(),
        "[image: failure.png, 1280x720]"
    );
    assert!(entry.updated_sequence >= entry.sequence);

    let handoff: TranscriptEntry = golden("transcript_entry_subagent");
    assert_eq!(handoff.kind, TranscriptEntryKind::AgentHandoff);
    let child = handoff.child_agent.as_ref().unwrap();
    assert_eq!(child.agent_id.as_str(), "agt_01JCHILD");
    assert_eq!(
        handoff.handoff.as_ref().unwrap().child_status,
        Some(ExecutionStatus::Completed)
    );
    assert_eq!(
        handoff.display_text(),
        "Delegated to test-fixer: Find the root cause of the flaky test"
    );

    let partial: TranscriptEntry = golden("transcript_entry_interrupted");
    assert_eq!(partial.state, MessageState::Interrupted);
    assert!(partial.partial, "interrupted content is flagged partial");
}

#[test]
fn execution_and_timeline_fixtures_roundtrip() {
    let execution: Execution = golden("execution");
    assert_eq!(execution.kind, ExecutionKind::Retry);
    assert_eq!(
        execution.parent_execution_id.as_ref().unwrap().as_str(),
        "exn_01JEXEC"
    );
    assert!(execution.status.is_terminal());
    assert_eq!(execution.stats.as_ref().unwrap().provider_retries, 1);

    let entry: TimelineEntry = golden("timeline_entry");
    assert_eq!(
        entry.subject.as_ref().unwrap().kind,
        EntityKind::ToolInvocation
    );
    assert!(entry.links.iter().any(|l| l.kind == EntityKind::Span));
    // Ordering is by `sequence`; both clocks are carried for diagnosis only.
    assert!(entry.recorded_at.unwrap() > entry.occurred_at);
}

#[test]
fn provider_and_tool_inspection_fixtures_roundtrip() {
    let invocation: ProviderInvocation = golden("provider_invocation");
    assert_eq!(invocation.attempt, 2);
    // Reported and estimated usage stay distinct.
    assert_eq!(invocation.usage.reported.unwrap().input_tokens, 1500);
    assert_eq!(invocation.usage.estimated.unwrap().input_tokens, 1490);
    assert!(!invocation.usage.is_estimate_only());
    // Raw payloads exist but the caller holds no grant: no raw reference leaks.
    assert!(invocation.raw_captured);
    assert!(invocation.raw_request.is_none() && invocation.raw_response.is_none());

    let chain: ProviderInvocationGetResult = golden("provider_invocation_get_result");
    assert_eq!(chain.attempts.len(), 2);
    assert_eq!(
        chain.attempts[0].http_status,
        Some(529),
        "failed attempt preserved"
    );

    let tool: ToolInvocation = golden("tool_invocation");
    assert_eq!(tool.side_effect_class, SideEffectClass::SideEffecting);
    assert_eq!(tool.replay_policy, ReplayPolicy::NeverReexecute);
    assert!(!tool.replay_policy.may_reexecute());
    assert_eq!(tool.approvals.len(), 1);
    assert!(
        tool.output_ref
            .as_ref()
            .unwrap()
            .sensitivity
            .requires_raw_grant()
    );
}

#[test]
fn trace_checkpoint_and_replay_fixtures_roundtrip() {
    let trace: TraceGetResult = golden("trace_get_result");
    assert_eq!(trace.trace.span_count, 3);
    assert_eq!(trace.spans.len(), 2);
    assert_eq!(
        trace.spans[1].parent_span_id.as_ref(),
        Some(&trace.spans[0].span_id)
    );

    let checkpoint: Checkpoint = golden("checkpoint");
    assert_eq!(checkpoint.trigger, CheckpointTrigger::BeforeRiskyOperation);
    assert_eq!(checkpoint.incomplete_operations.len(), 2);

    let manifest: ReplayManifest = golden("replay_manifest");
    assert_eq!(manifest.mode, ReplayMode::ProviderReexecution);
    assert!(manifest.provider_calls_possible && !manifest.side_effects_possible);
    assert_eq!(
        manifest.provider_calls_possible,
        manifest.mode.can_call_providers()
    );
    assert_eq!(
        manifest.side_effects_possible,
        manifest.mode.can_run_tools()
    );

    let comparison: ReplayComparison = golden("replay_comparison");
    assert_eq!(comparison.divergences.len(), 2);
    assert!(!comparison.truncated);
    assert_eq!(
        comparison.total_divergences as usize,
        comparison.divergences.len()
    );
}

#[test]
fn governance_fixtures_roundtrip() {
    let policy: CapturePolicy = golden("capture_policy");
    assert!(policy.level.is_elevated());

    let retention: RetentionResult = golden("retention_result");
    assert!(retention.scope.is_consistent());
    assert!(
        retention
            .effective_retention
            .invalid_categories()
            .is_empty()
    );

    let bundle: DiagnosticBundleInfo = golden("diagnostic_bundle_info");
    assert!(
        bundle.sanitized && !bundle.includes_raw,
        "sanitized by default"
    );

    let outcome: RedactionOutcome = golden("redaction_outcome");
    assert_eq!(outcome.not_applied.len(), 1);
    assert!(!outcome.caveats.is_empty(), "limits of deletion are stated");
}

#[test]
fn debug_event_fixture_roundtrips_and_decodes_its_payload() {
    let event: EventEnvelope = golden("event_envelope_debug");
    assert_eq!(event.event_type, event_types::PROVIDER_RETRY_SCHEDULED);
    assert!(event.is_known_type());
    assert!(event.occurred_at() < event.recorded_at());
    assert_eq!(event.trace_id.as_ref().unwrap().as_str().len(), 32);
    let payload: ProviderRetryScheduledPayload = event.payload_as().unwrap();
    assert_eq!(payload.next_attempt, 2);

    // Old fixtures without the new fields still read, falling back to `timestamp`.
    let old: EventEnvelope = golden("event_envelope");
    assert_eq!(old.occurred_at(), old.timestamp);
    assert_eq!(old.recorded_at(), old.timestamp);
    assert!(old.trace_id.is_none() && old.execution_id.is_none());
}

#[test]
fn debugging_rpc_frames_roundtrip_and_type() {
    let Message::Request(raw) = golden_frame("rpc_request_transcript_get") else {
        panic!("expected request");
    };
    let Request::TranscriptGet(params) = Request::from_jsonrpc(&raw).unwrap() else {
        panic!("expected transcript.get");
    };
    assert!(matches!(
        params.anchor().unwrap(),
        TranscriptAnchor::AroundMessage(_)
    ));
    assert_eq!(params.effective_window(), 10);
    assert_eq!(params.kinds.len(), 3);
    assert_eq!(
        Method::TranscriptGet.required_capability(),
        Some("transcript.read")
    );

    let Message::Request(raw) = golden_frame("rpc_request_replay_create") else {
        panic!("expected request");
    };
    let Request::ReplayCreate(params) = Request::from_jsonrpc(&raw).unwrap() else {
        panic!("expected replay.create");
    };
    params
        .validate()
        .expect("fixture is a valid provider re-execution");
    assert_eq!(params.config.model.as_deref(), Some("gpt-5"));
    assert!(
        raw.meta.unwrap().idempotency_key.is_some(),
        "replay.create is keyed"
    );

    let Message::Request(raw) = golden_frame("rpc_request_diagnostics_export") else {
        panic!("expected request");
    };
    let Request::DiagnosticsExport(params) = Request::from_jsonrpc(&raw).unwrap() else {
        panic!("expected diagnostics.export");
    };
    params
        .validate()
        .expect("raw export with reason and level is well-formed");
    assert!(params.requires_raw_grant());
    assert!(!DiagnosticsExportParams::sanitized(params.session_id.clone()).requires_raw_grant());

    let Message::Response(response) = golden_frame("rpc_response_error_raw_payload_denied") else {
        panic!("expected response");
    };
    let ResponsePayload::Error(error) = response.payload else {
        panic!("expected error");
    };
    assert_eq!(error.code.as_i64(), -32029);
    assert_eq!(error.kind(), ErrorKind::RawPayloadAccessDenied);
    assert!(!error.is_retryable());
}
