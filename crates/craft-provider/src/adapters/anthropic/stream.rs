//! Messages API SSE translation.
//!
//! Sequence on the wire: `message_start`, then per content block
//! `content_block_start`, `content_block_delta`*, `content_block_stop`, then
//! `message_delta` (stop reason, cumulative output usage) and `message_stop`;
//! `ping` may appear anywhere and `error` terminates. `Usage` is emitted when
//! `message_delta` arrives, `Finish` at `message_stop`. A body that ends before
//! `message_stop` is an interrupted stream.

use serde_json::Value;

use super::wire::{WireUsage, classify, map_stop_reason};
use crate::adapters::sse_body::SseBody;
use crate::error::{ProviderError, ProviderResult};
use crate::sse::SseEvent;
use crate::stream::{EventStream, StreamEvent};
use crate::transport::HttpResponse;
use crate::types::{FinishReason, Metadata};

/// Pure state machine over decoded event payloads.
#[derive(Debug, Default)]
pub(super) struct EventTranslator {
    request_id: Option<String>,
    usage: WireUsage,
    stop: Option<String>,
    citations: u32,
    finished: bool,
}

/// What handling one payload produced.
#[derive(Debug, Default)]
pub(super) struct Step {
    pub events: Vec<StreamEvent>,
    /// `message_stop` was seen: the stream is complete.
    pub done: bool,
}

fn s(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn usage_of(v: Option<&Value>) -> Option<WireUsage> {
    v.and_then(|u| serde_json::from_value::<WireUsage>(u.clone()).ok())
}

impl EventTranslator {
    pub(super) fn new(request_id: Option<String>) -> Self {
        Self {
            request_id,
            ..Self::default()
        }
    }

    pub(super) fn is_finished(&self) -> bool {
        self.finished
    }

    /// Handles one `data:` payload.
    pub(super) fn on_data(&mut self, data: &str) -> ProviderResult<Step> {
        let v: Value = serde_json::from_str(data)
            .map_err(|e| ProviderError::from_json_error("stream event", &e))?;
        let mut step = Step::default();
        let index = v
            .get("index")
            .and_then(Value::as_u64)
            .and_then(|i| u32::try_from(i).ok())
            .unwrap_or(0);
        match v.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                let m = v.get("message").unwrap_or(&Value::Null);
                if let Some(u) = usage_of(m.get("usage")) {
                    self.usage.merge(&u);
                }
                step.events.push(StreamEvent::Start {
                    id: s(m, "id"),
                    model: s(m, "model"),
                    request_id: self.request_id.clone(),
                });
            }
            Some("content_block_start") => {
                let b = v.get("content_block").unwrap_or(&Value::Null);
                match b.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = s(b, "text").filter(|t| !t.is_empty()) {
                            step.events.push(StreamEvent::TextDelta { text: t });
                        }
                    }
                    Some("tool_use") => {
                        step.events.push(StreamEvent::ToolCallDelta {
                            index,
                            id: s(b, "id"),
                            name: s(b, "name"),
                            arguments_delta: String::new(),
                        });
                    }
                    Some("thinking") => {}
                    Some("redacted_thinking") => {
                        step.events.push(StreamEvent::ReasoningSummaryDelta {
                            text: String::new(),
                            signature: None,
                            redacted_data: s(b, "data"),
                        });
                    }
                    _ => {
                        let mut m = Metadata::new();
                        m.insert(format!("content_block_{index}"), b.clone());
                        step.events.push(StreamEvent::ProviderMetadata(m));
                    }
                }
            }
            Some("content_block_delta") => {
                let d = v.get("delta").unwrap_or(&Value::Null);
                match d.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        if let Some(text) = s(d, "text").filter(|t| !t.is_empty()) {
                            step.events.push(StreamEvent::TextDelta { text });
                        }
                    }
                    Some("input_json_delta") => {
                        step.events.push(StreamEvent::ToolCallDelta {
                            index,
                            id: None,
                            name: None,
                            arguments_delta: s(d, "partial_json").unwrap_or_default(),
                        });
                    }
                    Some("thinking_delta") => {
                        step.events.push(StreamEvent::ReasoningSummaryDelta {
                            text: s(d, "thinking").unwrap_or_default(),
                            signature: None,
                            redacted_data: None,
                        });
                    }
                    Some("signature_delta") => {
                        step.events.push(StreamEvent::ReasoningSummaryDelta {
                            text: String::new(),
                            // An empty signature verifies nothing; never replay it.
                            signature: s(d, "signature").filter(|sig| !sig.is_empty()),
                            redacted_data: None,
                        });
                    }
                    Some("citations_delta") => {
                        self.citations += 1;
                        let mut m = Metadata::new();
                        m.insert(
                            format!("citation_{}", self.citations),
                            d.get("citation").cloned().unwrap_or(Value::Null),
                        );
                        step.events.push(StreamEvent::ProviderMetadata(m));
                    }
                    _ => {}
                }
            }
            Some("content_block_stop" | "ping") => {}
            Some("message_delta") => {
                if let Some(raw) = v.get("delta").and_then(|d| s(d, "stop_reason")) {
                    self.stop = Some(raw);
                }
                if let Some(seq) = v.get("delta").and_then(|d| s(d, "stop_sequence")) {
                    let mut m = Metadata::new();
                    m.insert("stop_sequence".into(), seq.into());
                    step.events.push(StreamEvent::ProviderMetadata(m));
                }
                if let Some(u) = usage_of(v.get("usage")) {
                    self.usage.merge(&u);
                }
                step.events.push(StreamEvent::Usage(self.usage.to_usage()));
            }
            Some("message_stop") => {
                let (reason, raw) = match self.stop.take() {
                    Some(raw) => (map_stop_reason(&raw), Some(raw)),
                    None => (FinishReason::Other, None),
                };
                self.finished = true;
                step.events.push(StreamEvent::Finish {
                    reason,
                    raw_reason: raw,
                });
                step.done = true;
            }
            Some("error") => {
                let e = v.get("error").unwrap_or(&Value::Null);
                let ty = e.get("type").and_then(Value::as_str).unwrap_or("");
                let msg = e.get("message").and_then(Value::as_str).unwrap_or("");
                let mut err = classify(0, ty, msg);
                if let Some(id) = s(&v, "request_id") {
                    err = err.with_request_id(id);
                }
                return Err(err);
            }
            // Unknown event types are ignored for forward compatibility.
            _ => {}
        }
        Ok(step)
    }
}

/// Drives the translator over an HTTP response body.
///
/// After `message_stop` the final events are yielded first; the rest of the body is
/// then read to its end within a bounded budget (see [`SseBody::drain`]) so the
/// connection can be reused.
pub(super) fn events(resp: HttpResponse, request_id: Option<String>) -> EventStream {
    let mut sse = SseBody::new(resp.body);
    Box::pin(async_stream::stream! {
        let mut tr = EventTranslator::new(request_id);
        while let Some(item) = sse.next_event().await {
            let SseEvent { data, .. } = match item {
                Ok(ev) => ev,
                Err(e) => {
                    yield Err(ProviderError::from(e));
                    return;
                }
            };
            if data.trim().is_empty() {
                continue;
            }
            match tr.on_data(&data) {
                Ok(step) => {
                    if step.done {
                        // Take an end of body that has already arrived before handing
                        // out `Finish`: a consumer that drops the stream right after it
                        // then still leaves a reusable connection.
                        sse.finish_buffered();
                    }
                    for ev in step.events {
                        yield Ok(ev);
                    }
                    if step.done {
                        sse.drain().await;
                        return;
                    }
                }
                Err(e) => {
                    yield Err(e);
                    return;
                }
            }
        }
        if !tr.is_finished() {
            yield Err(ProviderError::stream_interrupted(
                "stream ended before message_stop",
            ));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::StreamAccumulator;
    use serde_json::json;

    fn run(events: &[Value]) -> ProviderResult<crate::types::ChatResponse> {
        let mut tr = EventTranslator::new(None);
        let mut acc = StreamAccumulator::new();
        for e in events {
            let step = tr.on_data(&e.to_string())?;
            for ev in step.events {
                acc.push(ev)?;
            }
        }
        acc.finish()
    }

    fn start() -> Value {
        json!({"type":"message_start","message":{"id":"msg_1","model":"claude-x","role":"assistant","content":[],"usage":{"input_tokens":25,"output_tokens":1,"cache_read_input_tokens":5}}})
    }

    #[test]
    fn text_stream() {
        let r = run(&[
            start(),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"ping"}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":15}}),
            json!({"type":"message_stop"}),
        ])
        .unwrap();
        assert_eq!(r.id.as_deref(), Some("msg_1"));
        assert_eq!(r.text(), "Hello");
        assert_eq!(r.finish_reason, FinishReason::Stop);
        let u = r.usage.unwrap();
        assert_eq!(
            (u.input_tokens, u.output_tokens, u.total_tokens),
            (30, 15, 45)
        );
        assert_eq!(u.cache_read_tokens, Some(5));
    }

    #[test]
    fn tool_use_with_partial_json() {
        let r = run(&[
            start(),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Checking."}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"weather","input":{}}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":""}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"city\": \"Sin"}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"gapore\"}"}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":40}}),
            json!({"type":"message_stop"}),
        ])
        .unwrap();
        assert_eq!(r.finish_reason, FinishReason::ToolCalls);
        let calls = r.tool_calls();
        assert_eq!(
            calls,
            vec![("toolu_1", "weather", &json!({"city": "Singapore"}))]
        );
        assert_eq!(r.text(), "Checking.");
    }

    #[test]
    fn thinking_with_signature() {
        let r = run(&[
            start(),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hm"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig=="}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}),
            json!({"type":"message_stop"}),
        ])
        .unwrap();
        assert!(matches!(
            &r.content[0],
            crate::types::ContentBlock::Reasoning { text, signature: Some(sig), .. } if text == "hm" && sig == "sig=="
        ));
    }

    #[test]
    fn error_event_is_classified() {
        let mut tr = EventTranslator::new(None);
        let e = tr
            .on_data(
                &json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}})
                    .to_string(),
            )
            .unwrap_err();
        assert!(matches!(
            e.kind(),
            crate::ProviderErrorKind::Server { status: 529 }
        ));
    }

    #[test]
    fn missing_message_stop_is_interruption() {
        let e = run(&[
            start(),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"x"}}),
        ])
        .unwrap_err();
        assert!(matches!(
            e.kind(),
            crate::ProviderErrorKind::StreamInterrupted
        ));
    }

    #[test]
    fn unknown_events_and_blocks_are_preserved_or_ignored() {
        let mut tr = EventTranslator::new(None);
        assert!(
            tr.on_data(&json!({"type":"future_event"}).to_string())
                .unwrap()
                .events
                .is_empty()
        );
        let step = tr
            .on_data(&json!({"type":"content_block_start","index":2,"content_block":{"type":"server_tool_use","id":"s","name":"web_search"}}).to_string())
            .unwrap();
        assert!(
            matches!(&step.events[0], StreamEvent::ProviderMetadata(m) if m.contains_key("content_block_2"))
        );
        assert!(tr.on_data("{broken").is_err());
    }
}
