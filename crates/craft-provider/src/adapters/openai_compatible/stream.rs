//! Chat Completions SSE translation: `data:` chunks to [`StreamEvent`]s.
//!
//! The translator is a pure state machine ([`ChunkTranslator`]) so it can be tested
//! without I/O; [`events`] drives it from an HTTP body.
//!
//! Event order produced: `Start` (first chunk), deltas, `Usage` (the usage chunk
//! that follows the final choice when `stream_options.include_usage` is on), then
//! exactly one `Finish` when `[DONE]` arrives (or when the body ends cleanly after a
//! `finish_reason` was seen, which some servers do instead of sending `[DONE]`).

use serde::Deserialize;
use serde_json::Value;

use super::wire::{WireUsage, map_finish, stream_error};
use crate::adapters::sse_body::SseBody;
use crate::error::{ProviderError, ProviderResult};
use crate::sse::SseEvent;
use crate::stream::{EventStream, StreamEvent};
use crate::transport::HttpResponse;
use crate::types::{FinishReason, Metadata};

#[derive(Debug, Deserialize)]
struct Chunk {
    id: Option<String>,
    model: Option<String>,
    #[serde(default)]
    choices: Vec<ChunkChoice>,
    usage: Option<WireUsage>,
    error: Option<Value>,
    system_fingerprint: Option<String>,
    service_tier: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChunkChoice {
    index: Option<u32>,
    delta: Option<Delta>,
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Delta {
    content: Option<String>,
    /// DeepSeek / vLLM style reasoning stream.
    reasoning_content: Option<String>,
    /// OpenRouter / Ollama style reasoning stream.
    reasoning: Option<String>,
    refusal: Option<String>,
    #[serde(default)]
    tool_calls: Vec<DeltaToolCall>,
}

#[derive(Debug, Deserialize)]
struct DeltaToolCall {
    index: Option<u32>,
    id: Option<String>,
    function: Option<DeltaFunction>,
}

#[derive(Debug, Deserialize)]
struct DeltaFunction {
    name: Option<String>,
    arguments: Option<Value>,
}

/// Translates chunk payloads into events.
#[derive(Debug, Default)]
pub(super) struct ChunkTranslator {
    started: bool,
    request_id: Option<String>,
    finish: Option<(FinishReason, String)>,
    refused: bool,
    finished: bool,
}

impl ChunkTranslator {
    pub(super) fn new(request_id: Option<String>) -> Self {
        Self {
            request_id,
            ..Self::default()
        }
    }

    /// Handles one `data:` payload (not `[DONE]`).
    pub(super) fn on_data(&mut self, data: &str) -> ProviderResult<Vec<StreamEvent>> {
        let chunk: Chunk = serde_json::from_str(data)
            .map_err(|e| ProviderError::from_json_error("stream chunk", &e))?;
        if let Some(err) = chunk.error.filter(|e| !e.is_null()) {
            return Err(stream_error(&err));
        }
        let mut out = Vec::new();
        if !self.started {
            self.started = true;
            out.push(StreamEvent::Start {
                id: chunk.id.clone(),
                model: chunk.model.clone(),
                request_id: self.request_id.clone(),
            });
        }
        for choice in chunk.choices {
            if choice.index.unwrap_or(0) != 0 {
                continue;
            }
            if let Some(d) = choice.delta {
                let reasoning = d
                    .reasoning_content
                    .or(d.reasoning)
                    .filter(|r| !r.is_empty());
                if let Some(text) = reasoning {
                    out.push(StreamEvent::ReasoningSummaryDelta {
                        text,
                        signature: None,
                        redacted_data: None,
                    });
                }
                if let Some(text) = d.content.filter(|t| !t.is_empty()) {
                    out.push(StreamEvent::TextDelta { text });
                }
                if let Some(text) = d.refusal.filter(|t| !t.is_empty()) {
                    self.refused = true;
                    out.push(StreamEvent::TextDelta { text });
                }
                for (pos, call) in d.tool_calls.into_iter().enumerate() {
                    let (name, args) = match call.function {
                        Some(f) => (f.name.filter(|n| !n.is_empty()), f.arguments),
                        None => (None, None),
                    };
                    let arguments_delta = match args {
                        None | Some(Value::Null) => String::new(),
                        Some(Value::String(s)) => s,
                        // Some servers send the arguments as an object in one chunk.
                        Some(other) => other.to_string(),
                    };
                    out.push(StreamEvent::ToolCallDelta {
                        index: call.index.unwrap_or(u32::try_from(pos).unwrap_or(0)),
                        id: call.id.filter(|i| !i.is_empty()),
                        name,
                        arguments_delta,
                    });
                }
            }
            if let Some(raw) = choice.finish_reason {
                let reason = map_finish(&raw);
                self.finish = Some((reason, raw));
            }
        }
        let mut meta = Metadata::new();
        if let Some(f) = chunk.system_fingerprint {
            meta.insert("system_fingerprint".into(), f.into());
        }
        if let Some(t) = chunk.service_tier {
            meta.insert("service_tier".into(), t.into());
        }
        if !meta.is_empty() {
            out.push(StreamEvent::ProviderMetadata(meta));
        }
        if let Some(u) = chunk.usage.and_then(WireUsage::into_usage) {
            out.push(StreamEvent::Usage(u));
        }
        Ok(out)
    }

    fn finish_event(&mut self) -> Option<StreamEvent> {
        if self.finished {
            return None;
        }
        let (mut reason, raw) = self.finish.take()?;
        if self.refused {
            reason = FinishReason::Refusal;
        }
        self.finished = true;
        Some(StreamEvent::Finish {
            reason,
            raw_reason: Some(raw),
        })
    }

    /// `[DONE]` received.
    pub(super) fn on_done(&mut self) -> ProviderResult<StreamEvent> {
        self.finish_event().ok_or_else(|| {
            ProviderError::stream_interrupted("stream ended without a finish_reason")
        })
    }

    /// The body ended without `[DONE]`.
    pub(super) fn on_eof(&mut self) -> ProviderResult<Option<StreamEvent>> {
        if self.finished {
            return Ok(None);
        }
        match self.finish_event() {
            Some(ev) => Ok(Some(ev)),
            None => Err(ProviderError::stream_interrupted(
                "stream ended before a finish_reason or [DONE]",
            )),
        }
    }
}

/// Drives the translator over an HTTP response body.
///
/// After `[DONE]` the `Finish` event is yielded first; the rest of the body is then
/// read to its end within a bounded budget (see [`SseBody::drain`]) so the
/// connection can be reused.
pub(super) fn events(resp: HttpResponse, request_id: Option<String>) -> EventStream {
    let mut sse = SseBody::new(resp.body);
    Box::pin(async_stream::stream! {
        let mut tr = ChunkTranslator::new(request_id);
        while let Some(item) = sse.next_event().await {
            let SseEvent { data, .. } = match item {
                Ok(ev) => ev,
                Err(e) => {
                    yield Err(ProviderError::from(e));
                    return;
                }
            };
            let data = data.trim();
            if data.is_empty() {
                continue;
            }
            if data == "[DONE]" {
                // See the Anthropic adapter: consume an end of body that is already
                // there before handing out the last item.
                sse.finish_buffered();
                match tr.on_done() {
                    Ok(ev) => yield Ok(ev),
                    Err(e) => {
                        yield Err(e);
                        return;
                    }
                }
                sse.drain().await;
                return;
            }
            match tr.on_data(data) {
                Ok(evs) => {
                    for ev in evs {
                        yield Ok(ev);
                    }
                }
                Err(e) => {
                    yield Err(e);
                    return;
                }
            }
        }
        match tr.on_eof() {
            Ok(Some(ev)) => yield Ok(ev),
            Ok(None) => {}
            Err(e) => yield Err(e),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::StreamAccumulator;
    use serde_json::json;

    fn feed(tr: &mut ChunkTranslator, v: Value) -> Vec<StreamEvent> {
        tr.on_data(&v.to_string()).unwrap()
    }

    #[test]
    fn text_then_usage_then_done() {
        let mut tr = ChunkTranslator::new(Some("req1".into()));
        let mut all = Vec::new();
        all.extend(feed(&mut tr, json!({"id":"c1","model":"m","choices":[{"index":0,"delta":{"role":"assistant","content":""}}]})));
        all.extend(feed(
            &mut tr,
            json!({"id":"c1","choices":[{"index":0,"delta":{"content":"Hel"}}]}),
        ));
        all.extend(feed(&mut tr, json!({"id":"c1","choices":[{"index":0,"delta":{"content":"lo"},"finish_reason":"stop"}]})));
        all.extend(feed(&mut tr, json!({"id":"c1","choices":[],"usage":{"prompt_tokens":5,"completion_tokens":2,"total_tokens":7}})));
        all.push(tr.on_done().unwrap());
        assert!(matches!(&all[0], StreamEvent::Start { request_id: Some(r), .. } if r == "req1"));
        let mut acc = StreamAccumulator::new();
        for e in all {
            acc.push(e).unwrap();
        }
        let r = acc.finish().unwrap();
        assert_eq!(r.text(), "Hello");
        assert_eq!(r.usage.unwrap().total_tokens, 7);
        assert_eq!(r.finish_reason, FinishReason::Stop);
    }

    #[test]
    fn tool_call_fragments() {
        let mut tr = ChunkTranslator::new(None);
        let mut all = Vec::new();
        all.extend(feed(&mut tr, json!({"id":"c","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"get","arguments":""}}]}}]})));
        all.extend(feed(&mut tr, json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"ci"}}]}}]})));
        all.extend(feed(&mut tr, json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"ty\":\"SG\"}"}}]}}]})));
        all.extend(feed(&mut tr, json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"call_b","function":{"name":"other","arguments":"{}"}}]}}]})));
        all.extend(feed(
            &mut tr,
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
        ));
        all.push(tr.on_done().unwrap());
        let mut acc = StreamAccumulator::new();
        for e in all {
            acc.push(e).unwrap();
        }
        let r = acc.finish().unwrap();
        assert_eq!(r.finish_reason, FinishReason::ToolCalls);
        let calls = r.tool_calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], ("call_a", "get", &json!({"city":"SG"})));
        assert_eq!(calls[1].1, "other");
    }

    #[test]
    fn done_without_finish_reason_is_interruption() {
        let mut tr = ChunkTranslator::new(None);
        feed(
            &mut tr,
            json!({"choices":[{"index":0,"delta":{"content":"x"}}]}),
        );
        assert!(tr.on_done().is_err());
    }

    #[test]
    fn eof_after_finish_reason_is_clean_eof_without_is_error() {
        let mut tr = ChunkTranslator::new(None);
        feed(
            &mut tr,
            json!({"choices":[{"index":0,"delta":{"content":"x"},"finish_reason":"stop"}]}),
        );
        assert!(matches!(
            tr.on_eof().unwrap(),
            Some(StreamEvent::Finish { .. })
        ));
        let mut tr = ChunkTranslator::new(None);
        feed(
            &mut tr,
            json!({"choices":[{"index":0,"delta":{"content":"x"}}]}),
        );
        assert!(tr.on_eof().is_err());
    }

    #[test]
    fn in_stream_error_and_garbage() {
        let mut tr = ChunkTranslator::new(None);
        let e = tr
            .on_data(&json!({"error":{"message":"boom","type":"server_error"}}).to_string())
            .unwrap_err();
        assert!(e.is_retryable());
        assert!(tr.on_data("{not json").is_err());
    }

    #[test]
    fn reasoning_and_refusal() {
        let mut tr = ChunkTranslator::new(None);
        let evs = feed(
            &mut tr,
            json!({"choices":[{"index":0,"delta":{"reasoning_content":"hmm"}}]}),
        );
        assert!(
            evs.iter()
                .any(|e| matches!(e, StreamEvent::ReasoningSummaryDelta { .. }))
        );
        feed(
            &mut tr,
            json!({"choices":[{"index":0,"delta":{"refusal":"no"},"finish_reason":"stop"}]}),
        );
        assert!(matches!(
            tr.on_done().unwrap(),
            StreamEvent::Finish {
                reason: FinishReason::Refusal,
                ..
            }
        ));
    }

    #[test]
    fn only_choice_zero_is_followed() {
        let mut tr = ChunkTranslator::new(None);
        let evs = feed(
            &mut tr,
            json!({"choices":[{"index":1,"delta":{"content":"other"}}]}),
        );
        assert!(
            !evs.iter()
                .any(|e| matches!(e, StreamEvent::TextDelta { .. }))
        );
    }
}
