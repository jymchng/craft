//! `AnthropicProvider` against the deviations observed on a live Anthropic-compatible
//! proxy (`docs/development/live-testing.md`, "Observed deviations"), pinned through
//! `MockedTransport` so they keep working whatever the next recording looks like.
//!
//! None of these needed an adapter change except the empty-signature case
//! (`an_empty_signature_is_not_replayed`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common_support;

use std::sync::Arc;

use common_support::DUMMY_KEY;
use craft_domain::names::ModelId;
use craft_provider::{
    AnthropicProvider, CallContext, ChatRequest, ChatResponse, ContentBlock, FinishReason, Message,
    Provider, StreamEvent, ToolDefinition, UsageSource,
};
use craft_provider_testing::common::ResponseSpec;
use craft_provider_testing::transport::MockedTransport;
use futures::StreamExt;
use serde_json::{Value, json};

const MODEL: &str = "gpt-6-luna";

fn provider(t: &MockedTransport) -> AnthropicProvider {
    AnthropicProvider::builder()
        .api_key(DUMMY_KEY)
        .transport(Arc::new(t.clone()))
        .build()
        .unwrap()
}

fn request() -> ChatRequest {
    let mut r = ChatRequest::new(
        ModelId::new(MODEL).unwrap(),
        vec![Message::user("Weather in Paris?")],
    );
    r.tools = vec![ToolDefinition::new(
        "get_weather",
        "Weather for a city",
        json!({"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]}),
    )];
    r
}

/// Frames `events` as the proxy does (`event:` line plus `data:` with a matching
/// `type`).
fn sse(events: &[Value]) -> Vec<u8> {
    let mut out = String::new();
    for e in events {
        let ty = e["type"].as_str().unwrap();
        out.push_str(&format!("event: {ty}\ndata: {e}\n\n"));
    }
    out.into_bytes()
}

fn ping() -> Value {
    json!({"type": "ping"})
}

fn message_start(input_estimate: u64) -> Value {
    json!({"type": "message_start", "message": {"id": "msg_0123456789abcdef0123456789abcdef", "type": "message", "role": "assistant", "model": MODEL, "content": [], "stop_reason": null, "stop_sequence": null, "usage": {"input_tokens": input_estimate, "output_tokens": 0}}})
}

/// The unsolicited thinking block: empty text, the signature in one delta.
fn empty_thinking(index: u32, signature: &str) -> Vec<Value> {
    vec![
        json!({"type": "content_block_start", "index": index, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        json!({"type": "content_block_delta", "index": index, "delta": {"type": "signature_delta", "signature": signature}}),
        json!({"type": "content_block_stop", "index": index}),
    ]
}

fn tool_use_stream(id: &str) -> Vec<u8> {
    let mut events = vec![message_start(74), ping(), ping(), ping()];
    events.extend(empty_thinking(0, "opaque_0123456789abcdef"));
    events.extend([
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": id, "name": "get_weather", "input": {}}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\""}}),
        ping(),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "city"}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "\":\"Paris\"}"}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use", "stop_sequence": null}, "usage": {"input_tokens": 140, "output_tokens": 18, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}}),
        ping(),
        json!({"type": "message_stop"}),
    ]);
    sse(&events)
}

fn mocked_sse(body: Vec<u8>, chunk: usize) -> MockedTransport {
    MockedTransport::builder()
        .respond_with(ResponseSpec::sse_body(body, chunk))
        .build()
}

async fn stream_events(t: &MockedTransport) -> Vec<StreamEvent> {
    provider(t)
        .stream(request(), &CallContext::new())
        .await
        .unwrap()
        .map(Result::unwrap)
        .collect()
        .await
}

fn accumulate(events: &[StreamEvent]) -> ChatResponse {
    let mut acc = craft_provider::StreamAccumulator::new();
    for e in events {
        acc.push(e.clone()).unwrap();
    }
    acc.finish().unwrap()
}

#[tokio::test]
async fn tool_use_ids_need_no_toolu_prefix() {
    let id = "call_5f2b0d1e9a7c4e3f8b6a1d2c3e4f5a6b";
    // Streamed.
    let r = accumulate(&stream_events(&mocked_sse(tool_use_stream(id), 13)).await);
    assert_eq!(
        r.tool_calls(),
        vec![(id, "get_weather", &json!({"city": "Paris"}))]
    );
    // Buffered.
    let t = MockedTransport::builder()
        .respond_with_json(
            200,
            json!({"id": "msg_1", "type": "message", "role": "assistant", "model": MODEL,
                   "content": [{"type": "tool_use", "id": id, "name": "get_weather", "input": {"city": "Paris"}}],
                   "stop_reason": "tool_use", "stop_sequence": null,
                   "usage": {"input_tokens": 10, "output_tokens": 5}}),
        )
        .build();
    let r = provider(&t)
        .complete(request(), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(r.tool_calls()[0].0, id);
    assert_eq!(r.finish_reason, FinishReason::ToolCalls);
}

#[tokio::test]
async fn pings_anywhere_are_ignored() {
    let text_events = |with_pings: bool| {
        let p = |v: &mut Vec<Value>| {
            if with_pings {
                v.push(ping());
            }
        };
        let mut v = Vec::new();
        p(&mut v);
        v.push(message_start(22));
        p(&mut v);
        p(&mut v);
        v.push(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}));
        p(&mut v);
        v.push(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Hel"}}));
        p(&mut v);
        v.push(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "lo"}}));
        v.push(json!({"type": "content_block_stop", "index": 0}));
        p(&mut v);
        v.push(json!({"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": null}, "usage": {"input_tokens": 18, "output_tokens": 2}}));
        p(&mut v);
        v.push(json!({"type": "message_stop"}));
        p(&mut v);
        sse(&v)
    };
    let with = stream_events(&mocked_sse(text_events(true), 9)).await;
    let without = stream_events(&mocked_sse(text_events(false), 9)).await;
    assert_eq!(with, without, "pings produce no events");
    let r = accumulate(&with);
    assert_eq!(r.text(), "Hello");
    assert_eq!(r.finish_reason, FinishReason::Stop);
}

#[tokio::test]
async fn usage_in_message_delta_replaces_the_message_start_estimate() {
    let events = stream_events(&mocked_sse(tool_use_stream("call_1"), 64)).await;
    let usage: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Usage(u) => Some(u.clone()),
            _ => None,
        })
        .collect();
    assert!(!usage.is_empty());
    let last = usage.last().unwrap();
    assert_eq!((last.input_tokens, last.output_tokens), (140, 18));
    assert_eq!(last.total_tokens, 158);
    assert_eq!(last.cache_read_tokens, Some(0));
    assert_eq!(last.cache_write_tokens, Some(0));
    assert_eq!(last.source, UsageSource::Reported);
    let r = accumulate(&events);
    assert_eq!(r.usage.unwrap().input_tokens, 140, "the estimate (74) lost");
}

#[tokio::test]
async fn unsolicited_empty_thinking_does_not_break_a_tool_round_trip() {
    let id = "call_abc";
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::sse_body(tool_use_stream(id), 32))
        .respond_with_json(
            200,
            json!({"id": "msg_2", "type": "message", "role": "assistant", "model": MODEL,
                   "content": [
                       {"type": "thinking", "thinking": "", "signature": "opaque_fedcba9876543210"},
                       {"type": "text", "text": "Sunny."}],
                   "stop_reason": "end_turn", "stop_sequence": null,
                   "usage": {"input_tokens": 160, "output_tokens": 3}}),
        )
        .build();
    let p = provider(&t);
    let events = stream_events(&t).await;
    // No assistant text came out of the thinking block.
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, StreamEvent::TextDelta { .. })),
        "{events:?}"
    );
    let first = accumulate(&events);
    assert_eq!(first.text(), "");
    assert!(matches!(
        &first.content[0],
        ContentBlock::Reasoning { text, signature: Some(s), .. } if text.is_empty() && s == "opaque_0123456789abcdef"
    ));
    assert_eq!(first.finish_reason, FinishReason::ToolCalls);

    // The next turn: the assistant's blocks, then the tool result.
    let mut next = request();
    next.messages
        .push(Message::assistant_blocks(first.content.clone()));
    next.messages
        .push(Message::tool_results(vec![ContentBlock::tool_result(
            id,
            "18C, sunny",
        )]));
    let second = p.complete(next, &CallContext::new()).await.unwrap();
    assert_eq!(
        second.text(),
        "Sunny.",
        "thinking text never becomes answer text"
    );

    let sent = t.received_requests()[1].json_body().unwrap();
    let assistant = &sent["messages"][1]["content"];
    assert_eq!(assistant[0]["type"], "thinking");
    assert_eq!(assistant[0]["signature"], "opaque_0123456789abcdef");
    assert_eq!(assistant[1]["type"], "tool_use");
    assert_eq!(assistant[1]["id"], id);
    let results = &sent["messages"][2]["content"];
    assert_eq!(results[0]["type"], "tool_result");
    assert_eq!(results[0]["tool_use_id"], id);
}

/// A thinking block whose signature is empty cannot be verified by the API: it is
/// kept in the response (reasoning, no signature) but never sent back.
#[tokio::test]
async fn an_empty_signature_is_not_replayed() {
    let mut events = vec![message_start(5)];
    events.extend(empty_thinking(0, ""));
    events.extend([
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Hi"}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}),
        json!({"type": "message_stop"}),
    ]);
    let buffered = json!({"id": "msg_3", "type": "message", "role": "assistant", "model": MODEL,
        "content": [{"type": "thinking", "thinking": "", "signature": ""}, {"type": "text", "text": "Hi"}],
        "stop_reason": "end_turn", "stop_sequence": null, "usage": {"input_tokens": 5, "output_tokens": 1}});
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::sse_body(sse(&events), 16))
        .respond_with_json(200, buffered)
        .respond_with_json(
            200,
            json!({"id": "msg_4", "type": "message", "role": "assistant", "model": MODEL,
                   "content": [{"type": "text", "text": "ok"}], "stop_reason": "end_turn",
                   "usage": {"input_tokens": 5, "output_tokens": 1}}),
        )
        .build();
    let p = provider(&t);
    let streamed = accumulate(&stream_events(&t).await);
    let completed = p.complete(request(), &CallContext::new()).await.unwrap();
    for r in [&streamed, &completed] {
        assert_eq!(r.text(), "Hi");
        assert!(
            r.content.iter().all(|b| !matches!(
                b,
                ContentBlock::Reasoning { signature: Some(s), .. } if s.is_empty()
            )),
            "{:?}",
            r.content
        );
    }
    let mut next = request();
    next.messages
        .push(Message::assistant_blocks(completed.content.clone()));
    next.messages.push(Message::user("again"));
    p.complete(next, &CallContext::new()).await.unwrap();
    let sent = t.received_requests()[2].json_body().unwrap();
    assert_eq!(
        sent["messages"][1]["content"],
        json!([{"type": "text", "text": "Hi"}]),
        "an unsigned thinking block must not be sent back"
    );
}

#[tokio::test]
async fn a_missing_request_id_is_fine() {
    // No request-id header (the proxy's unknown-route 404 has none).
    let t = mocked_sse(tool_use_stream("call_1"), 64);
    let events = stream_events(&t).await;
    assert!(matches!(
        &events[0],
        StreamEvent::Start {
            request_id: None,
            ..
        }
    ));
    assert_eq!(accumulate(&events).request_id, None);
    let t = MockedTransport::builder()
        .respond_with_json(
            404,
            json!({"type": "error", "error": {"type": "not_found", "message": "No route"}}),
        )
        .build();
    let e = provider(&t)
        .complete(request(), &CallContext::new())
        .await
        .unwrap_err();
    assert_eq!(e.request_id(), None);
    assert_eq!(e.status(), Some(404));
}
