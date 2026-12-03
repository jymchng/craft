//! Ephemeral stream update mapping
//! ([`EphemeralEvent`] to [`craft_protocol::events::StreamUpdate`]).
//!
//! Unlike durable events, whose stored payload is the wire payload, stream
//! updates are mapped field by field: the domain payloads carry a per-entity
//! index, the wire payloads carry byte offsets (`ItemDeltaPayload.offset`,
//! `LogChunk.offset`) so clients can splice idempotently. The offset is
//! computed by the producer side (the worker gateway) and travels on the
//! [`EphemeralEvent`].
//!
//! | Domain payload | `kind` | Wire payload |
//! |---|---|---|
//! | `ItemDeltaPayload` | `item.delta` | `ItemDeltaPayload {item_id, field: "text", offset, delta}` |
//! | `ToolExecutionOutputPayload` | `tool.execution.output` | `ToolOutputPayload {tool_execution_id, chunk}` |
//! | `ProcessOutputPayload` | `process.output` | `ProcessOutputPayload {process_id, chunk}` |
//! | `AgentProgressPayload` | `agent.progress` | `AgentProgressStreamPayload {delegation_id, message, percent?}` |
//!
//! The domain's `log` output stream (structured progress text of a tool) has
//! no wire counterpart and is sent as `combined`.

use craft_application::ports::EphemeralEvent;
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::OutputStream;
use craft_domain::sequence::Sequence;
use craft_protocol::dto::{LogChunk, LogStream};
use craft_protocol::events::{
    AgentProgressStreamPayload, ItemDeltaPayload, ProcessOutputPayload, StreamUpdate,
    ToolOutputPayload,
};
use craft_protocol::ids::{DelegationId, ItemId, ProcessId, ToolExecutionId, TurnId};
use serde_json::Value;

use super::common::{HandlerError, HandlerResult, wire};

fn to_value<T: serde::Serialize>(p: &T) -> HandlerResult<Value> {
    serde_json::to_value(p)
        .map_err(|e| HandlerError::Rpc(crate::error_map::internal_error(&e.to_string(), None)))
}

fn unrepresentable(what: &str) -> HandlerError {
    HandlerError::Rpc(crate::error_map::internal_error(what, None))
}

const fn log_stream(stream: OutputStream) -> LogStream {
    match stream {
        OutputStream::Stdout => LogStream::Stdout,
        OutputStream::Stderr => LogStream::Stderr,
        OutputStream::Log => LogStream::Combined,
    }
}

/// The wire entity key of `frame` (what
/// [`StreamUpdate::entity_key`] returns for its mapped form), without mapping
/// the payload. `None` when the frame is not a stream payload.
#[must_use]
pub fn entity_key(frame: &EphemeralEvent) -> Option<String> {
    let kind = &frame.event.event_type;
    match &frame.event.payload {
        EventPayload::ItemDelta(p) => Some(format!("{kind}|{}", p.item_id)),
        EventPayload::ToolExecutionOutput(p) => Some(format!("{kind}|{}", p.tool_execution_id)),
        EventPayload::ProcessOutput(p) => Some(format!("{kind}|{}", p.process_id)),
        EventPayload::AgentProgress(p) => Some(format!("{kind}|{}", p.delegation_id)),
        _ => None,
    }
}

/// Maps a live-only stream update to its wire form.
///
/// # Errors
///
/// An internal error when the update is not a stream payload, lacks the
/// offset its kind needs, or names an identifier that is not representable on
/// the wire. The caller drops such an update; it never fails a subscription.
pub fn stream_update(frame: &EphemeralEvent) -> HandlerResult<StreamUpdate> {
    let event = &frame.event;
    let mut update = StreamUpdate {
        kind: event.event_type.to_string(),
        turn_id: event.turn_id.as_ref().map(wire::<TurnId>).transpose()?,
        item_id: None,
        tool_execution_id: None,
        process_id: None,
        delegation_id: None,
        stream_seq: frame.stream_seq,
        base_sequence: frame.anchor.map_or(0, Sequence::get),
        gap: frame.gap,
        occurred_at: event.timestamp,
        payload: Value::Null,
    };
    let offset = |what: &str| frame.offset.ok_or_else(|| unrepresentable(what));
    match &event.payload {
        EventPayload::ItemDelta(p) => {
            let item_id: ItemId = wire(&p.item_id)?;
            update.payload = to_value(&ItemDeltaPayload {
                item_id: item_id.clone(),
                field: "text".to_owned(),
                offset: offset("item delta without an offset")?,
                delta: p.text.clone(),
            })?;
            update.item_id = Some(item_id);
        }
        EventPayload::ToolExecutionOutput(p) => {
            let id: ToolExecutionId = wire(&p.tool_execution_id)?;
            update.payload = to_value(&ToolOutputPayload {
                tool_execution_id: id.clone(),
                chunk: LogChunk {
                    offset: offset("tool output without an offset")?,
                    stream: log_stream(p.stream),
                    text: p.text.clone(),
                    timestamp: Some(event.timestamp),
                },
            })?;
            update.tool_execution_id = Some(id);
        }
        EventPayload::ProcessOutput(p) => {
            let id: ProcessId = wire(&p.process_id)?;
            update.payload = to_value(&ProcessOutputPayload {
                process_id: id.clone(),
                chunk: LogChunk {
                    offset: offset("process output without an offset")?,
                    stream: log_stream(p.stream),
                    text: p.text.clone(),
                    timestamp: Some(event.timestamp),
                },
            })?;
            update.process_id = Some(id);
        }
        EventPayload::AgentProgress(p) => {
            let id: DelegationId = wire(&p.delegation_id)?;
            update.payload = to_value(&AgentProgressStreamPayload {
                delegation_id: id.clone(),
                message: p.message.clone(),
                percent: p.percent,
                tool_call_count: p.tool_call_count,
                last_tool: p.last_tool.clone(),
            })?;
            update.delegation_id = Some(id);
        }
        _ => return Err(unrepresentable("not a stream payload")),
    }
    Ok(update)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use chrono::{TimeZone, Utc};
    use craft_domain::events::NewEvent;
    use craft_domain::events::payloads::{
        AgentProgressPayload, EmptyPayload, ItemDeltaPayload as DomainDelta,
        ProcessOutputPayload as DomainProcessOutput, ToolExecutionOutputPayload,
    };
    use craft_domain::ids::{self as did, CausationId, CorrelationId, SessionId};
    use craft_protocol::events::stream_kinds;

    use super::*;

    fn event(payload: EventPayload) -> NewEvent {
        NewEvent::new(
            SessionId::new(),
            payload,
            CorrelationId::new(),
            CausationId::new(),
            Utc.timestamp_opt(1_700_000_000, 0).single().unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn item_delta_maps_to_the_offset_based_wire_payload() {
        let item = did::ItemId::new();
        let turn = did::TurnId::new();
        let ev = event(EventPayload::ItemDelta(DomainDelta {
            item_id: item,
            delta_index: 3,
            text: "lo".into(),
        }))
        .with_turn(turn);
        let mut frame = EphemeralEvent::new(ev, 3)
            .with_offset(3)
            .with_anchor(Some(Sequence::new(104).unwrap()));
        frame.gap = true;
        let u = stream_update(&frame).unwrap();
        assert_eq!(u.kind, stream_kinds::ITEM_DELTA);
        assert_eq!(entity_key(&frame), u.entity_key(), "cheap key matches");
        assert_eq!(u.stream_seq, 3);
        assert_eq!(u.base_sequence, 104);
        assert!(u.gap);
        assert_eq!(u.item_id.as_ref().unwrap().as_str(), item.to_string());
        assert_eq!(u.turn_id.as_ref().unwrap().as_str(), turn.to_string());
        let p: ItemDeltaPayload = u.payload_as().unwrap();
        assert_eq!(
            (p.field.as_str(), p.offset, p.delta.as_str()),
            ("text", 3, "lo")
        );
        assert_eq!(p.item_id, u.item_id.unwrap());
        // The wire form survives a serde roundtrip (what a client receives).
        let wire = serde_json::to_value(stream_update(&frame).unwrap()).unwrap();
        assert_eq!(wire["payload"]["offset"], 3);
        assert_eq!(wire["gap"], true);
    }

    #[test]
    fn output_chunks_and_progress_map_to_their_wire_payloads() {
        let tool = did::ToolExecutionId::new();
        let frame = EphemeralEvent::new(
            event(EventPayload::ToolExecutionOutput(
                ToolExecutionOutputPayload {
                    tool_execution_id: tool,
                    stream: OutputStream::Stderr,
                    chunk_index: 2,
                    text: "warning\n".into(),
                },
            )),
            2,
        )
        .with_offset(40);
        let u = stream_update(&frame).unwrap();
        assert_eq!(entity_key(&frame), u.entity_key());
        assert_eq!(u.kind, stream_kinds::TOOL_EXECUTION_OUTPUT);
        assert_eq!(u.base_sequence, 0, "unknown anchor");
        assert!(!u.gap);
        let p: ToolOutputPayload = u.payload_as().unwrap();
        assert_eq!(p.chunk.offset, 40);
        assert_eq!(p.chunk.stream, LogStream::Stderr);
        assert_eq!(p.chunk.text, "warning\n");

        let process = did::ProcessId::new();
        let frame = EphemeralEvent::new(
            event(EventPayload::ProcessOutput(DomainProcessOutput {
                process_id: process,
                stream: OutputStream::Log,
                chunk_index: 1,
                text: "x".into(),
            })),
            1,
        )
        .with_offset(0);
        let u = stream_update(&frame).unwrap();
        assert_eq!(entity_key(&frame), u.entity_key());
        let p: ProcessOutputPayload = u.payload_as().unwrap();
        assert_eq!(p.chunk.stream, LogStream::Combined);
        assert_eq!(u.process_id.unwrap().as_str(), process.to_string());

        let delegation = did::DelegationId::new();
        let frame = EphemeralEvent::new(
            event(EventPayload::AgentProgress(AgentProgressPayload {
                delegation_id: delegation,
                message: "reading".into(),
                percent: Some(25),
                tool_call_count: None,
                last_tool: None,
            })),
            4,
        );
        let u = stream_update(&frame).unwrap();
        assert_eq!(entity_key(&frame), u.entity_key());
        assert_eq!(u.kind, stream_kinds::AGENT_PROGRESS);
        let p: AgentProgressStreamPayload = u.payload_as().unwrap();
        assert_eq!((p.message.as_str(), p.percent), ("reading", Some(25)));
        assert_eq!(u.delegation_id.unwrap().as_str(), delegation.to_string());
    }

    #[test]
    fn unplaceable_and_foreign_payloads_are_refused() {
        // An item delta without an offset cannot be spliced by a client.
        let frame = EphemeralEvent::new(
            event(EventPayload::ItemDelta(DomainDelta {
                item_id: did::ItemId::new(),
                delta_index: 1,
                text: "x".into(),
            })),
            1,
        );
        assert!(stream_update(&frame).is_err());
        let frame = EphemeralEvent::new(event(EventPayload::TurnStarted(EmptyPayload {})), 1);
        assert!(stream_update(&frame).is_err());
        assert_eq!(entity_key(&frame), None);
    }
}
