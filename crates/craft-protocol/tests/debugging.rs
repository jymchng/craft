//! Behavioural tests of the PRD 04 debugging, transcript, replay and governance
//! surface: registry metadata, validation helpers, capability gating, filters
//! and fallbacks.

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use craft_protocol::capabilities::{
    Capability, CapabilitySet, ServerCapabilities, ServerLimits, event_type_requirement, grants,
    names, require_capability,
};
use craft_protocol::dto::{
    ArtifactRef, ArtifactSensitivity, CaptureLevel, ContentKind, ContentPart, EntityKind,
    EntityRef, GovernanceScope, GovernanceScopeRef, MessageState, RedactionMode, RedactionTarget,
    RedactionTargetKind, ReplayConfig, ReplayManifest, ReplayMode, ReplayPolicy, ReplaySource,
    RetentionPolicy, RetentionRule, Severity, SideEffectClass, TimelineEntry, TimelineFilter,
    ToolInvocation, TranscriptEntry, TranscriptEntryKind,
};
use craft_protocol::error::{ErrorCode, ErrorKind};
use craft_protocol::events::{EventEnvelope, event_types};
use craft_protocol::ids::{
    ArtifactId, ExecutionId, ProjectId, ReplayId, SessionId, SpanId, ToolInvocationId, TraceId,
};
use craft_protocol::methods::{
    AccessRequirement, ArtifactReadParams, DiagnosticsExportParams, Idempotency,
    MAX_ARTIFACT_READ_BYTES, Method, RedactionRequestParams, ReplayCreateParams, ReplayStartParams,
    Request, RetentionSetParams, TranscriptAnchor, TranscriptAnchorError, TranscriptGetParams,
};
use craft_protocol::version::VersionRange;
use serde_json::json;

fn sid() -> SessionId {
    "ses_01J".parse().unwrap()
}

fn exec(id: &str) -> ExecutionId {
    id.parse().unwrap()
}

fn ts(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

// ---- registry ---------------------------------------------------------------

const NEW_METHODS: &[&str] = &[
    "transcript.get",
    "transcript.get_message",
    "execution.list",
    "execution.get",
    "execution.timeline",
    "provider_invocation.list",
    "provider_invocation.get",
    "tool_invocation.list",
    "tool_invocation.get",
    "trace.get",
    "span.get",
    "checkpoint.list",
    "checkpoint.get",
    "checkpoint.create",
    "replay.create",
    "replay.get",
    "replay.timeline",
    "replay.start",
    "replay.cancel",
    "replay.compare",
    "diagnostics.export",
    "artifact.read",
    "retention.get",
    "retention.set",
    "redaction.request",
];

#[test]
fn registry_counts_and_dispatch_for_the_new_methods() {
    // 87 base methods, the PRD 04 additions, the 7 session-control and
    // workspace-view methods (see golden_session_controls.rs), the approval
    // additions (`session.set_permission_mode`, `permission.list_policies`),
    // the 3 checkpoint-and-rewind methods (ADR 0021), `auth.token.list`, the
    // 6 agent-hub methods (see golden_hub.rs, ADR 0022),
    // `agent.definitions.list`, the 3 background-work methods, the 3
    // messaging methods (WP11, ADR 0023), `instructions.resolve`, the 11
    // agentic memory methods (WP12) and the 2 configuration-profile methods
    // (`profile.list`, `session.set_profile`, ADR 0031).
    let background = ["monitor.list", "monitor.stop", "tool.background"];
    let messaging = [
        "session.peers",
        "session.message.send",
        "session.notify_when_idle",
    ];
    for name in background
        .iter()
        .chain(&messaging)
        .chain(&["instructions.resolve"])
    {
        assert!(name.parse::<Method>().is_ok(), "{name}");
    }
    let memory = Method::ALL
        .iter()
        .filter(|m| m.namespace() == "memory")
        .count();
    assert_eq!(memory, 11);
    assert_eq!(
        Method::ALL.len(),
        87 + NEW_METHODS.len()
            + 7
            + 2
            + 3
            + 1
            + 6
            + 1
            + background.len()
            + messaging.len()
            + 1
            + memory
            + 2
    );
    for name in NEW_METHODS {
        let method: Method = name.parse().unwrap();
        assert_eq!(method.as_str(), *name);
        // Empty params either parse or are an invalid_params error, never
        // method_not_found.
        if let Err(err) = Request::parse(name, Some(json!({}))) {
            assert_eq!(err.code.as_i64(), -32602, "{name}");
        }
    }
}

#[test]
fn debugging_methods_need_authentication_and_the_right_idempotency() {
    for name in NEW_METHODS {
        let spec = name.parse::<Method>().unwrap().spec();
        assert!(spec.requires_auth(), "{name} must not be public");
    }
    for name in [
        "replay.create",
        "replay.start",
        "checkpoint.create",
        "diagnostics.export",
    ] {
        assert_eq!(
            name.parse::<Method>().unwrap().spec().idempotency,
            Idempotency::Keyed,
            "{name} starts work or creates a resource"
        );
    }
    for name in ["replay.cancel", "retention.set", "redaction.request"] {
        assert!(
            name.parse::<Method>()
                .unwrap()
                .spec()
                .idempotency
                .safe_to_retry_without_key(),
            "{name}"
        );
    }
    // Destructive governance needs ownership; mutating replays needs editor.
    for (name, access) in [
        ("redaction.request", AccessRequirement::Owner),
        ("retention.set", AccessRequirement::Owner),
        ("replay.create", AccessRequirement::Editor),
        ("replay.start", AccessRequirement::Editor),
        ("checkpoint.create", AccessRequirement::Editor),
        ("artifact.read", AccessRequirement::Observer),
    ] {
        assert_eq!(
            name.parse::<Method>().unwrap().spec().access,
            access,
            "{name}"
        );
    }
}

#[test]
fn every_debugging_method_is_gated_by_the_documented_capability() {
    let expected: &[(&str, Option<&str>)] = &[
        ("transcript.get", Some("transcript.read")),
        ("transcript.get_message", Some("transcript.read")),
        ("execution.list", Some("transcript.read")),
        ("execution.get", Some("transcript.read")),
        ("execution.timeline", Some("debug.inspect")),
        ("provider_invocation.get", Some("debug.inspect")),
        ("tool_invocation.list", Some("debug.inspect")),
        ("checkpoint.create", Some("debug.inspect")),
        ("trace.get", Some("trace.read")),
        ("span.get", Some("trace.read")),
        ("replay.create", Some("replay.create")),
        ("replay.start", Some("replay.run")),
        ("replay.cancel", Some("replay.run")),
        ("replay.compare", Some("debug.inspect")),
        ("artifact.read", Some("artifact.read")),
        ("diagnostics.export", Some("diagnostics.export")),
        ("retention.set", None),
        ("redaction.request", None),
        ("session.get", None),
        ("turn.start", None),
    ];
    for (name, cap) in expected {
        let method: Method = name.parse().unwrap();
        assert_eq!(method.required_capability(), *cap, "{name}");
        assert_eq!(method.spec().capability, *cap, "{name}");
    }
    // No method needs a capability the registry of names does not define.
    for method in Method::ALL {
        if let Some(cap) = method.required_capability() {
            assert!(
                names::ALL.contains(&cap),
                "{method} needs unknown capability {cap}"
            );
        }
    }
}

#[test]
fn capability_negotiation_hides_and_rejects_gated_methods() {
    let basic = CapabilitySet::try_from_names([names::SESSION_ATTACH]).unwrap();
    assert!(basic.allows_method(Method::SessionGet));
    assert!(!basic.allows_method(Method::TranscriptGet));
    assert!(!basic.available_methods().contains(&"replay.start"));

    let err = require_capability(Method::ReplayStart, &basic).unwrap_err();
    assert_eq!(err.code.as_i64(), -32009);
    let details = err.error_data().unwrap().details.unwrap();
    assert_eq!(details["missing"], json!(["replay.run"]));
    assert_eq!(details["method"], json!("replay.start"));
    require_capability(Method::SessionGet, &basic).unwrap();

    let debugger = CapabilitySet::try_from_names([
        names::TRANSCRIPT_READ,
        names::DEBUG_INSPECT,
        names::REPLAY_CREATE,
        names::REPLAY_RUN,
        names::ARTIFACT_READ,
        names::TRACE_READ,
        names::DIAGNOSTICS_EXPORT,
    ])
    .unwrap();
    for name in NEW_METHODS {
        let method: Method = name.parse().unwrap();
        assert!(debugger.allows_method(method), "{name}");
        require_capability(method, &debugger).unwrap();
    }
    assert_eq!(
        debugger.available_methods().len(),
        Method::ALL.len(),
        "all seven capabilities unlock every method"
    );
}

fn server_caps(features: &[&str], methods: &[&str]) -> ServerCapabilities {
    ServerCapabilities {
        protocol: VersionRange::current(),
        server_version: "0.1.0".into(),
        features: CapabilitySet::try_from_names(features.iter().copied()).unwrap(),
        methods: methods.iter().map(|m| (*m).to_owned()).collect(),
        event_types: Vec::new(),
        transports: Vec::new(),
        limits: ServerLimits::default(),
        deprecations: Vec::new(),
    }
}

#[test]
fn server_capabilities_know_which_methods_they_offer() {
    let caps = server_caps(&[names::DEBUG_INSPECT], &[]);
    assert!(caps.offers_debugging());
    assert!(caps.offers_method(Method::ExecutionTimeline));
    assert!(
        !caps.offers_method(Method::ReplayStart),
        "replay.run not offered"
    );
    // An enumerated list narrows further.
    let narrow = server_caps(&[names::DEBUG_INSPECT], &["execution.timeline"]);
    assert!(narrow.offers_method(Method::ExecutionTimeline));
    assert!(!narrow.offers_method(Method::CheckpointList));
    assert!(!server_caps(&[], &[]).offers_debugging());
}

#[test]
fn fine_grained_events_are_withheld_from_clients_without_the_capability() {
    let plain = CapabilitySet::try_from_names([names::SESSION_SUBSCRIBE]).unwrap();
    let debugger =
        CapabilitySet::try_from_names([names::DEBUG_INSPECT, names::TRANSCRIPT_READ]).unwrap();
    for ty in [
        event_types::PROVIDER_REQUEST_PREPARED,
        event_types::PROVIDER_REQUEST_SENT,
        event_types::PROVIDER_FIRST_TOKEN,
        event_types::PROVIDER_RETRY_SCHEDULED,
        event_types::PERMISSION_EVALUATED,
        event_types::WORKER_LEASE_RENEWED,
        event_types::WORKER_LOST,
        event_types::CHECKPOINT_CREATED,
        event_types::REPLAY_DIVERGED,
        event_types::MESSAGE_FINALIZED,
    ] {
        assert!(!plain.accepts_event_type(ty), "{ty} should be withheld");
        assert!(debugger.accepts_event_type(ty), "{ty} should be delivered");
    }
    // Lifecycle events every client can show are not gated.
    for ty in [
        event_types::EXECUTION_STARTED,
        event_types::EXECUTION_FAILED,
        event_types::PROVIDER_INVOCATION_FAILED,
        event_types::TOOL_EXECUTION_CANCELLED,
    ] {
        assert!(plain.accepts_event_type(ty), "{ty}");
        assert_eq!(event_type_requirement(ty), None);
    }
    assert!(plain.excluded_event_types().contains(&"worker.assigned"));
    // Every gated type names a defined capability.
    for ty in event_types::ALL {
        if let Some(cap) = event_type_requirement(ty) {
            assert!(names::ALL.contains(&cap), "{ty} -> {cap}");
        }
    }
}

#[test]
fn background_work_events_reach_every_subscriber() {
    // Durable state events of background work (WP5): no capability gates
    // them. `monitor.output` is a durable, rate-limited batch, not a live
    // stream chunk, so it does not need `streaming` (unlike `process.output`).
    let plain = CapabilitySet::try_from_names([names::SESSION_SUBSCRIBE]).unwrap();
    for ty in [
        event_types::PROCESS_BACKGROUNDED,
        event_types::MONITOR_STARTED,
        event_types::MONITOR_OUTPUT,
        event_types::MONITOR_ENDED,
    ] {
        assert!(event_types::is_known(ty), "{ty}");
        assert_eq!(event_type_requirement(ty), None, "{ty}");
        assert!(plain.accepts_event_type(ty), "{ty}");
        assert!(!plain.excluded_event_types().contains(&ty), "{ty}");
    }
    assert_eq!(
        event_type_requirement(event_types::PROCESS_OUTPUT),
        Some(names::STREAMING)
    );
    assert_eq!(
        event_types::category(event_types::PROCESS_BACKGROUNDED),
        Some("process")
    );
    assert_eq!(
        event_types::category(event_types::MONITOR_OUTPUT),
        Some("monitor")
    );
    assert!(event_types::is_terminal(event_types::MONITOR_ENDED));
    for ty in [
        event_types::PROCESS_BACKGROUNDED,
        event_types::MONITOR_STARTED,
        event_types::MONITOR_OUTPUT,
    ] {
        assert!(!event_types::is_terminal(ty), "{ty}");
    }
}

#[test]
fn event_catalog_is_unique_well_formed_and_categorized() {
    let unique: BTreeSet<&&str> = event_types::ALL.iter().collect();
    assert_eq!(unique.len(), event_types::ALL.len());
    // PRD 01, PRD 04, then craft additions (`session.permission_mode.changed`,
    // then `session.rewound`, `files.restored`, `snapshot.pruned`, then the 4
    // background-work types, the 4 messaging events of WP11 and the 7
    // `memory.*` events of WP12).
    assert_eq!(event_types::ALL.len(), 50 + 35 + 1 + 3 + 4 + 4 + 7);
    for ty in event_types::ALL {
        assert!(event_types::category(ty).is_some(), "{ty}");
        assert_eq!(*ty, ty.to_ascii_lowercase());
    }
    assert_eq!(
        event_types::category("provider.invocation.started"),
        Some("provider")
    );
    assert!(event_types::is_terminal(event_types::EXECUTION_COMPLETED));
    assert!(event_types::is_terminal(
        event_types::PROVIDER_INVOCATION_CANCELLED
    ));
    assert!(event_types::is_terminal(event_types::MESSAGE_FINALIZED));
    assert!(!event_types::is_terminal(event_types::EXECUTION_STARTED));
    assert!(!event_types::is_terminal(event_types::REPLAY_DIVERGED));
}

#[test]
fn well_known_capability_names_are_valid_and_unique() {
    let unique: BTreeSet<&&str> = names::ALL.iter().collect();
    assert_eq!(unique.len(), names::ALL.len());
    for name in names::ALL {
        assert!(Capability::new(*name).is_ok(), "{name}");
    }
    assert_eq!(
        &names::ALL[names::ALL.len() - 7..],
        &[
            "transcript.read",
            "debug.inspect",
            "replay.create",
            "replay.run",
            "artifact.read",
            "diagnostics.export",
            "trace.read",
        ]
    );
    assert_eq!(grants::RAW_PAYLOAD_READ, "raw_payload.read");
    assert!(
        !names::ALL.contains(&grants::RAW_PAYLOAD_READ),
        "never negotiated"
    );
}

// ---- errors -----------------------------------------------------------------

#[test]
fn new_error_codes_are_appended_in_the_craft_range() {
    for (code, n, kind, name) in [
        (
            ErrorCode::ReplayNotAllowed,
            -32028,
            ErrorKind::ReplayNotAllowed,
            "replay_not_allowed",
        ),
        (
            ErrorCode::RawPayloadAccessDenied,
            -32029,
            ErrorKind::RawPayloadAccessDenied,
            "raw_payload_access_denied",
        ),
        (
            ErrorCode::ArtifactUnavailable,
            -32030,
            ErrorKind::ArtifactUnavailable,
            "artifact_unavailable",
        ),
    ] {
        assert_eq!(code.as_i64(), n);
        assert_eq!(ErrorCode::from_i64(n), code);
        assert_eq!(code.kind(), kind);
        assert_eq!(kind.default_code(), code);
        assert_eq!(code.name(), name);
        assert!(!kind.default_retryable());
        assert_eq!(serde_json::to_value(kind).unwrap(), json!(name));
        assert!((-32039..=-32020).contains(&n), "subsystem range");
        let back: ErrorKind = serde_json::from_value(json!(name)).unwrap();
        assert_eq!(back, kind);
    }
}

// ---- transcript -------------------------------------------------------------

#[test]
fn transcript_anchors_are_mutually_exclusive() {
    let base = TranscriptGetParams::new(sid());
    assert_eq!(base.anchor().unwrap(), TranscriptAnchor::Start);

    let mut p = base.clone();
    p.after_sequence = Some(10);
    assert_eq!(p.anchor().unwrap(), TranscriptAnchor::After(10));

    let mut p = base.clone();
    p.latest = true;
    assert_eq!(p.anchor().unwrap(), TranscriptAnchor::Latest);

    let mut p = base.clone();
    p.from_sequence = Some(5);
    assert_eq!(
        p.anchor().unwrap(),
        TranscriptAnchor::Range { from: 5, to: None }
    );
    p.to_sequence = Some(9);
    assert_eq!(
        p.anchor().unwrap(),
        TranscriptAnchor::Range {
            from: 5,
            to: Some(9)
        }
    );
    p.to_sequence = Some(2);
    assert_eq!(
        p.anchor().unwrap_err(),
        TranscriptAnchorError::InvertedRange { from: 5, to: 2 }
    );

    let mut p = base.clone();
    p.around_message_id = Some("msg_1".parse().unwrap());
    assert!(matches!(
        p.anchor().unwrap(),
        TranscriptAnchor::AroundMessage(_)
    ));
    p.around_event_id = Some("evt_1".parse().unwrap());
    assert_eq!(p.anchor().unwrap_err(), TranscriptAnchorError::Conflict);

    let mut p = base;
    p.latest = true;
    p.after_sequence = Some(1);
    assert_eq!(p.anchor().unwrap_err(), TranscriptAnchorError::Conflict);
}

#[test]
fn transcript_params_wire_shape_is_flat_and_minimal() {
    let mut p = TranscriptGetParams::new(sid());
    p.latest = true;
    p.page.limit = Some(20);
    assert_eq!(
        serde_json::to_value(&p).unwrap(),
        json!({"session_id": "ses_01J", "latest": true, "limit": 20})
    );
    let back: TranscriptGetParams = serde_json::from_value(
        json!({"session_id": "ses_01J", "after_sequence": 7, "cursor": "abc"}),
    )
    .unwrap();
    assert_eq!(back.anchor().unwrap(), TranscriptAnchor::After(7));
    assert_eq!(back.page.cursor.as_deref(), Some("abc"));
    assert_eq!(back.effective_window(), 25);
}

fn entry(state: MessageState, content: &[ContentPart], fallback: Option<&str>) -> TranscriptEntry {
    serde_json::from_value(json!({
        "id": "msg_1", "session_id": "ses_01J", "kind": "assistant_message",
        "state": serde_json::to_value(state).unwrap(),
        "sequence": 4, "updated_sequence": 4,
        "content": serde_json::to_value(content).unwrap(),
        "fallback_text": fallback,
        "created_at": "2026-12-01T10:00:00Z"
    }))
    .unwrap()
}

#[test]
fn display_text_never_fails_for_any_modality() {
    let image = ContentPart {
        kind: ContentKind::Image,
        text: None,
        data: None,
        artifact: Some(ArtifactRef::new(ArtifactId::new("art_9").unwrap())),
        fallback_text: None,
    };
    // No fallback and no name: a placeholder that still identifies the artifact.
    assert_eq!(image.display_text(), "[image: art_9]");
    let mut named = image.clone();
    named.artifact.as_mut().unwrap().name = Some("a.png".into());
    assert_eq!(named.display_text(), "[image: a.png]");
    named.fallback_text = Some("[screenshot of the failing test]".into());
    assert_eq!(named.display_text(), "[screenshot of the failing test]");

    let e = entry(
        MessageState::Finalized,
        &[ContentPart::text("hi"), image],
        None,
    );
    assert_eq!(e.display_text(), "hi\n[image: art_9]");

    let empty = entry(MessageState::Created, &[], None);
    assert_eq!(empty.display_text(), "[assistant_message]");
    let fb = entry(MessageState::Finalized, &[], Some("summary"));
    assert_eq!(fb.display_text(), "summary");
    let redacted = entry(MessageState::Redacted, &[ContentPart::text("secret")], None);
    assert_eq!(
        redacted.display_text(),
        "[redacted]",
        "redaction wins over leftover content"
    );
}

#[test]
fn message_lifecycle_states_and_entry_kinds_are_complete() {
    // 15 from PRD 04 section 5.2, plus `session_message` (WP11).
    assert_eq!(
        TranscriptEntryKind::KNOWN.len(),
        16,
        "PRD 04 section 5.2 + WP11"
    );
    for k in [
        "user_message",
        "assistant_message",
        "system_message",
        "developer_message",
        "tool_call",
        "tool_result",
        "agent_handoff",
        "subagent_activity",
        "approval_request",
        "approval_result",
        "execution_status",
        "error",
        "retry",
        "checkpoint",
        "replay_annotation",
    ] {
        let kind: TranscriptEntryKind = serde_json::from_value(json!(k)).unwrap();
        assert_ne!(kind, TranscriptEntryKind::Unknown, "{k}");
    }
    assert_eq!(MessageState::KNOWN.len(), 6, "PRD 04 section 5.3");
    assert!(MessageState::Streaming.is_in_progress());
    assert!(!MessageState::Finalized.is_in_progress());
    assert!(!MessageState::Interrupted.is_in_progress());
}

// ---- replay -----------------------------------------------------------------

fn replay_params(mode: ReplayMode) -> ReplayCreateParams {
    ReplayCreateParams {
        session_id: sid(),
        mode,
        source: ReplaySource {
            execution_id: Some(exec("exn_1")),
            checkpoint_id: None,
            event_sequence: None,
        },
        config: ReplayConfig::default(),
        label: None,
    }
}

#[test]
fn replay_modes_state_what_they_may_do() {
    use ReplayMode::{
        Branch, Comparative, DeterministicSimulation, Inspection, ProviderReexecution,
        ToolReexecution, Unknown,
    };
    let matrix = [
        (Inspection, false, false, false),
        (DeterministicSimulation, false, false, true),
        (ProviderReexecution, true, false, true),
        (ToolReexecution, false, true, true),
        (Branch, true, true, true),
        (Comparative, false, false, false),
    ];
    for (mode, providers, tools, creates) in matrix {
        assert_eq!(mode.can_call_providers(), providers, "{mode}");
        assert_eq!(mode.can_run_tools(), tools, "{mode}");
        assert_eq!(mode.creates_execution(), creates, "{mode}");
    }
    assert_eq!(ReplayMode::KNOWN.len(), 6, "PRD 04 section 11.1");
    // Unknown modes fail closed: assumed able to call providers and run tools.
    assert!(Unknown.can_call_providers() && Unknown.can_run_tools());
}

#[test]
fn replay_create_rejects_inapplicable_overrides_instead_of_ignoring_them() {
    // A plain inspection or simulation is valid and needs no overrides.
    replay_params(ReplayMode::Inspection).validate().unwrap();
    replay_params(ReplayMode::DeterministicSimulation)
        .validate()
        .unwrap();

    // Model override is meaningless without provider calls.
    let mut p = replay_params(ReplayMode::DeterministicSimulation);
    p.config.model = Some("gpt-5".into());
    let err = p.validate().unwrap_err();
    assert_eq!(err.code.as_i64(), -32003, "validation");
    assert_eq!(err.kind(), ErrorKind::Validation);

    // Provider re-execution accepts provider overrides, rejects tool policies.
    let mut p = replay_params(ReplayMode::ProviderReexecution);
    p.config.provider = Some("openai".into());
    p.config.model = Some("gpt-5".into());
    p.config.parameters.insert("temperature".into(), json!(0.0));
    p.validate().unwrap();
    p.config
        .tool_policies
        .insert("run_command".into(), ReplayPolicy::ReexecuteWithApproval);
    assert!(p.validate().is_err());

    // Tool re-execution accepts tool policy and side-effect acknowledgement only.
    let mut p = replay_params(ReplayMode::ToolReexecution);
    p.config.allow_side_effects = true;
    p.config
        .approved_tool_invocations
        .push(ToolInvocationId::new("tli_1").unwrap());
    p.validate().unwrap();
    p.config.model = Some("x".into());
    assert!(p.validate().is_err());

    // Missing source.
    let mut p = replay_params(ReplayMode::Inspection);
    p.source = ReplaySource::default();
    assert!(p.validate().is_err());

    // Unknown mode.
    assert!(replay_params(ReplayMode::Unknown).validate().is_err());
}

#[test]
fn branch_and_comparative_replays_need_their_inputs() {
    let mut branch = replay_params(ReplayMode::Branch);
    assert!(
        branch.validate().is_err(),
        "execution alone is not a branch point"
    );
    branch.source.event_sequence = Some(120);
    branch.validate().unwrap();
    branch.source.event_sequence = None;
    branch.source.checkpoint_id = Some("chk_1".parse().unwrap());
    branch.validate().unwrap();

    let mut cmp = replay_params(ReplayMode::Comparative);
    assert!(cmp.validate().is_err());
    cmp.config.compare_with_execution_id = Some(exec("exn_2"));
    cmp.validate().unwrap();
    // The comparison target means nothing in other modes.
    let mut other = replay_params(ReplayMode::Inspection);
    other.config.compare_with_execution_id = Some(exec("exn_2"));
    assert!(other.validate().is_err());
}

fn manifest(side_effects: bool) -> ReplayManifest {
    serde_json::from_value(json!({
        "id": "rpl_1", "session_id": "ses_01J", "mode": "tool_reexecution", "status": "created",
        "source": {"execution_id": "exn_1"}, "config": {},
        "provider_calls_possible": false, "side_effects_possible": side_effects,
        "created_at": "2026-12-01T10:00:00Z"
    }))
    .unwrap()
}

#[test]
fn starting_a_side_effecting_replay_needs_explicit_confirmation() {
    let start = |confirm| ReplayStartParams {
        replay_id: ReplayId::new("rpl_1").unwrap(),
        confirm_side_effects: confirm,
    };
    start(false).check_confirmation(&manifest(false)).unwrap();
    start(true).check_confirmation(&manifest(true)).unwrap();
    let err = start(false)
        .check_confirmation(&manifest(true))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ReplayNotAllowed);
    assert_eq!(err.kind(), ErrorKind::ReplayNotAllowed);
    assert!(
        err.error_data()
            .unwrap()
            .details
            .unwrap()
            .to_string()
            .contains("side_effects_not_confirmed")
    );
}

#[test]
fn unreplayable_tools_default_to_recorded_results() {
    // Fail closed: unknown policies and unclassified effects never re-execute.
    assert!(!ReplayPolicy::Unknown.may_reexecute());
    assert!(!ReplayPolicy::ReplayRecordedResult.may_reexecute());
    assert!(!ReplayPolicy::NeverReexecute.may_reexecute());
    assert!(ReplayPolicy::ReexecuteReadOnly.may_reexecute());
    let tool: ToolInvocation = serde_json::from_value(json!({
        "id": "tli_1", "session_id": "ses_01J", "execution_id": "exn_1",
        "tool_name": "mystery", "status": "completed"
    }))
    .unwrap();
    assert_eq!(tool.replay_policy, ReplayPolicy::ReplayRecordedResult);
    assert_eq!(tool.side_effect_class, SideEffectClass::UnknownEffects);
}

// ---- governance --------------------------------------------------------------

#[test]
fn artifact_reads_are_bounded() {
    let mut p = ArtifactReadParams {
        artifact_id: ArtifactId::new("art_1").unwrap(),
        offset: None,
        length: None,
        encoding: None,
        reason: None,
    };
    assert_eq!(p.effective_length(), 64 * 1024);
    p.length = Some(u64::MAX);
    assert_eq!(
        p.effective_length(),
        MAX_ARTIFACT_READ_BYTES,
        "no unbounded retrieval"
    );
    p.length = Some(0);
    assert_eq!(p.effective_length(), 1);
}

#[test]
fn artifact_sensitivity_decides_the_grant() {
    assert!(!ArtifactSensitivity::Standard.requires_raw_grant());
    assert!(ArtifactSensitivity::Diagnostic.requires_raw_grant());
    assert!(ArtifactSensitivity::Raw.requires_raw_grant());
    assert!(
        ArtifactSensitivity::Unknown.requires_raw_grant(),
        "fail closed"
    );
    // An unavailable ref still round-trips with its flag.
    let mut r = ArtifactRef::new(ArtifactId::new("art_1").unwrap());
    r.available = false;
    r.redacted = true;
    let back: ArtifactRef = serde_json::from_value(serde_json::to_value(&r).unwrap()).unwrap();
    assert!(!back.available && back.redacted);
    let minimal =
        serde_json::to_value(ArtifactRef::new(ArtifactId::new("art_1").unwrap())).unwrap();
    assert_eq!(
        minimal,
        json!({"artifact_id": "art_1", "sensitivity": "standard"})
    );
}

#[test]
fn diagnostics_export_is_sanitized_by_default_and_raw_is_explicit() {
    let p = DiagnosticsExportParams::sanitized(sid());
    p.validate().unwrap();
    assert!(!p.requires_raw_grant());
    assert_eq!(
        serde_json::to_value(&p).unwrap(),
        json!({"session_id": "ses_01J"})
    );

    let mut p = DiagnosticsExportParams::sanitized(sid());
    p.capture_level = Some(CaptureLevel::Standard);
    assert!(!p.requires_raw_grant());
    p.capture_level = Some(CaptureLevel::Diagnostic);
    assert!(
        p.requires_raw_grant(),
        "diagnostic capture needs the elevated grant"
    );
    p.validate().unwrap();

    p.include_raw = true;
    assert!(p.validate().is_err(), "include_raw needs a reason");
    p.reason = Some("   ".into());
    assert!(p.validate().is_err(), "blank reason");
    p.reason = Some("investigating provider 529s".into());
    p.validate().unwrap();
    p.capture_level = Some(CaptureLevel::Standard);
    assert!(
        p.validate().is_err(),
        "include_raw needs capture_level diagnostic"
    );

    let mut p = DiagnosticsExportParams::sanitized(sid());
    p.from_sequence = Some(9);
    p.through_sequence = Some(3);
    assert!(p.validate().is_err());
}

#[test]
fn retention_policies_validate_scope_and_rules() {
    assert!(RetentionRule::days(30).is_valid());
    assert!(RetentionRule::forever().is_valid());
    assert!(!RetentionRule::days(0).is_valid());
    let bad: RetentionRule =
        serde_json::from_value(json!({"mode": "keep_forever", "days": 3})).unwrap();
    assert!(!bad.is_valid());
    let unknown: RetentionRule = serde_json::from_value(json!({"mode": "quantum"})).unwrap();
    assert!(!unknown.is_valid());

    let global = GovernanceScopeRef {
        scope: GovernanceScope::Global,
        project_id: None,
        session_id: None,
    };
    assert!(global.is_consistent());
    let bad_scope = GovernanceScopeRef {
        scope: GovernanceScope::Session,
        project_id: Some(ProjectId::new("prj_1").unwrap()),
        session_id: None,
    };
    assert!(!bad_scope.is_consistent());

    let policy = RetentionPolicy {
        raw_provider_payloads: Some(RetentionRule::days(7)),
        ..RetentionPolicy::default()
    };
    let ok = RetentionSetParams {
        scope: global,
        retention: Some(policy.clone()),
        capture: None,
        expected_revision: Some(3),
        confirm: true,
    };
    ok.validate().unwrap();
    let mut nothing = ok.clone();
    nothing.retention = None;
    assert!(nothing.validate().is_err(), "must set something");
    let mut invalid = ok.clone();
    invalid.retention.as_mut().unwrap().traces = Some(RetentionRule::days(0));
    assert!(invalid.validate().is_err());
    let mut wrong_scope = ok;
    wrong_scope.scope = bad_scope;
    assert!(wrong_scope.validate().is_err());
    assert_eq!(policy.rules().len(), 1);
}

#[test]
fn redaction_is_an_explicit_destructive_workflow() {
    let target = RedactionTarget {
        kind: RedactionTargetKind::Message,
        id: "msg_1".into(),
    };
    let mut p = RedactionRequestParams {
        session_id: sid(),
        targets: vec![target],
        mode: RedactionMode::Redact,
        reason: "customer asked for removal".into(),
        confirm: false,
    };
    assert!(p.validate().is_err(), "needs confirm");
    p.confirm = true;
    p.validate().unwrap();
    p.reason = " ".into();
    assert!(p.validate().is_err());
    p.reason = "ok".into();
    p.targets.clear();
    assert!(p.validate().is_err());
    p.targets = (0..501)
        .map(|i| RedactionTarget {
            kind: RedactionTargetKind::Message,
            id: format!("msg_{i}"),
        })
        .collect();
    assert!(p.validate().is_err(), "bounded");
    // `confirm` defaults to false on the wire: forgetting it is rejected, not assumed.
    let parsed: RedactionRequestParams = serde_json::from_value(json!({
        "session_id": "ses_01J", "targets": [{"kind": "message", "id": "msg_1"}],
        "mode": "delete", "reason": "r"
    }))
    .unwrap();
    assert!(!parsed.confirm);
    assert!(parsed.validate().is_err());
}

#[test]
fn capture_levels_are_ordered_and_fail_closed() {
    assert!(CaptureLevel::Minimal.rank() < CaptureLevel::Standard.rank());
    assert!(CaptureLevel::Standard.rank() < CaptureLevel::Diagnostic.rank());
    assert!(CaptureLevel::Diagnostic.is_elevated());
    assert!(!CaptureLevel::Standard.is_elevated());
    assert!(CaptureLevel::Unknown.is_elevated());
}

// ---- timeline ---------------------------------------------------------------

fn tl(seq: u64, ty: &str, sev: Severity, at: &str) -> TimelineEntry {
    serde_json::from_value(json!({
        "sequence": seq, "event_type": ty,
        "severity": serde_json::to_value(sev).unwrap(),
        "summary": "s", "occurred_at": at
    }))
    .unwrap()
}

#[test]
fn timeline_filter_semantics() {
    let mut a = tl(
        1,
        "provider.invocation.failed",
        Severity::Error,
        "2026-12-01T10:00:00Z",
    );
    a.provider = Some("anthropic".into());
    a.execution_id = Some(exec("exn_1"));
    let mut b = tl(
        2,
        "tool.execution.completed",
        Severity::Info,
        "2026-12-01T10:01:00Z",
    );
    b.tool = Some("run_command".into());
    b.worker_id = Some("wrk_1".parse().unwrap());
    let c = tl(3, "worker.lost", Severity::Warning, "2026-12-01T10:02:00Z");

    assert!(TimelineFilter::default().matches(&a));
    assert!(TimelineFilter::default().is_empty());

    let f = TimelineFilter {
        providers: vec!["anthropic".into()],
        ..TimelineFilter::default()
    };
    assert!(f.matches(&a) && !f.matches(&b) && !f.matches(&c));

    let f = TimelineFilter {
        tools: vec!["run_command".into()],
        ..TimelineFilter::default()
    };
    assert!(f.matches(&b) && !f.matches(&a));

    let f = TimelineFilter {
        worker_ids: vec!["wrk_1".parse().unwrap()],
        ..TimelineFilter::default()
    };
    assert!(f.matches(&b) && !f.matches(&c));

    let f = TimelineFilter {
        execution_ids: vec![exec("exn_1")],
        ..TimelineFilter::default()
    };
    assert!(
        f.matches(&a) && !f.matches(&b),
        "entries without the field never match a set filter"
    );

    let f = TimelineFilter {
        types: vec!["provider.*".into()],
        exclude_types: vec!["provider.invocation.failed".into()],
        ..TimelineFilter::default()
    };
    assert!(!f.matches(&a), "exclusions win");
    let f = TimelineFilter {
        types: vec!["tool.*".into(), "worker.*".into()],
        ..TimelineFilter::default()
    };
    assert!(!f.matches(&a) && f.matches(&b) && f.matches(&c));

    let f = TimelineFilter {
        min_severity: Some(Severity::Warning),
        ..TimelineFilter::default()
    };
    assert!(f.matches(&a) && !f.matches(&b) && f.matches(&c));

    let f = TimelineFilter {
        since: Some(ts("2026-12-01T10:01:00Z")),
        until: Some(ts("2026-12-01T10:02:00Z")),
        ..TimelineFilter::default()
    };
    assert!(
        !f.matches(&a) && f.matches(&b) && !f.matches(&c),
        "[since, until)"
    );

    // Fields combine with AND.
    let f = TimelineFilter {
        providers: vec!["anthropic".into()],
        min_severity: Some(Severity::Error),
        ..TimelineFilter::default()
    };
    assert!(f.matches(&a));
    let f = TimelineFilter {
        tools: vec!["run_command".into()],
        min_severity: Some(Severity::Error),
        ..TimelineFilter::default()
    };
    assert!(!f.matches(&b));
}

#[test]
fn entity_refs_link_errors_to_their_context() {
    let link = EntityRef::new(EntityKind::ProviderInvocation, "pvi_1");
    assert_eq!(
        serde_json::to_value(&link).unwrap(),
        json!({"kind": "provider_invocation", "id": "pvi_1"})
    );
    let unknown: EntityRef =
        serde_json::from_value(json!({"kind": "hologram", "id": "x"})).unwrap();
    assert_eq!(unknown.kind, EntityKind::Unknown);
    // Trace and span ids are opaque tokens: W3C hex passes, whitespace does not.
    assert!(TraceId::new("4bf92f3577b34da6a3ce929d0e0e4736").is_ok());
    assert!(SpanId::new("00f067aa0ba902b7").is_ok());
    assert!(TraceId::new("has space").is_err());
}

// ---- envelope ---------------------------------------------------------------

#[test]
fn envelope_timestamps_fall_back_and_roundtrip_optional_fields() {
    let minimal = json!({
        "event_id": "evt_1", "event_type": "turn.started", "schema_version": 1, "sequence": 1,
        "session_id": "ses_01J", "timestamp": "2026-12-01T10:00:00Z", "correlation_id": "c"
    });
    let e: EventEnvelope = serde_json::from_value(minimal.clone()).unwrap();
    assert_eq!(e.occurred_at(), e.timestamp);
    assert_eq!(e.recorded_at(), e.timestamp);
    // Absent optional fields are not serialized: old clients see an unchanged shape.
    let out = serde_json::to_value(&e).unwrap();
    for key in [
        "occurred_at",
        "recorded_at",
        "trace_id",
        "span_id",
        "execution_id",
        "agent_id",
    ] {
        assert!(out.get(key).is_none(), "{key} must be omitted when absent");
    }

    let mut full = minimal;
    full["occurred_at"] = json!("2026-12-01T09:59:59Z");
    full["recorded_at"] = json!("2026-12-01T10:00:00Z");
    full["trace_id"] = json!("4bf92f3577b34da6a3ce929d0e0e4736");
    full["span_id"] = json!("00f067aa0ba902b7");
    full["execution_id"] = json!("exn_1");
    full["agent_id"] = json!("agt_1");
    let e: EventEnvelope = serde_json::from_value(full.clone()).unwrap();
    assert!(e.occurred_at() < e.recorded_at());
    // `payload` defaults to null and is always serialized.
    full["payload"] = json!(null);
    assert_eq!(serde_json::to_value(&e).unwrap(), full);
}
