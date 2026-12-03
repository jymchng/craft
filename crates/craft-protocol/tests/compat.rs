//! Forward compatibility, version negotiation and capability behaviour.

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_protocol::capabilities::{CapabilitySet, Renderability, ServerCapabilities, names};
use craft_protocol::dto::{
    ApprovalStatus, Item, ItemKind, Session, SessionStatus, Turn, TurnStatus,
};
use craft_protocol::error::{ErrorCode, ErrorKind};
use craft_protocol::events::{EventEnvelope, event_types};
use craft_protocol::jsonrpc::{Message, RpcError};
use craft_protocol::methods::{ClientHelloParams, Request};
use craft_protocol::version::{
    NegotiationError, PROTOCOL_VERSION, ProtocolVersion, VersionRange, negotiate,
};
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Recursively adds an unknown field to every JSON object.
fn add_unknown_fields(v: &mut Value) {
    match v {
        Value::Object(map) => {
            for child in map.values_mut() {
                add_unknown_fields(child);
            }
            map.insert("x_future_field".into(), json!({"nested": [1, 2, 3]}));
        }
        Value::Array(items) => items.iter_mut().for_each(add_unknown_fields),
        _ => {}
    }
}

#[test]
fn unknown_fields_are_ignored_everywhere() {
    // Skipping free-form maps is unnecessary: extra keys there are legal anyway.
    let mut session = fixture("session");
    add_unknown_fields(&mut session);
    let s: Session = serde_json::from_value(session).expect("unknown fields ignored");
    assert_eq!(s.title, "Fix flaky test");

    let mut turn = fixture("turn");
    add_unknown_fields(&mut turn);
    serde_json::from_value::<Turn>(turn).unwrap();

    let mut event = fixture("event_envelope");
    add_unknown_fields(&mut event);
    let e: EventEnvelope = serde_json::from_value(event).unwrap();
    assert_eq!(e.sequence, 104);

    let mut hello = fixture("client_hello_params");
    add_unknown_fields(&mut hello);
    serde_json::from_value::<ClientHelloParams>(hello).unwrap();

    // A whole JSON-RPC request with extra members at every level.
    let mut frame = fixture("rpc_request_turn_start");
    add_unknown_fields(&mut frame);
    let Message::Request(req) = Message::from_value(frame).unwrap() else {
        panic!("expected request");
    };
    Request::from_jsonrpc(&req).expect("typed params tolerate extra fields");
}

#[test]
fn unknown_enum_values_degrade_to_unknown() {
    let mut session = fixture("session");
    session["status"] = json!("quantum_superposition");
    let s: Session = serde_json::from_value(session).unwrap();
    assert_eq!(s.status, SessionStatus::Unknown);

    let turn_status: TurnStatus = serde_json::from_value(json!("teleporting")).unwrap();
    assert_eq!(turn_status, TurnStatus::Unknown);
    let approval: ApprovalStatus = serde_json::from_value(json!("escalated")).unwrap();
    assert_eq!(approval, ApprovalStatus::Unknown);
}

#[test]
fn unknown_item_kinds_are_preserved() {
    let item: Item = serde_json::from_value(fixture("item_unknown_kind")).unwrap();
    assert_eq!(item.kind.as_str(), "hologram_projection");
    assert_eq!(
        serde_json::to_value(&item).unwrap()["kind"],
        json!("hologram_projection"),
        "unknown kinds re-serialize with their original name"
    );
}

#[test]
fn unknown_event_types_are_carried_and_filtered_by_catalog() {
    let e: EventEnvelope = serde_json::from_value(fixture("event_unknown_type")).unwrap();
    assert_eq!(e.event_type, "session.teleported");
    assert!(!e.is_known_type());
    // Unknown types are *accepted* by capability filtering (additive evolution).
    assert!(CapabilitySet::new().accepts_event_type(&e.event_type));
}

#[test]
fn event_catalog_matches_prd_section_8_3() {
    let prd = [
        "session.created",
        "session.updated",
        "session.archived",
        "session.deleted",
        "session.forked",
        "session.status.changed",
        "session.execution_mode.changed",
        "session.attached",
        "session.detached",
        "turn.created",
        "turn.queued",
        "turn.started",
        "turn.completed",
        "turn.failed",
        "turn.interrupted",
        "turn.cancelled",
        "item.created",
        "item.started",
        "item.updated",
        "item.completed",
        "item.failed",
        "item.cancelled",
        "item.delta",
        "runtime.created",
        "runtime.started",
        "runtime.heartbeat",
        "runtime.stalled",
        "runtime.recovering",
        "runtime.restarted",
        "runtime.terminated",
        "runtime.failed",
        "tool.execution.started",
        "tool.execution.output",
        "tool.execution.completed",
        "tool.execution.failed",
        "permission.requested",
        "permission.approved",
        "permission.rejected",
        "permission.expired",
        "agent.spawned",
        "agent.delegated",
        "agent.started",
        "agent.progress",
        "agent.completed",
        "agent.failed",
        "process.started",
        "process.output",
        "process.exited",
        "process.terminated",
        "process.failed",
    ];
    // PRD 04 section 4.1 additions (wire names, shared with craft-domain).
    let prd04 = [
        "execution.created",
        "execution.started",
        "execution.completed",
        "execution.failed",
        "execution.interrupted",
        "execution.retried",
        "execution.recovered",
        "execution.branched",
        "message.created",
        "message.updated",
        "message.finalized",
        "message.redacted",
        "provider.invocation.started",
        "provider.invocation.completed",
        "provider.invocation.failed",
        "provider.invocation.cancelled",
        "provider.request.prepared",
        "provider.request.sent",
        "provider.first_token",
        "provider.retry.scheduled",
        "tool.execution.cancelled",
        "permission.evaluated",
        "worker.assigned",
        "worker.lease.acquired",
        "worker.lease.renewed",
        "worker.lease.expired",
        "worker.lost",
        "worker.recovered",
        "checkpoint.created",
        "checkpoint.restored",
        "replay.created",
        "replay.started",
        "replay.completed",
        "replay.failed",
        "replay.diverged",
    ];
    // craft additions after the PRD catalogs (see docs/api/compatibility.md):
    // permission modes, then checkpoints and rewind (ADR 0021), then
    // background work (WP5, shared with craft-domain), messaging (WP11) and
    // agentic memory (WP12).
    let craft = [
        "session.permission_mode.changed",
        "session.rewound",
        "files.restored",
        "snapshot.pruned",
        "process.backgrounded",
        "monitor.started",
        "monitor.output",
        "monitor.ended",
        // agent and session messaging (WP11, ADR 0023)
        "message.sent",
        "message.delivered",
        "message.idle_watch.subscribed",
        "message.idle_watch.fired",
        // agentic memory (WP12)
        "memory.saved",
        "memory.updated",
        "memory.deleted",
        "memory.restored",
        "memory.linked",
        "memory.recalled",
        "memory.claim_failed",
    ];
    assert_eq!(
        event_types::ALL.len(),
        prd.len() + prd04.len() + craft.len()
    );
    for t in prd.iter().chain(prd04.iter()).chain(craft.iter()) {
        assert!(event_types::is_known(t), "{t} missing from the catalog");
    }
    let unique: std::collections::BTreeSet<_> = event_types::ALL.iter().collect();
    assert_eq!(unique.len(), event_types::ALL.len(), "no duplicates");
}

#[test]
fn unknown_error_kind_and_code_degrade_gracefully() {
    let err: RpcError = serde_json::from_value(json!({
        "code": -32099,
        "message": "from the future",
        "data": {"kind": "time_travel_violation", "retryable": true}
    }))
    .unwrap();
    assert_eq!(err.code, ErrorCode::Other(-32099));
    assert_eq!(err.kind(), ErrorKind::Unknown);
    assert!(err.is_retryable());
    // Foreign `data` that is not our shape never breaks parsing.
    let foreign: RpcError =
        serde_json::from_value(json!({"code": -1, "message": "x", "data": "just a string"}))
            .unwrap();
    assert!(foreign.error_data().is_none());
    assert_eq!(foreign.kind(), ErrorKind::Unknown);
}

#[test]
fn unknown_capabilities_are_kept_but_malformed_ones_rejected() {
    let set: CapabilitySet =
        serde_json::from_value(json!(["session.attach", "x.future-thing"])).unwrap();
    assert!(set.contains("x.future-thing"));
    for bad in ["", "Upper", "has space", ".lead", "trail.", "a..b", "-dash"] {
        assert!(
            serde_json::from_value::<CapabilitySet>(json!([bad])).is_err(),
            "{bad:?} should be rejected"
        );
    }
}

fn range(min: u32, max: u32) -> VersionRange {
    VersionRange::new(ProtocolVersion::new(min), ProtocolVersion::new(max)).unwrap()
}

#[test]
fn version_negotiation_matrix() {
    use NegotiationError::{ClientTooNew, ClientTooOld};
    // (client, server) -> expected
    type Case = ((u32, u32), (u32, u32), Result<u32, &'static str>);
    let cases: &[Case] = &[
        ((1, 1), (1, 1), Ok(1)),
        ((1, 3), (1, 1), Ok(1)),
        ((1, 1), (1, 3), Ok(1)),
        ((1, 5), (2, 4), Ok(4)),
        ((2, 4), (1, 5), Ok(4)),
        ((3, 3), (1, 3), Ok(3)),
        ((3, 3), (3, 7), Ok(3)),
        ((1, 2), (3, 4), Err("old")),
        ((5, 6), (1, 4), Err("new")),
        ((2, 2), (3, 3), Err("old")),
        ((4, 4), (3, 3), Err("new")),
    ];
    for &((cmin, cmax), (smin, smax), expected) in cases {
        let got = negotiate(range(cmin, cmax), range(smin, smax));
        match (expected, got) {
            (Ok(v), Ok(g)) => assert_eq!(g.get(), v, "client {cmin}-{cmax} server {smin}-{smax}"),
            (Err("old"), Err(ClientTooOld { .. })) | (Err("new"), Err(ClientTooNew { .. })) => {}
            (e, g) => {
                panic!("client {cmin}-{cmax} server {smin}-{smax}: expected {e:?}, got {g:?}")
            }
        }
    }
}

#[test]
fn negotiation_failure_is_a_structured_error() {
    let err = negotiate(range(5, 6), range(1, 1))
        .unwrap_err()
        .into_rpc_error();
    assert_eq!(err.code, ErrorCode::UnsupportedProtocolVersion);
    assert_eq!(err.kind(), ErrorKind::UnsupportedProtocolVersion);
    assert!(!err.is_retryable());
    let details = err.error_data().unwrap().details.unwrap();
    assert_eq!(details["server"]["max"], json!(1));
    assert_eq!(details["client"]["min"], json!(5));
    assert_eq!(details["hint"], json!("upgrade_server"));

    let old = negotiate(range(1, 1), range(2, 3))
        .unwrap_err()
        .into_rpc_error();
    assert_eq!(
        old.error_data().unwrap().details.unwrap()["hint"],
        json!("upgrade_client")
    );
}

#[test]
fn version_range_rejects_inverted_bounds_on_the_wire() {
    assert!(serde_json::from_value::<VersionRange>(json!({"min": 3, "max": 1})).is_err());
    assert!(VersionRange::new(ProtocolVersion::new(2), ProtocolVersion::new(1)).is_err());
    let current = VersionRange::current();
    assert!(current.contains(PROTOCOL_VERSION));
}

#[test]
fn capability_negotiation_filters_what_the_server_may_send() {
    let client =
        CapabilitySet::try_from_names([names::SESSION_ATTACH, names::MESSAGE_INPUT]).unwrap();
    let server = CapabilitySet::try_from_names([
        names::SESSION_ATTACH,
        names::MESSAGE_INPUT,
        names::RICH_DIFF,
        names::STREAMING,
    ])
    .unwrap();
    let negotiated = client.intersection(&server);
    assert_eq!(negotiated.len(), 2);

    // The client lacks `rich_diff`/`images`/`terminal`: those items fall back to `raw`.
    assert_eq!(
        negotiated.item_renderability(&ItemKind::FileChange),
        Renderability::RawFallback
    );
    assert_eq!(
        negotiated.item_renderability(&ItemKind::ImageInput),
        Renderability::RawFallback
    );
    assert_eq!(
        negotiated.item_renderability(&ItemKind::AssistantMessage),
        Renderability::Native
    );
    assert_eq!(
        negotiated.item_renderability(&ItemKind::Other("future".into())),
        Renderability::RawFallback
    );

    // Without `streaming` the client does not receive partial-content events.
    assert!(!negotiated.accepts_event_type(event_types::ITEM_DELTA));
    assert!(!negotiated.accepts_event_type(event_types::PROCESS_OUTPUT));
    assert!(negotiated.accepts_event_type(event_types::ITEM_COMPLETED));
    assert!(!negotiated.accepts_event_type(event_types::RUNTIME_HEARTBEAT));
    let excluded = negotiated.excluded_event_types();
    assert!(excluded.contains(&"item.delta"));
    assert!(!excluded.contains(&"item.completed"));

    let with_stream =
        CapabilitySet::try_from_names([names::STREAMING, names::RUNTIME_INSPECT]).unwrap();
    assert!(with_stream.accepts_event_type(event_types::ITEM_DELTA));
    assert!(with_stream.accepts_event_type(event_types::RUNTIME_HEARTBEAT));

    // Missing required server capabilities are detectable.
    let required = CapabilitySet::try_from_names([names::AUDIO_INPUT, names::STREAMING]).unwrap();
    let missing = server.missing(&required);
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].as_str(), "audio_input");
}

#[test]
fn filter_events_drops_only_unrenderable_types() {
    let negotiated = CapabilitySet::try_from_names([names::MESSAGE_INPUT]).unwrap();
    let batch: craft_protocol::events::EventBatch =
        serde_json::from_value(fixture("event_batch")).unwrap();
    let kept: Vec<u64> = negotiated
        .filter_events(&batch.events)
        .map(|e| e.sequence)
        .collect();
    // 102 turn.started kept, 103/104 item.delta dropped (no `streaming`).
    assert_eq!(kept, vec![102]);
}

#[test]
fn server_capabilities_roundtrip_with_deprecations() {
    let caps: ServerCapabilities = serde_json::from_value(json!({
        "protocol": {"min": 1, "max": 2},
        "server_version": "9.9.9",
        "features": ["streaming"],
        "limits": {"max_page_size": 100, "max_event_batch": 50, "max_frame_bytes": 1024},
        "deprecations": [{"feature": "session.clone", "replacement": "session.fork",
                          "removal_protocol_version": 3, "note": "use fork"}],
        "future_member": true
    }))
    .unwrap();
    assert_eq!(
        caps.deprecations[0].replacement.as_deref(),
        Some("session.fork")
    );
    assert!(caps.methods.is_empty());
}

#[test]
fn turn_input_references_are_additive() {
    use craft_protocol::methods::{InputReference, TurnStartParams};
    // A text-only input serializes exactly as before.
    let plain: TurnStartParams =
        serde_json::from_value(json!({"session_id": "ses_1", "input": {"text": "hi"}})).unwrap();
    assert!(plain.input.references.is_empty());
    assert_eq!(
        serde_json::to_value(&plain.input).unwrap(),
        json!({"text": "hi"})
    );
    let with: TurnStartParams = serde_json::from_value(json!({
        "session_id": "ses_1",
        "input": {"text": "see @a.rs", "references": [
            {"kind": "file_reference", "path": "a.rs", "range": {"start_line": 3}},
            {"kind": "file_reference", "path": "src"}
        ]}
    }))
    .unwrap();
    let InputReference::FileReference { path, range } = &with.input.references[0];
    assert_eq!(path, "a.rs");
    assert_eq!(range.map(|r| (r.start_line, r.end_line)), Some((3, None)));
    // An unknown reference kind is an error, never silently dropped.
    let unknown = serde_json::from_value::<TurnStartParams>(json!({
        "session_id": "ses_1",
        "input": {"text": "x", "references": [{"kind": "url", "url": "https://example.invalid"}]}
    }));
    assert!(unknown.is_err());
}

#[test]
fn context_and_usage_results_of_older_servers_still_decode() {
    use craft_protocol::methods::{SessionContextResult, SessionUsageResult};
    let ctx: SessionContextResult = serde_json::from_value(json!({
        "session_id": "ses_1", "compaction_strategy": "summarize", "summary_active": false
    }))
    .unwrap();
    assert_eq!(ctx.auto_compact_at_tokens, None);
    assert!(ctx.breakdown.is_none());
    let usage: SessionUsageResult = serde_json::from_value(json!({
        "session_id": "ses_1", "tokens": {"input_tokens": 1, "output_tokens": 2},
        "cost_micros": 0, "requests": 1,
        "by_model": [{"provider_id": "p", "model_id": "m",
                      "tokens": {"input_tokens": 1, "output_tokens": 2},
                      "cost_micros": 0, "requests": 1}]
    }))
    .unwrap();
    // An absent `priced` reads as "unknown", never as "free".
    assert!(!usage.priced);
    assert!(!usage.by_model[0].priced);
    assert_eq!(usage.price_source, None);
    // The typed compaction kinds are known to this revision.
    assert!(ItemKind::from_wire("compaction_summary").is_known());
    assert!(ItemKind::from_wire("compaction_request").is_known());
}
