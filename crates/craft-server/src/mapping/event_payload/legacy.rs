//! Byte offsets for **sequenced** stream chunks.
//!
//! Since ADR 0015 `item.delta`, `tool.execution.output` and `process.output`
//! are live-only (`stream.notify`) and are never written to the event log.
//! Logs written before that still contain them as durable events whose stored
//! payload has a per-entity index but no offset, while the documented wire
//! payloads (`ItemDeltaPayload.offset`, `LogChunk.offset`) are offset based.
//!
//! The offset of a chunk is the number of bytes of the same entity (and, for
//! output, the same stream) that precede it. Only when a batch contains such
//! events, the session's stream events are scanned once from the start of the
//! retained log up to the batch and the running lengths recorded per
//! sequence. Sessions written by current servers never take this path.
//!
//! If the scan cannot be completed (history before the batch was archived,
//! or the store failed) the offsets of the affected chunks are `0`-based from
//! where the scan could start; clients still receive the text, and
//! `item.completed` carries the authoritative content regardless.

use std::collections::HashMap;

use craft_application::ports::MAX_PAGE_LIMIT;
use craft_application::services::Ports;
use craft_domain::events::payloads::OutputStream;
use craft_domain::events::{Event, EventKind, EventPayload as P, EventType};
use craft_domain::sequence::Sequence;

/// The entity (and sub-stream) a chunk extends, and its length.
fn chunk_of(ev: &Event) -> Option<(String, u64)> {
    let stream = |s: OutputStream| match s {
        OutputStream::Stdout => "o",
        OutputStream::Stderr => "e",
        OutputStream::Log => "l",
    };
    let (key, text) = match &ev.envelope.payload {
        P::ItemDelta(p) => (format!("i|{}", p.item_id), &p.text),
        P::ToolExecutionOutput(p) => (
            format!("t|{}|{}", p.tool_execution_id, stream(p.stream)),
            &p.text,
        ),
        P::ProcessOutput(p) => (format!("p|{}|{}", p.process_id, stream(p.stream)), &p.text),
        _ => return None,
    };
    Some((key, u64::try_from(text.len()).unwrap_or(u64::MAX)))
}

/// Offsets, by event sequence, of every sequenced stream chunk in `events`.
pub(super) async fn offsets(ports: &Ports, events: &[&Event]) -> HashMap<u64, u64> {
    let mut out = HashMap::new();
    let Some(through) = events
        .iter()
        .filter(|e| chunk_of(e).is_some())
        .map(|e| e.sequence)
        .max()
    else {
        return out;
    };
    let Some(session) = events.first().map(|e| e.session_id()) else {
        return out;
    };
    let kinds = [
        EventKind::Known(EventType::ItemDelta),
        EventKind::Known(EventType::ToolExecutionOutput),
        EventKind::Known(EventType::ProcessOutput),
    ];
    let mut running: HashMap<String, u64> = HashMap::new();
    let mut after: Option<Sequence> = None;
    'scan: loop {
        let page = match ports
            .events
            .read_by_type(&session, &kinds, after, MAX_PAGE_LIMIT)
            .await
        {
            Ok(page) => page,
            Err(e) => {
                tracing::debug!(
                    component = "server",
                    error = %e,
                    "event mapping: earlier stream chunks are not readable; offsets restart"
                );
                break;
            }
        };
        let full = page.len() >= usize::try_from(MAX_PAGE_LIMIT).unwrap_or(usize::MAX);
        for ev in &page {
            if ev.sequence > through {
                break 'scan;
            }
            if let Some((key, len)) = chunk_of(ev) {
                let at = running.entry(key).or_insert(0);
                out.insert(ev.sequence.get(), *at);
                *at = at.saturating_add(len);
            }
            after = Some(ev.sequence);
        }
        if !full {
            break;
        }
    }
    // Chunks the scan did not reach (it failed early): continue from what is
    // known, in batch order.
    for ev in events {
        if out.contains_key(&ev.sequence.get()) {
            continue;
        }
        if let Some((key, len)) = chunk_of(ev) {
            let at = running.entry(key).or_insert(0);
            out.insert(ev.sequence.get(), *at);
            *at = at.saturating_add(len);
        }
    }
    out
}
