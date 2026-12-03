//! Property-based tests of the PRD 04 surface: serde roundtrips, parser
//! robustness and the invariants of the validation and filter helpers.

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_protocol::dto::{
    ArtifactRef, ArtifactSensitivity, ContentKind, ContentPart, MessageState, ReplayConfig,
    ReplayMode, ReplayPolicy, RetentionRule, Severity, TimelineEntry, TimelineFilter,
    TranscriptEntry,
};
use craft_protocol::events::EventEnvelope;
use craft_protocol::ids::{
    ArtifactId, ExecutionId, MessageId, ProviderInvocationId, ReplayId, SessionId, SpanId,
    ToolInvocationId, TraceId,
};
use craft_protocol::methods::{
    Method, Request, TranscriptAnchor, TranscriptAnchorError, TranscriptGetParams,
};
use proptest::prelude::*;
use serde_json::{Value, json};

fn id_body() -> impl Strategy<Value = String> {
    "[A-Za-z0-9_-]{1,40}"
}

fn text() -> impl Strategy<Value = String> {
    "[ -~]{0,40}"
}

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        any::<bool>().prop_map(Value::Bool),
        any::<i32>().prop_map(|n| json!(n)),
        "[ -~]{0,12}".prop_map(Value::String),
    ];
    leaf.prop_recursive(2, 16, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..3).prop_map(Value::Array),
            prop::collection::btree_map("[a-z]{1,5}", inner, 0..3)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

fn modality() -> impl Strategy<Value = ContentKind> {
    prop::sample::select(ContentKind::KNOWN.to_vec())
}

fn state() -> impl Strategy<Value = MessageState> {
    prop::sample::select(MessageState::KNOWN.to_vec())
}

fn artifact_ref() -> impl Strategy<Value = ArtifactRef> {
    (
        id_body(),
        prop::option::of(text()),
        prop::option::of(any::<u64>()),
        prop::sample::select(vec![
            ArtifactSensitivity::Standard,
            ArtifactSensitivity::Diagnostic,
            ArtifactSensitivity::Raw,
        ]),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(|(id, name, size, sensitivity, available, redacted)| {
            let mut r = ArtifactRef::new(ArtifactId::new(format!("art_{id}")).unwrap());
            r.name = name;
            r.size_bytes = size;
            r.sensitivity = sensitivity;
            r.available = available;
            r.redacted = redacted;
            r
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn new_id_kinds_roundtrip_and_enforce_their_prefix(body in id_body()) {
        let exec = format!("exn_{body}");
        let id: ExecutionId = exec.parse().unwrap();
        prop_assert_eq!(id.as_str(), exec.as_str());
        let back: ExecutionId = serde_json::from_value(serde_json::to_value(&id).unwrap()).unwrap();
        prop_assert_eq!(back, id);

        let msg = format!("msg_{body}");
        let pvi = format!("pvi_{body}");
        let tli = format!("tli_{body}");
        let rpl = format!("rpl_{body}");
        let exe = format!("exe_{body}");
        let ses = format!("ses_{body}");
        prop_assert!(msg.parse::<MessageId>().is_ok());
        prop_assert!(pvi.parse::<ProviderInvocationId>().is_ok());
        prop_assert!(tli.parse::<ToolInvocationId>().is_ok());
        prop_assert!(rpl.parse::<ReplayId>().is_ok());
        // A prefix of another kind is rejected at the protocol boundary.
        prop_assert!(tli.parse::<ProviderInvocationId>().is_err());
        prop_assert!(exe.parse::<ExecutionId>().is_err());
        prop_assert!(ses.parse::<MessageId>().is_err());
    }

    #[test]
    fn trace_and_span_tokens_roundtrip(t in "[!-~]{1,64}") {
        let trace = TraceId::new(t.clone()).unwrap();
        let span = SpanId::new(t.clone()).unwrap();
        prop_assert_eq!(serde_json::to_value(&trace).unwrap(), json!(t.clone()));
        prop_assert_eq!(serde_json::to_value(&span).unwrap(), json!(t));
    }

    #[test]
    fn envelope_with_new_fields_roundtrips(
        seq in 1u64..u64::MAX,
        occurred in prop::option::of(0i64..4_000_000_000),
        recorded in prop::option::of(0i64..4_000_000_000),
        trace in prop::option::of("[0-9a-f]{32}"),
        span in prop::option::of("[0-9a-f]{16}"),
        payload in json_value(),
    ) {
        let secs = |s: i64| chrono::DateTime::from_timestamp(s, 0).unwrap();
        let mut value = json!({
            "event_id": "evt_x", "event_type": "provider.first_token", "schema_version": 1, "sequence": seq,
            "session_id": "ses_x", "timestamp": "2026-12-01T10:00:00Z", "correlation_id": "c",
            "payload": payload
        });
        if let Some(s) = occurred { value["occurred_at"] = json!(secs(s)); }
        if let Some(s) = recorded { value["recorded_at"] = json!(secs(s)); }
        if let Some(t) = &trace { value["trace_id"] = json!(t); }
        if let Some(s) = &span { value["span_id"] = json!(s); }
        let event: EventEnvelope = serde_json::from_value(value.clone()).unwrap();
        prop_assert_eq!(serde_json::to_value(&event).unwrap(), value);
        // Accessors never panic and fall back to `timestamp`.
        let _ = event.occurred_at();
        prop_assert_eq!(event.recorded_at() == event.timestamp, recorded.is_none());
    }

    #[test]
    fn artifact_refs_roundtrip(r in artifact_ref()) {
        let back: ArtifactRef = serde_json::from_value(serde_json::to_value(&r).unwrap()).unwrap();
        prop_assert_eq!(back, r);
    }

    #[test]
    fn transcript_entries_roundtrip_and_always_render(
        kind in modality(),
        st in state(),
        txt in prop::option::of(text()),
        fallback in prop::option::of(text()),
        art in prop::option::of(artifact_ref()),
        partial in any::<bool>(),
        seq in 1u64..1_000_000,
    ) {
        let part = ContentPart { kind, text: txt, data: None, artifact: art, fallback_text: fallback };
        // Rendering is total: it never panics, whatever the combination.
        let rendered = part.display_text();
        if part.text.is_none() && part.fallback_text.is_none() {
            prop_assert!(rendered.starts_with('['), "placeholder for {rendered}");
        }
        let entry: TranscriptEntry = serde_json::from_value(json!({
            "id": "msg_1", "session_id": "ses_1", "kind": "assistant_message",
            "state": serde_json::to_value(st).unwrap(),
            "sequence": seq, "updated_sequence": seq + 1,
            "content": [serde_json::to_value(&part).unwrap()],
            "partial": partial,
            "created_at": "2026-12-01T10:00:00Z"
        })).unwrap();
        let again: TranscriptEntry =
            serde_json::from_value(serde_json::to_value(&entry).unwrap()).unwrap();
        prop_assert_eq!(&again, &entry);
        // Rendering is total: it never panics and redaction always wins.
        let shown = entry.display_text();
        if st == MessageState::Redacted {
            prop_assert_eq!(shown, "[redacted]");
        }
    }

    #[test]
    fn replay_config_roundtrips(
        provider in prop::option::of("[a-z]{1,8}"),
        model in prop::option::of("[a-z0-9.-]{1,12}"),
        allow in any::<bool>(),
        preserve in any::<bool>(),
        policies in prop::collection::btree_map(
            "[a-z_]{1,10}",
            prop::sample::select(ReplayPolicy::KNOWN.to_vec()),
            0..4,
        ),
        tol in prop::option::of(0u32..1000),
    ) {
        let mut cfg = ReplayConfig {
            provider, model, allow_side_effects: allow, preserve_timing: preserve,
            tool_policies: policies, ..ReplayConfig::default()
        };
        cfg.comparison.latency_tolerance_percent = tol;
        let back: ReplayConfig = serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
        prop_assert_eq!(back, cfg);
    }

    #[test]
    fn transcript_anchor_is_valid_iff_at_most_one_positioning_parameter(
        after in prop::option::of(any::<u64>()),
        from in prop::option::of(0u64..1000),
        to in prop::option::of(0u64..1000),
        msg in any::<bool>(),
        ev in any::<bool>(),
        latest in any::<bool>(),
    ) {
        let mut p = TranscriptGetParams::new("ses_1".parse::<SessionId>().unwrap());
        p.after_sequence = after;
        p.from_sequence = from;
        p.to_sequence = to;
        p.around_message_id = msg.then(|| "msg_1".parse().unwrap());
        p.around_event_id = ev.then(|| "evt_1".parse().unwrap());
        p.latest = latest;
        let range = from.is_some() || to.is_some();
        let count = usize::from(after.is_some()) + usize::from(range)
            + usize::from(msg) + usize::from(ev) + usize::from(latest);
        match p.anchor() {
            Err(TranscriptAnchorError::Conflict) => prop_assert!(count > 1),
            Err(TranscriptAnchorError::InvertedRange { from, to }) => {
                prop_assert!(count == 1 && from > to);
            }
            Ok(anchor) => {
                prop_assert!(count <= 1);
                prop_assert_eq!(anchor == TranscriptAnchor::Start, count == 0);
            }
        }
        // Whatever the combination, the wire form decodes back to the same params.
        let back: TranscriptGetParams = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
        prop_assert_eq!(back, p);
    }

    #[test]
    fn retention_rule_validity_matches_its_definition(
        mode in prop::sample::select(vec!["keep_forever", "expire_after_days", "do_not_retain", "future_mode"]),
        days in prop::option::of(0u32..400),
    ) {
        let mut v = json!({"mode": mode});
        if let Some(d) = days { v["days"] = json!(d); }
        let rule: RetentionRule = serde_json::from_value(v).unwrap();
        let expected = match mode {
            "expire_after_days" => days.is_some_and(|d| d > 0),
            "keep_forever" | "do_not_retain" => days.is_none(),
            _ => false,
        };
        prop_assert_eq!(rule.is_valid(), expected);
    }

    #[test]
    fn timeline_filters_only_narrow(
        provider in prop::option::of("[a-z]{1,4}"),
        tool in prop::option::of("[a-z]{1,4}"),
        sev in prop::sample::select(vec![Severity::Info, Severity::Warning, Severity::Error]),
        want in prop::sample::select(vec![Severity::Info, Severity::Warning, Severity::Error]),
        want_provider in prop::option::of("[a-z]{1,4}"),
        want_tool in prop::option::of("[a-z]{1,4}"),
    ) {
        let entry: TimelineEntry = serde_json::from_value(json!({
            "sequence": 1, "event_type": "x.y", "severity": serde_json::to_value(sev).unwrap(),
            "summary": "s", "occurred_at": "2026-12-01T10:00:00Z",
            "provider": provider, "tool": tool
        })).unwrap();
        // The empty filter matches everything.
        prop_assert!(TimelineFilter::default().matches(&entry));
        let narrow = TimelineFilter {
            providers: want_provider.clone().into_iter().collect(),
            tools: want_tool.clone().into_iter().collect(),
            min_severity: Some(want),
            ..TimelineFilter::default()
        };
        // Dropping any constraint can only widen the match set.
        for wider in [
            TimelineFilter { min_severity: None, ..narrow.clone() },
            TimelineFilter { providers: Vec::new(), ..narrow.clone() },
            TimelineFilter { tools: Vec::new(), ..narrow.clone() },
        ] {
            if narrow.matches(&entry) {
                prop_assert!(wider.matches(&entry));
            }
        }
        // The filter result agrees with the straightforward definition.
        let rank = |s: Severity| match s { Severity::Info => 0, Severity::Warning => 1, _ => 2 };
        let expected = want_provider.as_ref().is_none_or(|p| provider.as_ref() == Some(p))
            && want_tool.as_ref().is_none_or(|t| tool.as_ref() == Some(t))
            && rank(sev) >= rank(want);
        prop_assert_eq!(narrow.matches(&entry), expected);
    }

    #[test]
    fn new_methods_never_panic_and_never_report_method_not_found(
        idx in 0usize..Method::ALL.len(),
        params in prop::collection::btree_map("[a-z_]{1,12}", json_value(), 0..5),
    ) {
        let method = Method::ALL[idx];
        let obj = Value::Object(params.into_iter().collect());
        if let Err(e) = Request::parse(method.as_str(), Some(obj)) {
            prop_assert_eq!(e.code.as_i64(), -32602);
        }
    }

    #[test]
    fn replay_mode_wire_names_roundtrip(mode in prop::sample::select(ReplayMode::KNOWN.to_vec())) {
        let wire = serde_json::to_value(mode).unwrap();
        prop_assert_eq!(wire.as_str().unwrap(), mode.as_str());
        let back: ReplayMode = serde_json::from_value(wire).unwrap();
        prop_assert_eq!(back, mode);
    }
}
