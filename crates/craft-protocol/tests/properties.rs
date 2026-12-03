//! Property-based tests: serde roundtrips, parser robustness and the
//! behavioural contracts of the client-side helpers.

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_protocol::capabilities::{Capability, CapabilitySet};
use craft_protocol::error::{ErrorCode, ErrorData};
use craft_protocol::events::streaming::{ApplyOutcome, TextAccumulator};
use craft_protocol::events::{EventEnvelope, GapDetector, Observation};
use craft_protocol::ids::{
    ApprovalId, CorrelationId, EventId, IdempotencyKey, ProjectId, SessionId, TurnId,
};
use craft_protocol::jsonrpc::{
    Message, Notification, Request, RequestId, RequestMeta, Response, RpcError,
};
use craft_protocol::version::{ProtocolVersion, VersionRange, negotiate};
use proptest::prelude::*;
use serde_json::{Value, json};

fn id_body() -> impl Strategy<Value = String> {
    "[A-Za-z0-9_-]{1,40}"
}

fn token() -> impl Strategy<Value = String> {
    "[!-~]{1,40}"
}

/// JSON without floats or nulls so roundtrips are exact.
fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        any::<bool>().prop_map(Value::Bool),
        any::<i32>().prop_map(|n| json!(n)),
        "[ -~]{0,16}".prop_map(Value::String),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            prop::collection::btree_map("[a-z]{1,6}", inner, 0..4)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

fn request_id() -> impl Strategy<Value = RequestId> {
    prop_oneof![
        any::<i64>().prop_map(RequestId::Number),
        "[ -~]{0,20}".prop_map(RequestId::String),
    ]
}

fn object_params() -> impl Strategy<Value = Option<Value>> {
    prop::option::of(
        prop::collection::btree_map("[a-z]{1,6}", json_value(), 0..4)
            .prop_map(|m| Value::Object(m.into_iter().collect())),
    )
}

fn meta() -> impl Strategy<Value = Option<RequestMeta>> {
    prop::option::of((
        prop::option::of(token()),
        prop::option::of(token()),
        prop::option::of(any::<u32>()),
    ))
    .prop_map(|m| {
        m.map(|(c, i, v)| RequestMeta {
            correlation_id: c.map(|s| CorrelationId::new(s).unwrap()),
            idempotency_key: i.map(|s| IdempotencyKey::new(s).unwrap()),
            protocol_version: v.map(ProtocolVersion::new),
        })
        .filter(|m| !m.is_empty())
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    // ---- ids -------------------------------------------------------------

    #[test]
    fn prefixed_ids_roundtrip(body in id_body()) {
        let raw = format!("ses_{body}");
        let id: SessionId = raw.parse().unwrap();
        prop_assert_eq!(id.as_str(), raw.as_str());
        let json = serde_json::to_string(&id).unwrap();
        prop_assert_eq!(&json, &format!("\"{raw}\""));
        let back: SessionId = serde_json::from_str(&json).unwrap();
        prop_assert_eq!(back, id);
    }

    #[test]
    fn id_prefix_is_enforced(body in id_body()) {
        let raw = format!("prj_{body}");
        prop_assert!(raw.parse::<SessionId>().is_err());
        prop_assert!(raw.parse::<ProjectId>().is_ok());
        let turn = format!("trn_{body}");
        let approval = format!("apr_{body}");
        prop_assert!(turn.parse::<TurnId>().is_ok());
        prop_assert!(approval.parse::<ApprovalId>().is_ok());
    }

    #[test]
    fn arbitrary_strings_never_panic_and_accepted_ids_roundtrip(s in ".{0,200}") {
        if let Ok(id) = SessionId::new(s.clone()) {
            prop_assert_eq!(id.as_str(), s.as_str());
            let back: SessionId = serde_json::from_value(serde_json::to_value(&id).unwrap()).unwrap();
            prop_assert_eq!(back, id);
        }
        let _ = CorrelationId::new(s.clone());
        let _ = IdempotencyKey::new(s);
    }

    #[test]
    fn tokens_roundtrip(t in token()) {
        let c = CorrelationId::new(t.clone()).unwrap();
        let back: CorrelationId = serde_json::from_value(serde_json::to_value(&c).unwrap()).unwrap();
        prop_assert_eq!(back.as_str(), t.as_str());
    }

    // ---- errors ----------------------------------------------------------

    #[test]
    fn error_code_roundtrips_for_every_i64(code in any::<i64>()) {
        let c = ErrorCode::from_i64(code);
        prop_assert_eq!(c.as_i64(), code);
        let back: ErrorCode = serde_json::from_value(serde_json::to_value(c).unwrap()).unwrap();
        prop_assert_eq!(back, c);
    }

    #[test]
    fn rpc_error_roundtrips(code in any::<i64>(), message in "[ -~]{0,40}", data in prop::option::of(json_value())) {
        let err = RpcError { code: ErrorCode::from_i64(code), message, data };
        let json = serde_json::to_string(&err).unwrap();
        let back: RpcError = serde_json::from_str(&json).unwrap();
        prop_assert_eq!(back, err);
    }

    #[test]
    fn error_data_roundtrips(
        retryable in any::<bool>(),
        retry in prop::option::of(any::<u64>()),
        corr in prop::option::of(token()),
        details in prop::option::of(json_value()),
        kind_idx in 0usize..ErrorCode::ALL.len(),
    ) {
        let kind = ErrorCode::ALL[kind_idx].kind();
        let mut data = ErrorData::new(kind).with_retryable(retryable);
        data.retry_after_ms = retry;
        data.correlation_id = corr.map(|c| CorrelationId::new(c).unwrap());
        data.details = details;
        let back: ErrorData = serde_json::from_value(serde_json::to_value(&data).unwrap()).unwrap();
        prop_assert_eq!(back, data);
    }

    // ---- envelopes -------------------------------------------------------

    #[test]
    fn request_roundtrips(id in request_id(), method in "[a-z]{1,8}\\.[a-z_]{1,10}", params in object_params(), meta in meta()) {
        let mut req = Request::new(id, method, params);
        req.meta = meta;
        let wire = Message::Request(req.clone()).to_json_string();
        prop_assert_eq!(Message::parse(&wire).unwrap(), Message::Request(req));
    }

    #[test]
    fn notification_roundtrips(method in "[a-z]{1,8}\\.[a-z_]{1,10}", params in object_params(), meta in meta()) {
        let mut n = Notification::new(method, params);
        n.meta = meta;
        let wire = Message::Notification(n.clone()).to_json_string();
        prop_assert_eq!(Message::parse(&wire).unwrap(), Message::Notification(n));
    }

    #[test]
    fn success_response_roundtrips(id in request_id(), result in json_value()) {
        let resp = Response::success(id, result);
        let wire = Message::Response(resp.clone()).to_json_string();
        prop_assert_eq!(Message::parse(&wire).unwrap(), Message::Response(resp));
    }

    #[test]
    fn error_response_roundtrips(id in prop::option::of(request_id()), code in any::<i64>(), msg in "[ -~]{0,30}") {
        let error = RpcError::new(ErrorCode::from_i64(code), msg);
        let resp = match id {
            Some(id) => Response::failure(id, error),
            None => Response::failure_without_id(error),
        };
        let wire = Message::Response(resp.clone()).to_json_string();
        prop_assert_eq!(Message::parse(&wire).unwrap(), Message::Response(resp));
    }

    #[test]
    fn parser_never_panics_on_arbitrary_text(input in ".{0,300}") {
        let _ = Message::parse(&input);
    }

    #[test]
    fn parser_never_panics_on_arbitrary_bytes(input in prop::collection::vec(any::<u8>(), 0..300)) {
        let _ = Message::parse_slice(&input);
    }

    #[test]
    fn event_envelope_roundtrips(
        seq in 1u64..u64::MAX,
        event_type in "[a-z]{1,8}(\\.[a-z_]{1,8}){1,2}",
        gen_ in prop::option::of(any::<u64>()),
        payload in json_value(),
    ) {
        let event = EventEnvelope {
            event_id: EventId::new("evt_x").unwrap(),
            event_type,
            schema_version: 1,
            sequence: seq,
            session_id: SessionId::new("ses_x").unwrap(),
            turn_id: None,
            runtime_id: None,
            runtime_generation: gen_,
            execution_id: None,
        agent_id: None,
        timestamp: "2026-12-01T10:00:00Z".parse().unwrap(),
        occurred_at: None,
        recorded_at: None,
        trace_id: None,
        span_id: None,
            correlation_id: CorrelationId::new("c").unwrap(),
            causation_id: None,
            payload,
        };
        let back: EventEnvelope = serde_json::from_value(serde_json::to_value(&event).unwrap()).unwrap();
        prop_assert_eq!(back, event);
    }

    // ---- capabilities / versions -------------------------------------------

    #[test]
    fn capability_validation_matches_grammar(s in "[a-z0-9_.-]{0,30}") {
        let grammar_ok = !s.is_empty()
            && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
            && s.split('.').all(|seg| !seg.is_empty());
        prop_assert_eq!(Capability::new(s.clone()).is_ok(), grammar_ok);
    }

    #[test]
    fn capability_set_roundtrips_sorted_and_deduped(names in prop::collection::vec("[a-z][a-z0-9_]{0,10}(\\.[a-z0-9_]{1,6}){0,2}", 0..8)) {
        let set = CapabilitySet::try_from_names(names.clone()).unwrap();
        let value = serde_json::to_value(&set).unwrap();
        let arr: Vec<String> = serde_json::from_value(value.clone()).unwrap();
        let mut expected = names;
        expected.sort();
        expected.dedup();
        prop_assert_eq!(arr, expected);
        let back: CapabilitySet = serde_json::from_value(value).unwrap();
        prop_assert_eq!(back, set);
    }

    #[test]
    fn negotiation_picks_highest_common_version(
        cmin in 0u32..20, clen in 0u32..10, smin in 0u32..20, slen in 0u32..10,
    ) {
        let client = VersionRange::new(ProtocolVersion::new(cmin), ProtocolVersion::new(cmin + clen)).unwrap();
        let server = VersionRange::new(ProtocolVersion::new(smin), ProtocolVersion::new(smin + slen)).unwrap();
        let expected = (cmin..=cmin + clen).rev().find(|v| (smin..=smin + slen).contains(v));
        match (negotiate(client, server), expected) {
            (Ok(v), Some(e)) => prop_assert_eq!(v.get(), e),
            (Err(_), None) => {}
            (got, exp) => prop_assert!(false, "got {:?}, expected {:?}", got, exp),
        }
    }

    // ---- GapDetector ---------------------------------------------------------

    /// In-order delivery with arbitrary duplicate redeliveries never reports a
    /// gap and converges on the final sequence.
    #[test]
    fn gap_detector_in_order_with_duplicates(n in 1u64..60, dups in prop::collection::vec(0u64..60, 0..60)) {
        let mut d = GapDetector::new(0);
        let mut dup_iter = dups.into_iter();
        for seq in 1..=n {
            prop_assert_eq!(d.observe(seq), Observation::Accept);
            if let Some(dup) = dup_iter.next() {
                let dup = dup % (seq + 1);
                if dup >= 1 {
                    prop_assert_eq!(d.observe(dup), Observation::Duplicate);
                }
            }
        }
        prop_assert_eq!(d.last_sequence(), n);
        prop_assert!(!d.has_open_gap());
    }

    /// Whatever arrives, the cursor never moves backwards and never skips.
    #[test]
    fn gap_detector_cursor_is_monotonic_and_contiguous(seqs in prop::collection::vec(0u64..40, 0..120)) {
        let mut d = GapDetector::new(0);
        let mut prev = 0;
        for s in seqs {
            let before = d.last_sequence();
            match d.observe(s) {
                Observation::Accept => prop_assert_eq!(d.last_sequence(), before + 1),
                Observation::Duplicate | Observation::Gap(_) => prop_assert_eq!(d.last_sequence(), before),
            }
            prop_assert!(d.last_sequence() >= prev);
            prev = d.last_sequence();
        }
    }

    /// Shuffled delivery followed by a full in-order replay always converges.
    #[test]
    fn gap_detector_converges_after_replay(order in Just((1u64..=30).collect::<Vec<_>>()).prop_shuffle()) {
        let mut d = GapDetector::new(0);
        for s in order {
            let _ = d.observe(s);
        }
        // Recovery: replay everything after the cursor, in order.
        for s in (d.last_sequence() + 1)..=30 {
            prop_assert_eq!(d.observe(s), Observation::Accept);
        }
        prop_assert_eq!(d.last_sequence(), 30);
        prop_assert!(!d.has_open_gap());
    }

    // ---- TextAccumulator -------------------------------------------------------

    /// Chunks delivered in order with duplicates and overlapping re-sends
    /// reconstruct exactly the original text.
    #[test]
    fn text_accumulator_reconstructs_text(text in "\\PC{0,60}", cuts in prop::collection::vec(any::<prop::sample::Index>(), 0..8), resend in any::<bool>()) {
        let boundaries: Vec<usize> = {
            let mut b: Vec<usize> = cuts.iter().map(|i| {
                let mut at = i.index(text.len() + 1);
                while !text.is_char_boundary(at) { at -= 1; }
                at
            }).collect();
            b.push(0);
            b.push(text.len());
            b.sort_unstable();
            b.dedup();
            b
        };
        let mut acc = TextAccumulator::default();
        for w in boundaries.windows(2) {
            let (start, end) = (w[0], w[1]);
            let outcome = acc.apply(start as u64, &text[start..end]);
            prop_assert_eq!(outcome, ApplyOutcome::Applied);
            if resend {
                prop_assert_eq!(acc.apply(start as u64, &text[start..end]), ApplyOutcome::Duplicate);
            }
        }
        prop_assert_eq!(acc.text(), text.as_str());
    }
}
