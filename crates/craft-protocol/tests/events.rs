//! Gap detection, batches, filters, streaming and cursor semantics.

// Test helpers (outside `#[test]` fns) may unwrap: failing loudly is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_protocol::dto::ItemKind;
use craft_protocol::error::ErrorKind;
use craft_protocol::events::streaming::{ApplyOutcome, ItemDeltaPayload, TextAccumulator};
use craft_protocol::events::{
    BatchError, BatchOutcome, CursorExpiredDetails, CursorInvalidDetails, EventBatch,
    EventEnvelope, EventFilter, GapDetector, Observation, SubscriptionPhase, cursor_expired_error,
    cursor_invalid_error, event_types,
};
use craft_protocol::ids::{CorrelationId, EventId, SessionId};
use serde_json::json;

fn sid() -> SessionId {
    "ses_01J".parse().unwrap()
}

fn event(seq: u64, event_type: &str) -> EventEnvelope {
    EventEnvelope {
        event_id: EventId::new(format!("evt_{seq}")).unwrap(),
        event_type: event_type.to_owned(),
        schema_version: 1,
        sequence: seq,
        session_id: sid(),
        turn_id: None,
        runtime_id: None,
        runtime_generation: None,
        execution_id: None,
        agent_id: None,
        timestamp: "2026-12-01T10:00:00Z".parse().unwrap(),
        occurred_at: None,
        recorded_at: None,
        trace_id: None,
        span_id: None,
        correlation_id: CorrelationId::new("c").unwrap(),
        causation_id: None,
        payload: json!({}),
    }
}

fn batch(after: u64, through: u64, seqs: &[u64]) -> EventBatch {
    EventBatch {
        subscription_id: None,
        session_id: sid(),
        phase: SubscriptionPhase::Live,
        after_sequence: after,
        through_sequence: through,
        events: seqs.iter().map(|s| event(*s, "turn.started")).collect(),
    }
}

// ---- GapDetector -----------------------------------------------------------

#[test]
fn in_order_events_are_accepted() {
    let mut d = GapDetector::new(0);
    for seq in 1..=5 {
        assert_eq!(d.observe(seq), Observation::Accept);
    }
    assert_eq!(d.last_sequence(), 5);
    assert!(!d.has_open_gap());
}

#[test]
fn duplicates_are_skipped_idempotently() {
    let mut d = GapDetector::new(10);
    assert_eq!(d.observe(11), Observation::Accept);
    for _ in 0..3 {
        assert_eq!(d.observe(11), Observation::Duplicate);
    }
    assert_eq!(
        d.observe(5),
        Observation::Duplicate,
        "old events are duplicates too"
    );
    assert_eq!(d.last_sequence(), 11, "duplicates never move the cursor");
}

#[test]
fn gap_is_reported_once_with_replay_request() {
    let mut d = GapDetector::new(10);
    let Observation::Gap(gap) = d.observe(14) else {
        panic!("expected gap");
    };
    assert_eq!((gap.expected, gap.received, gap.is_new), (11, 14, true));
    assert!(d.has_open_gap());
    assert_eq!(d.last_sequence(), 10, "the cursor does not skip the hole");

    // A follow-up arrival while the gap is open is not a *new* gap.
    let Observation::Gap(again) = d.observe(15) else {
        panic!("expected gap");
    };
    assert!(!again.is_new);

    let req = d.replay_request(sid());
    assert_eq!(req.after_sequence, 10);
}

#[test]
fn out_of_order_delivery_recovers_via_redelivery() {
    let mut d = GapDetector::new(4);
    assert!(matches!(d.observe(7), Observation::Gap(_)));
    // Replay fills the hole in order, then the original event is redelivered.
    assert_eq!(d.observe(5), Observation::Accept);
    assert!(
        d.has_open_gap(),
        "gap stays open until the missing range is covered"
    );
    assert_eq!(d.observe(6), Observation::Accept);
    assert_eq!(d.observe(7), Observation::Accept);
    assert!(!d.has_open_gap());
    assert_eq!(d.last_sequence(), 7);
    // After recovery a fresh gap is "new" again.
    assert!(matches!(d.observe(10), Observation::Gap(g) if g.is_new));
}

#[test]
fn reset_rebases_after_a_snapshot() {
    let mut d = GapDetector::new(3);
    assert!(matches!(d.observe(900), Observation::Gap(_)));
    d.reset(899);
    assert!(!d.has_open_gap());
    assert_eq!(d.last_sequence(), 899);
    assert_eq!(d.observe(900), Observation::Accept);
    assert_eq!(d.observe(100), Observation::Duplicate);
}

#[test]
fn coverage_handles_filtered_streams() {
    // Filtered subscription: only some sequences are delivered but ranges are contiguous.
    let mut d = GapDetector::new(0);
    assert_eq!(d.observe_coverage(0, 10), Observation::Accept);
    assert_eq!(d.observe_coverage(10, 25), Observation::Accept);
    assert_eq!(d.observe_coverage(10, 25), Observation::Duplicate);
    assert_eq!(d.observe_coverage(5, 20), Observation::Duplicate);
    // Overlapping batch advances.
    assert_eq!(d.observe_coverage(20, 30), Observation::Accept);
    // A batch that skips a range is a gap.
    let Observation::Gap(g) = d.observe_coverage(40, 50) else {
        panic!("expected gap");
    };
    assert_eq!(g.expected, 31);
    assert_eq!(d.last_sequence(), 30);
}

#[test]
fn process_batch_returns_only_fresh_events() {
    let mut d = GapDetector::new(5);
    // Overlapping redelivery: 5 and 6 were seen, 7 is new... here 6 was not; cursor is 5.
    let b = batch(3, 8, &[4, 5, 6, 7, 8]);
    match d.process_batch(&b) {
        BatchOutcome::Accepted { fresh } => {
            let seqs: Vec<u64> = fresh.iter().map(|e| e.sequence).collect();
            assert_eq!(seqs, vec![6, 7, 8]);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(d.last_sequence(), 8);
    assert!(matches!(d.process_batch(&b), BatchOutcome::Duplicate));
    let gap = batch(20, 22, &[21, 22]);
    assert!(matches!(d.process_batch(&gap), BatchOutcome::Gap(g) if g.expected == 9));
}

#[test]
fn empty_live_marker_batch_is_accepted() {
    // The replay -> live switch marker: no events, covers up to the high watermark.
    let mut d = GapDetector::new(0);
    d.observe_coverage(0, 104);
    let marker = batch(104, 104, &[]);
    assert!(matches!(d.process_batch(&marker), BatchOutcome::Duplicate));
    assert!(marker.validate().is_ok());
}

// ---- EventBatch validation -------------------------------------------------

#[test]
fn batch_validation_catches_structural_violations() {
    assert!(batch(0, 3, &[1, 2, 3]).validate().is_ok());
    assert!(
        batch(0, 10, &[2, 9]).validate().is_ok(),
        "filtered batches may skip sequences"
    );
    assert!(matches!(
        batch(5, 3, &[]).validate(),
        Err(BatchError::InvertedRange { .. })
    ));
    assert!(matches!(
        batch(0, 3, &[1, 4]).validate(),
        Err(BatchError::OutOfRange { sequence: 4, .. })
    ));
    assert!(matches!(
        batch(2, 5, &[2, 3]).validate(),
        Err(BatchError::OutOfRange { sequence: 2, .. })
    ));
    assert!(matches!(
        batch(0, 5, &[3, 2]).validate(),
        Err(BatchError::NotAscending { .. })
    ));
    assert!(matches!(
        batch(0, 5, &[3, 3]).validate(),
        Err(BatchError::NotAscending { .. })
    ));
    let mut other = batch(0, 5, &[1]);
    other.events[0].session_id = "ses_other".parse().unwrap();
    assert!(matches!(
        other.validate(),
        Err(BatchError::WrongSession { .. })
    ));
}

// ---- EventFilter -----------------------------------------------------------

#[test]
fn event_filter_patterns() {
    let all = EventFilter::default();
    assert!(all.is_unfiltered());
    assert!(all.matches_type("anything.at.all"));

    let f = EventFilter {
        types: vec!["tool.*".into(), "turn.completed".into()],
        exclude_types: vec!["tool.execution.output".into()],
        turn_id: None,
    };
    assert!(f.matches_type("tool.execution.started"));
    assert!(!f.matches_type("tool.execution.output"));
    assert!(f.matches_type("turn.completed"));
    assert!(!f.matches_type("turn.started"));
    assert!(
        !f.matches_type("toolbox.opened"),
        "`tool.*` must not match `toolbox.*`"
    );
    assert!(!f.is_unfiltered());
}

// ---- streaming -------------------------------------------------------------

#[test]
fn text_accumulator_is_idempotent_and_detects_gaps() {
    let mut acc = TextAccumulator::default();
    assert_eq!(acc.apply(0, "Hello"), ApplyOutcome::Applied);
    assert_eq!(acc.apply(0, "Hello"), ApplyOutcome::Duplicate);
    assert_eq!(acc.apply(2, "llo"), ApplyOutcome::Duplicate);
    // Overlapping re-send contributes only its new suffix.
    assert_eq!(acc.apply(3, "lo, world"), ApplyOutcome::Applied);
    assert_eq!(acc.text(), "Hello, world");
    assert_eq!(acc.apply(100, "x"), ApplyOutcome::Gap { expected: 12 });
    // The final item always wins over accumulated partial content.
    acc.finish_with("Hello, world!");
    assert_eq!(acc.text(), "Hello, world!");
}

#[test]
fn text_accumulator_handles_multibyte_boundaries() {
    let mut acc = TextAccumulator::default();
    assert_eq!(acc.apply(0, "é"), ApplyOutcome::Applied); // 2 bytes
    // An overlap that would split a character is reported as a gap, not a panic.
    assert_eq!(acc.apply(1, "é!"), ApplyOutcome::Gap { expected: 2 });
    assert_eq!(acc.apply(2, "!"), ApplyOutcome::Applied);
    assert_eq!(acc.text(), "é!");
}

#[test]
fn item_delta_payload_roundtrips_with_default_field() {
    let p: ItemDeltaPayload = serde_json::from_value(json!({
        "item_id": "itm_1", "offset": 3, "delta": "lo"
    }))
    .unwrap();
    assert_eq!(p.field, "text");
    assert!(event_types::is_partial_content(event_types::ITEM_DELTA));
    assert!(!event_types::is_partial_content(
        event_types::ITEM_COMPLETED
    ));
    assert!(event_types::is_terminal(event_types::ITEM_COMPLETED));
    assert_eq!(ItemKind::from_wire("tool_call"), ItemKind::ToolCall);
}

// ---- cursor semantics ------------------------------------------------------

#[test]
fn cursor_errors_have_documented_shape() {
    let expired = cursor_expired_error(&CursorExpiredDetails {
        session_id: sid(),
        requested_after_sequence: 3,
        earliest_available_sequence: 120,
        head_sequence: 400,
        snapshot_required: true,
    });
    assert_eq!(expired.code.as_i64(), -32008);
    assert_eq!(expired.kind(), ErrorKind::CursorExpired);
    assert!(!expired.is_retryable());
    let data = expired.error_data().unwrap();
    assert_eq!(
        data.details.unwrap()["earliest_available_sequence"],
        json!(120)
    );

    let invalid = cursor_invalid_error(&CursorInvalidDetails {
        reason: "after_sequence 900 is beyond the session head 400".into(),
        head_sequence: Some(400),
    });
    assert_eq!(invalid.code.as_i64(), -32007);
    assert_eq!(invalid.kind(), ErrorKind::CursorInvalid);
}
