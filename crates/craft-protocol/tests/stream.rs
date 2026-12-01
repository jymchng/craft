//! `stream.notify`: golden fixture, serde roundtrips, forward compatibility,
//! the sequencing contract and documentation consistency.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use craft_protocol::capabilities::{CapabilitySet, names};
use craft_protocol::events::streaming::{ApplyOutcome, TextAccumulator};
use craft_protocol::events::{
    AgentProgressStreamPayload, ItemDeltaPayload, METHOD_STREAM_NOTIFY, ProcessOutputPayload,
    ServerNotification, StreamNotifyParams, StreamObservation, StreamSequencer, StreamUpdate,
    ToolOutputPayload, event_types, stream_kinds,
};
use craft_protocol::ids::{
    DelegationId, ItemId, ProcessId, SessionId, SubscriptionId, ToolExecutionId, TurnId,
};
use craft_protocol::jsonrpc::Message;
use proptest::prelude::*;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn doc(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/api")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

fn parse_fixture() -> StreamNotifyParams {
    let Message::Notification(n) =
        Message::from_value(fixture("rpc_notification_stream_notify")).unwrap()
    else {
        panic!("expected a notification");
    };
    let Some(ServerNotification::Stream(params)) =
        ServerNotification::parse(&n.method, n.params).unwrap()
    else {
        panic!("expected stream.notify");
    };
    params
}

// ---- golden ----------------------------------------------------------------

#[test]
fn golden_frame_roundtrips_exactly() {
    let original = fixture("rpc_notification_stream_notify");
    let message = Message::from_value(original.clone()).unwrap();
    let again: Value = serde_json::from_str(&message.to_json_string()).unwrap();
    assert_eq!(again, original, "frame changed after a JSON-RPC roundtrip");

    // Typed roundtrip: parse into the notification and build the frame again.
    let params = parse_fixture();
    let rebuilt = ServerNotification::Stream(params).into_notification();
    assert_eq!(rebuilt.method, METHOD_STREAM_NOTIFY);
    assert_eq!(
        serde_json::to_value(&rebuilt).unwrap(),
        original,
        "typed roundtrip changed the frame"
    );
}

#[test]
fn golden_frame_has_every_kind_with_a_typed_payload() {
    let params = parse_fixture();
    assert_eq!(params.session_id.as_str(), "ses_01JSESSION");
    assert_eq!(params.subscription_id.unwrap().as_str(), "sub_01JSUB");
    let kinds: Vec<&str> = params.updates.iter().map(|u| u.kind.as_str()).collect();
    for kind in stream_kinds::ALL {
        assert!(kinds.contains(kind), "fixture lacks kind {kind}");
    }
    for u in &params.updates {
        assert!(u.is_known_kind());
        assert!(u.entity_key().is_some());
        match u.kind.as_str() {
            stream_kinds::ITEM_DELTA => {
                let p: ItemDeltaPayload = u.payload_as().unwrap();
                assert_eq!(Some(&p.item_id), u.item_id.as_ref());
                assert_eq!(p.field, "text");
            }
            stream_kinds::TOOL_EXECUTION_OUTPUT => {
                let p: ToolOutputPayload = u.payload_as().unwrap();
                assert_eq!(Some(&p.tool_execution_id), u.tool_execution_id.as_ref());
            }
            stream_kinds::PROCESS_OUTPUT => {
                let p: ProcessOutputPayload = u.payload_as().unwrap();
                assert_eq!(Some(&p.process_id), u.process_id.as_ref());
                assert_eq!(p.chunk.offset, 512);
            }
            stream_kinds::AGENT_PROGRESS => {
                let p: AgentProgressStreamPayload = u.payload_as().unwrap();
                assert_eq!(Some(&p.delegation_id), u.delegation_id.as_ref());
                assert_eq!(p.percent, Some(40));
            }
            other => panic!("unexpected kind {other}"),
        }
    }
    // The second delta announces a sender-side drop.
    assert!(!params.updates[0].gap);
    assert!(params.updates[1].gap);
    assert_eq!(params.updates[1].stream_seq, 4);
}

#[test]
fn the_fixture_drives_the_reference_client_helpers() {
    let params = parse_fixture();
    let mut seq = StreamSequencer::default();
    let mut text = TextAccumulator::default();
    let mut outcomes = Vec::new();
    for u in params
        .updates
        .iter()
        .filter(|u| u.kind == stream_kinds::ITEM_DELTA)
    {
        outcomes.push(seq.observe(u));
        let p: ItemDeltaPayload = u.payload_as().unwrap();
        let _ = text.apply(p.offset, &p.delta);
    }
    assert_eq!(
        outcomes,
        vec![
            StreamObservation::Fresh,
            StreamObservation::Loss { expected: 2 }
        ]
    );
    // The lost range is a hole the accumulator refuses to paper over.
    assert_eq!(text.text(), "Hel");
    assert_eq!(text.apply(8, "rld"), ApplyOutcome::Gap { expected: 3 });
    // After refetching the durable snapshot the later delta splices on, and
    // an overlapping one contributes only its new suffix.
    text.finish_with("Hello wo");
    assert_eq!(text.apply(8, "rld"), ApplyOutcome::Applied);
    assert_eq!(text.apply(6, "world"), ApplyOutcome::Duplicate);
    assert_eq!(text.text(), "Hello world");
}

// ---- the durable snapshot notice ---------------------------------------------

/// `message.updated` is the durable counterpart of the live deltas: it says
/// that a newer snapshot is stored and what it covers, and carries no text.
#[test]
fn snapshot_notice_fixture_roundtrips_and_carries_no_content() {
    use craft_protocol::events::{EventEnvelope, MessageEventPayload, MessageSnapshotInfo};
    let original = fixture("event_message_updated_snapshot");
    let envelope: EventEnvelope = serde_json::from_value(original.clone()).unwrap();
    assert_eq!(serde_json::to_value(&envelope).unwrap(), original);
    assert_eq!(envelope.event_type, event_types::MESSAGE_UPDATED);
    assert!(envelope.is_known_type());

    let payload: MessageEventPayload = envelope.payload_as().unwrap();
    assert_eq!(serde_json::to_value(&payload).unwrap(), original["payload"]);
    assert_eq!(
        payload.snapshot,
        Some(MessageSnapshotInfo {
            through_stream_seq: 16,
            text_bytes: 4096,
        })
    );
    assert!(payload.entry.partial);
    assert!(payload.entry.content.is_empty());
    assert_eq!(payload.entry.item_id.unwrap().as_str(), "itm_01JASSIST");

    // A client that tracks the live stream decides from the notice alone
    // whether it needs the stored text: here it is behind (hole after 3 bytes).
    let mut text = TextAccumulator::default();
    let _ = text.apply(0, "Hel");
    assert!((text.text().len() as u64) < 4096);

    // The field is additive: entries without it (every other `message.*`
    // event, older servers) still decode, and it is absent when unset.
    let mut plain = original["payload"].clone();
    plain.as_object_mut().unwrap().remove("snapshot");
    let payload: MessageEventPayload = serde_json::from_value(plain.clone()).unwrap();
    assert!(payload.snapshot.is_none());
    assert_eq!(serde_json::to_value(&payload).unwrap(), plain);
}

// ---- forward compatibility -------------------------------------------------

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
fn unknown_fields_are_ignored() {
    let mut frame = fixture("rpc_notification_stream_notify");
    add_unknown_fields(&mut frame);
    let Message::Notification(n) = Message::from_value(frame).unwrap() else {
        panic!("expected a notification");
    };
    let Some(ServerNotification::Stream(params)) =
        ServerNotification::parse(&n.method, n.params).unwrap()
    else {
        panic!("expected stream.notify");
    };
    assert_eq!(params.updates.len(), 5);
    // Typed payload views tolerate extra members too.
    let p: ItemDeltaPayload = params.updates[0].payload_as().unwrap();
    assert_eq!(p.delta, "Hel");
}

#[test]
fn unknown_kinds_and_missing_optionals_are_tolerated() {
    let params: StreamNotifyParams = serde_json::from_value(json!({
        "session_id": "ses_1",
        "updates": [
            // A kind from a future revision, naming no entity this revision knows.
            {"kind": "x.future.kind", "stream_seq": 9,
             "occurred_at": "2026-12-01T10:00:00Z", "future_id": "fut_1"},
            // The minimum a known kind needs.
            {"kind": "item.delta", "item_id": "itm_1", "stream_seq": 1,
             "occurred_at": "2026-12-01T10:00:00Z"},
        ]
    }))
    .unwrap();
    assert!(params.subscription_id.is_none());
    let future = &params.updates[0];
    assert!(!future.is_known_kind());
    assert!(future.entity_key().is_none());
    assert_eq!(future.base_sequence, 0);
    assert!(!future.gap);
    assert_eq!(future.payload, Value::Null);
    let mut seq = StreamSequencer::default();
    assert_eq!(seq.observe(future), StreamObservation::Untracked);
    assert_eq!(seq.observe(&params.updates[1]), StreamObservation::Fresh);

    // `updates` itself may be absent (an empty keep-alive from a future server).
    let empty: StreamNotifyParams = serde_json::from_value(json!({"session_id": "ses_1"})).unwrap();
    assert!(empty.updates.is_empty());
}

#[test]
fn a_client_that_predates_stream_notify_ignores_it() {
    // Receivers MUST ignore notifications they do not understand: an unknown
    // method parses to `None`, never to an error.
    assert_eq!(
        ServerNotification::parse("stream.notify.v9", Some(json!({"anything": 1}))).unwrap(),
        None
    );
    // Malformed params of the *known* method are an error, not a panic.
    assert!(ServerNotification::parse(METHOD_STREAM_NOTIFY, Some(json!({"updates": 1}))).is_err());
}

#[test]
fn stream_notify_needs_the_streaming_capability() {
    let note = ServerNotification::Stream(parse_fixture());
    assert_eq!(note.method(), "stream.notify");
    assert_eq!(note.required_capability(), Some(names::STREAMING));
    let caps = CapabilitySet::try_from_names([names::SESSION_SUBSCRIBE]).unwrap();
    assert!(!caps.contains(note.required_capability().unwrap()));
    // The kinds reuse the event type names of the catalog.
    for kind in stream_kinds::ALL {
        assert!(event_types::is_known(kind), "{kind}");
    }
    assert!(!stream_kinds::is_known("turn.started"));
}

// ---- documentation ---------------------------------------------------------

#[test]
fn stream_notify_is_documented() {
    let requests = doc("requests.md");
    assert!(
        requests.contains("| `stream.notify` | notification | `StreamNotifyParams` |"),
        "stream.notify missing from the server-initiated table of requests.md"
    );
    let events = doc("events.md");
    assert!(events.contains("## Ephemeral stream updates"));
    for kind in stream_kinds::ALL {
        assert!(
            events.contains(&format!("| `{kind}` | `")),
            "stream kind {kind} missing from the stream kind table of events.md"
        );
    }
    for needle in [
        "stream.notify",
        "stream_seq",
        "base_sequence",
        "`gap`",
        "sequenceDiagram",
    ] {
        assert!(events.contains(needle), "{needle} missing from events.md");
    }
    let compat = doc("compatibility.md");
    assert!(compat.contains("stream.notify"));
    let protocol = doc("protocol.md");
    assert!(protocol.contains("stream.notify"));
    assert!(protocol.contains("event: stream"));
    let sdk = doc("sdk.md");
    assert!(sdk.contains("SessionEvent::Stream"));
}

// ---- properties ------------------------------------------------------------

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        any::<bool>().prop_map(Value::Bool),
        any::<i32>().prop_map(|n| json!(n)),
        "[ -~]{0,16}".prop_map(Value::String),
    ];
    leaf.prop_recursive(2, 12, 3, |inner| {
        prop::collection::btree_map("[a-z]{1,6}", inner, 0..3)
            .prop_map(|m| Value::Object(m.into_iter().collect()))
    })
}

#[derive(Debug, Clone)]
enum Entity {
    Item,
    Tool,
    Process,
    Delegation,
    None,
}

fn entity() -> impl Strategy<Value = Entity> {
    prop_oneof![
        Just(Entity::Item),
        Just(Entity::Tool),
        Just(Entity::Process),
        Just(Entity::Delegation),
        Just(Entity::None),
    ]
}

fn stream_update() -> impl Strategy<Value = StreamUpdate> {
    (
        prop_oneof![
            Just("item.delta".to_owned()),
            Just("tool.execution.output".to_owned()),
            Just("process.output".to_owned()),
            Just("agent.progress".to_owned()),
            "[a-z]{1,6}\\.[a-z_]{1,8}",
        ],
        entity(),
        "[A-Za-z0-9]{1,12}",
        any::<bool>(),
        any::<u64>(),
        any::<u64>(),
        any::<bool>(),
        0i64..4_000_000_000i64,
        json_value(),
    )
        .prop_map(
            |(kind, entity, id, with_turn, stream_seq, base_sequence, gap, secs, payload)| {
                let mut u = StreamUpdate {
                    kind,
                    turn_id: with_turn.then(|| TurnId::new(format!("trn_{id}")).unwrap()),
                    item_id: None,
                    tool_execution_id: None,
                    process_id: None,
                    delegation_id: None,
                    stream_seq,
                    base_sequence,
                    gap,
                    occurred_at: chrono::DateTime::from_timestamp(secs, 0).unwrap(),
                    payload,
                };
                match entity {
                    Entity::Item => u.item_id = Some(ItemId::new(format!("itm_{id}")).unwrap()),
                    Entity::Tool => {
                        u.tool_execution_id =
                            Some(ToolExecutionId::new(format!("tex_{id}")).unwrap());
                    }
                    Entity::Process => {
                        u.process_id = Some(ProcessId::new(format!("prc_{id}")).unwrap());
                    }
                    Entity::Delegation => {
                        u.delegation_id = Some(DelegationId::new(format!("dlg_{id}")).unwrap());
                    }
                    Entity::None => {}
                }
                u
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn stream_update_roundtrips(update in stream_update()) {
        let value = serde_json::to_value(&update).unwrap();
        let back: StreamUpdate = serde_json::from_value(value.clone()).unwrap();
        prop_assert_eq!(&back, &update);
        // Absent optionals stay absent on the wire.
        let obj = value.as_object().unwrap();
        prop_assert_eq!(obj.contains_key("gap"), update.gap);
        prop_assert_eq!(obj.contains_key("turn_id"), update.turn_id.is_some());
        prop_assert_eq!(obj.contains_key("item_id"), update.item_id.is_some());
    }

    #[test]
    fn stream_notify_roundtrips_through_the_notification(
        updates in prop::collection::vec(stream_update(), 0..6),
        with_sub in any::<bool>(),
    ) {
        let params = StreamNotifyParams {
            subscription_id: with_sub.then(|| SubscriptionId::new("sub_x").unwrap()),
            session_id: SessionId::new("ses_x").unwrap(),
            updates,
        };
        let note = ServerNotification::Stream(params.clone()).into_notification();
        let text = serde_json::to_string(&note).unwrap();
        let Message::Notification(parsed) = Message::parse(&text).unwrap() else {
            panic!("expected a notification");
        };
        let back = ServerNotification::parse(&parsed.method, parsed.params).unwrap();
        prop_assert_eq!(back, Some(ServerNotification::Stream(params)));
    }

    /// Whatever is duplicated, dropped or reordered late, the sequencer hands
    /// out every `stream_seq` at most once, never goes backwards, and reports a
    /// loss exactly when the accepted sequence is not contiguous from 1.
    #[test]
    fn sequencer_accepts_each_seq_once_and_flags_every_hole(
        seqs in prop::collection::vec(1u64..40, 0..120),
    ) {
        let mut s = StreamSequencer::default();
        let mut accepted: Vec<u64> = Vec::new();
        for seq in seqs {
            let u = StreamUpdate {
                kind: "item.delta".into(),
                turn_id: None,
                item_id: Some(ItemId::new("itm_p").unwrap()),
                tool_execution_id: None,
                process_id: None,
                delegation_id: None,
                stream_seq: seq,
                base_sequence: 0,
                gap: false,
                occurred_at: chrono::DateTime::from_timestamp(0, 0).unwrap(),
                payload: Value::Null,
            };
            let previous = accepted.last().copied();
            match s.observe(&u) {
                StreamObservation::Fresh => {
                    prop_assert_eq!(seq, previous.map_or(1, |p| p + 1));
                    accepted.push(seq);
                }
                StreamObservation::Loss { expected } => {
                    prop_assert_eq!(expected, previous.map_or(1, |p| p + 1));
                    prop_assert!(seq > expected);
                    accepted.push(seq);
                }
                StreamObservation::Duplicate => {
                    prop_assert!(previous.is_some_and(|p| seq <= p));
                }
                StreamObservation::Untracked => prop_assert!(false, "entity was named"),
            }
            prop_assert_eq!(s.last_seq(&u), accepted.last().copied());
        }
        prop_assert!(accepted.windows(2).all(|w| w[0] < w[1]));
    }
}
