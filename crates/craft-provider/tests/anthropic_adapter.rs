//! Anthropic adapter tests over the scripted transport.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::{ScriptedTransport, Step, fixture};
use craft_domain::entities::{ModelCapabilities, ReasoningEffort};
use craft_domain::names::ModelId;
use craft_provider::{
    AnthropicProvider, CallContext, ChatRequest, ContentBlock, FinishReason, Message, Provider,
    ProviderError, ProviderErrorKind, ResponseFormat, StreamAccumulator, StreamEvent, ToolChoice,
    ToolDefinition, TransportError, UsageSource,
};
use futures::StreamExt;
use serde_json::json;

const KEY: &str = "test-anthropic-key-placeholder-0123456789";
const MODEL: &str = "claude-sonnet-4-5-20250929";

fn provider(t: &ScriptedTransport) -> AnthropicProvider {
    AnthropicProvider::builder()
        .api_key(KEY)
        .transport(t.arc())
        .build()
        .unwrap()
}

fn req() -> ChatRequest {
    ChatRequest::new(ModelId::new(MODEL).unwrap(), vec![Message::user("hello")])
}

fn weather_tool() -> ToolDefinition {
    ToolDefinition::new(
        "get_weather",
        "Weather for a city",
        json!({"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]}),
    )
}

async fn complete_err(status: u16, body: Vec<u8>, headers: &[(&str, &str)]) -> ProviderError {
    let t = ScriptedTransport::new(vec![Step::json_with(status, body, headers)]);
    provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err()
}

// --- request construction ------------------------------------------------------

#[tokio::test]
async fn request_url_headers_and_body() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("anthropic", "message_basic.json"),
    )]);
    let mut r = req();
    r.system = Some("be brief".into());
    r.params.temperature = Some(0.3);
    r.params.stop = vec!["END".into()];
    r.tools = vec![weather_tool()];
    r.tool_choice = ToolChoice::Required;
    r.metadata.insert("local".into(), json!("never-sent"));
    provider(&t).complete(r, &CallContext::new()).await.unwrap();

    let sent = t.last();
    assert_eq!(sent.url.as_str(), "https://api.anthropic.com/v1/messages");
    assert_eq!(sent.header("x-api-key"), Some(KEY));
    assert_eq!(sent.header("anthropic-version"), Some("2023-06-01"));
    assert!(sent.header("authorization").is_none());
    assert!(sent.header("anthropic-beta").is_none());
    let body = sent.json();
    assert_eq!(body["model"], MODEL);
    assert_eq!(body["max_tokens"], 8192);
    assert_eq!(body["system"], "be brief");
    assert_eq!(body["temperature"], 0.3);
    assert_eq!(body["stop_sequences"], json!(["END"]));
    assert_eq!(body["tools"][0]["name"], "get_weather");
    assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
    assert_eq!(body["tool_choice"], json!({"type": "any"}));
    assert_eq!(
        body["messages"][0],
        json!({"role": "user", "content": [{"type": "text", "text": "hello"}]})
    );
    assert!(!String::from_utf8_lossy(&sent.body).contains("never-sent"));
    assert!(!String::from_utf8_lossy(&sent.body).contains(KEY));
}

#[tokio::test]
async fn version_beta_and_max_tokens_are_configurable() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("anthropic", "message_basic.json"),
    )]);
    let p = AnthropicProvider::builder()
        .api_key(KEY)
        .api_version("2024-01-01")
        .beta("flag-a")
        .beta("flag-b")
        .default_max_tokens(100)
        .base_url("http://127.0.0.1:9/v1")
        .transport(t.arc())
        .build()
        .unwrap();
    p.complete(req(), &CallContext::new()).await.unwrap();
    let sent = t.last();
    assert_eq!(sent.url.as_str(), "http://127.0.0.1:9/v1/messages");
    assert_eq!(sent.header("anthropic-version"), Some("2024-01-01"));
    assert_eq!(sent.header("anthropic-beta"), Some("flag-a,flag-b"));
    assert_eq!(sent.json()["max_tokens"], 100);
    let mut r = req();
    r.params.max_tokens = Some(7);
    t.push(Step::json(200, fixture("anthropic", "message_basic.json")));
    p.complete(r, &CallContext::new()).await.unwrap();
    assert_eq!(t.last().json()["max_tokens"], 7);
}

/// The default `max_tokens` (8192) is capped at the model's known output limit: the
/// API rejects `max_tokens: 8192` for a Claude 3 model limited to 4096. An explicit
/// value is sent unchanged (the caller asked for it).
#[tokio::test]
async fn default_max_tokens_never_exceeds_the_model_output_limit() {
    let cases: [(&str, Option<u32>, u32); 4] = [
        ("claude-3-haiku-20240307", None, 4096),
        ("claude-3-haiku-20240307", Some(5000), 5000),
        (MODEL, None, 8192),
        ("some-proxy-model", None, 8192),
    ];
    for (model, explicit, expected) in cases {
        for streaming in [false, true] {
            let step = if streaming {
                Step::sse_whole(fixture("anthropic", "stream_text.sse"))
            } else {
                Step::json(200, fixture("anthropic", "message_basic.json"))
            };
            let t = ScriptedTransport::new(vec![step]);
            let mut r = ChatRequest::new(ModelId::new(model).unwrap(), vec![Message::user("hi")]);
            r.params.max_tokens = explicit;
            if streaming {
                let _ = provider(&t).stream(r, &CallContext::new()).await.unwrap();
            } else {
                provider(&t).complete(r, &CallContext::new()).await.unwrap();
            }
            assert_eq!(
                t.last().json()["max_tokens"],
                expected,
                "{model} {explicit:?} streaming={streaming}"
            );
        }
    }
    // A per-model override lowers the default too.
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("anthropic", "message_basic.json"),
    )]);
    let p = AnthropicProvider::builder()
        .api_key(KEY)
        .model_capabilities(
            ModelId::new("small-model").unwrap(),
            ModelCapabilities {
                context_window: 8000,
                max_output_tokens: Some(1000),
                tool_calling: true,
                streaming: true,
                image_input: false,
                reasoning: false,
                structured_output: false,
                provider_specific: Default::default(),
            },
        )
        .transport(t.arc())
        .build()
        .unwrap();
    let r = ChatRequest::new(
        ModelId::new("small-model").unwrap(),
        vec![Message::user("hi")],
    );
    p.complete(r, &CallContext::new()).await.unwrap();
    assert_eq!(t.last().json()["max_tokens"], 1000);
}

#[tokio::test]
async fn streaming_request_shape() {
    let t = ScriptedTransport::new(vec![Step::sse_whole(fixture(
        "anthropic",
        "stream_text.sse",
    ))]);
    let _ = provider(&t)
        .stream(req(), &CallContext::new())
        .await
        .unwrap();
    let sent = t.last();
    assert_eq!(sent.header("accept"), Some("text/event-stream"));
    assert_eq!(sent.json()["stream"], true);
}

#[tokio::test]
async fn tool_cycle_serialises_as_tool_use_and_tool_result() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("anthropic", "message_basic.json"),
    )]);
    let mut r = req();
    r.tools = vec![weather_tool()];
    r.messages = vec![
        Message::user("weather?"),
        Message::assistant_blocks(vec![
            ContentBlock::text("checking"),
            ContentBlock::tool_call("toolu_1", "get_weather", json!({"city": "SG"})),
        ]),
        Message::tool_results(vec![ContentBlock::tool_error("toolu_1", "boom")]),
    ];
    provider(&t).complete(r, &CallContext::new()).await.unwrap();
    let body = t.last().json();
    let msgs = body["messages"].as_array().unwrap();
    assert_eq!(msgs[1]["content"][1]["type"], "tool_use");
    assert_eq!(msgs[1]["content"][1]["input"], json!({"city": "SG"}));
    assert_eq!(msgs[2]["role"], "user");
    assert_eq!(msgs[2]["content"][0]["type"], "tool_result");
    assert_eq!(msgs[2]["content"][0]["tool_use_id"], "toolu_1");
    assert_eq!(msgs[2]["content"][0]["is_error"], true);
}

#[tokio::test]
async fn reasoning_effort_enables_thinking_with_budget() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("anthropic", "message_thinking.json"),
    )]);
    let mut r = req();
    r.params.reasoning_effort = Some(ReasoningEffort::Medium);
    r.params.max_tokens = Some(20_000);
    provider(&t).complete(r, &CallContext::new()).await.unwrap();
    assert_eq!(
        t.last().json()["thinking"],
        json!({"type": "enabled", "budget_tokens": 8192})
    );
}

// --- response parsing -------------------------------------------------------------

#[tokio::test]
async fn basic_response_and_normalised_usage() {
    let t = ScriptedTransport::new(vec![Step::json_with(
        200,
        fixture("anthropic", "message_basic.json"),
        &[("request-id", "req_hdr")],
    )]);
    let r = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(r.text(), "Hello! How can I help?");
    assert_eq!(r.finish_reason, FinishReason::Stop);
    assert_eq!(r.raw_finish_reason.as_deref(), Some("end_turn"));
    assert_eq!(r.id.as_deref(), Some("msg_01basic"));
    assert_eq!(r.request_id.as_deref(), Some("req_hdr"));
    let u = r.usage.unwrap();
    // input_tokens (12) + cache read (5) + cache write (3).
    assert_eq!(
        (u.input_tokens, u.output_tokens, u.total_tokens),
        (20, 8, 28)
    );
    assert_eq!(u.cache_read_tokens, Some(5));
    assert_eq!(u.cache_write_tokens, Some(3));
    assert_eq!(u.source, UsageSource::Reported);
    assert_eq!(r.provider_metadata["service_tier"], "standard");
}

#[tokio::test]
async fn tool_use_response() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("anthropic", "message_tool_use.json"),
    )]);
    let r = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(r.finish_reason, FinishReason::ToolCalls);
    assert_eq!(r.text(), "I'll check the weather.");
    assert_eq!(
        r.tool_calls(),
        vec![(
            "toolu_01weather",
            "get_weather",
            &json!({"city": "Singapore", "unit": "celsius"})
        )]
    );
}

#[tokio::test]
async fn multiple_tool_use_blocks() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("anthropic", "message_multi_tool_use.json"),
    )]);
    let r = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap();
    let calls = r.tool_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!((calls[0].0, calls[1].0), ("toolu_a", "toolu_b"));
}

#[tokio::test]
async fn thinking_blocks_unknown_blocks_and_max_tokens_finish() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("anthropic", "message_thinking.json"),
    )]);
    let r = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(r.finish_reason, FinishReason::Length);
    assert!(matches!(
        &r.content[0],
        ContentBlock::Reasoning { text, signature: Some(s), redacted_data: None } if text == "Let me reason about this." && s == "c2lnbmF0dXJl"
    ));
    assert!(matches!(
        &r.content[1],
        ContentBlock::Reasoning { redacted_data: Some(d), .. } if d == "cmVkYWN0ZWQ="
    ));
    assert_eq!(r.text(), "The answer is 42.");
    // Unknown block types are preserved, not dropped.
    assert_eq!(
        r.provider_metadata["unsupported_content_blocks"][0]["type"],
        "server_tool_use"
    );
}

#[tokio::test]
async fn stop_sequence_maps_to_stop_and_is_preserved() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("anthropic", "message_stop_sequence.json"),
    )]);
    let r = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(r.finish_reason, FinishReason::Stop);
    assert_eq!(r.raw_finish_reason.as_deref(), Some("stop_sequence"));
    assert_eq!(r.provider_metadata["stop_sequence"], "three");
}

#[tokio::test]
async fn missing_usage_is_none() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("anthropic", "message_no_usage.json"),
    )]);
    let r = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap();
    assert!(r.usage.is_none());
}

#[tokio::test]
async fn thinking_blocks_round_trip_into_the_next_request() {
    let t = ScriptedTransport::new(vec![
        Step::json(200, fixture("anthropic", "message_thinking.json")),
        Step::json(200, fixture("anthropic", "message_basic.json")),
    ]);
    let p = provider(&t);
    let first = p.complete(req(), &CallContext::new()).await.unwrap();
    let mut next = req();
    next.messages = vec![
        Message::user("q"),
        Message::assistant_blocks(first.content),
        Message::user("go on"),
    ];
    p.complete(next, &CallContext::new()).await.unwrap();
    let body = t.last().json();
    let blocks = body["messages"][1]["content"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], "thinking");
    assert_eq!(blocks[0]["signature"], "c2lnbmF0dXJl");
    assert_eq!(blocks[1]["type"], "redacted_thinking");
}

#[tokio::test]
async fn malformed_json_is_a_parse_error() {
    let e = complete_err(200, fixture("anthropic", "malformed.json"), &[]).await;
    assert!(matches!(e.kind(), ProviderErrorKind::ResponseParse));
}

// --- streaming -----------------------------------------------------------------------

async fn events_of(step: Step) -> Vec<Result<StreamEvent, ProviderError>> {
    let t = ScriptedTransport::new(vec![step]);
    provider(&t)
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await
}

#[tokio::test]
async fn streaming_text_invariant_under_chunking() {
    let body = fixture("anthropic", "stream_text.sse");
    let mut baseline = None;
    for size in [1usize, 3, 8, 17, 100, usize::MAX] {
        let events = events_of(Step::sse(body.clone(), size)).await;
        assert!(events.iter().all(Result::is_ok), "size {size}");
        assert!(matches!(
            events.first(),
            Some(Ok(StreamEvent::Start { .. }))
        ));
        assert!(matches!(
            events.last(),
            Some(Ok(StreamEvent::Finish { .. }))
        ));
        let mut acc = StreamAccumulator::new();
        for e in events {
            acc.push(e.unwrap()).unwrap();
        }
        let r = acc.finish().unwrap();
        assert_eq!(r.text(), "Hello, world");
        assert_eq!(r.finish_reason, FinishReason::Stop);
        let u = r.usage.clone().unwrap();
        // 25 input + 5 cache read; 15 output (cumulative from message_delta).
        assert_eq!(
            (u.input_tokens, u.output_tokens, u.total_tokens),
            (30, 15, 45)
        );
        match &baseline {
            None => baseline = Some(r),
            Some(b) => assert_eq!(b, &r),
        }
    }
}

#[tokio::test]
async fn streaming_tool_use_assembles_partial_json() {
    let t = ScriptedTransport::new(vec![Step::sse(
        fixture("anthropic", "stream_tool_use.sse"),
        9,
    )]);
    let mut r = req();
    r.tools = vec![weather_tool()];
    let resp = provider(&t)
        .stream(r, &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap();
    assert_eq!(resp.finish_reason, FinishReason::ToolCalls);
    assert_eq!(resp.text(), "Checking.");
    assert_eq!(
        resp.tool_calls(),
        vec![(
            "toolu_01stream",
            "get_weather",
            &json!({"city": "Singapore", "unit": "celsius"})
        )]
    );
}

#[tokio::test]
async fn in_stream_overloaded_error_is_retryable_server_error() {
    let events = events_of(Step::sse_whole(fixture("anthropic", "stream_error.sse"))).await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Ok(StreamEvent::TextDelta { text }) if text == "Partial"))
    );
    let err = events.last().unwrap().as_ref().unwrap_err();
    assert!(matches!(
        err.kind(),
        ProviderErrorKind::Server { status: 529 }
    ));
    assert!(err.is_retryable());
    assert_eq!(err.provider(), Some("anthropic"));
}

#[tokio::test]
async fn truncated_stream_is_interrupted() {
    let events = events_of(Step::sse_whole(fixture(
        "anthropic",
        "stream_truncated.sse",
    )))
    .await;
    let err = events.last().unwrap().as_ref().unwrap_err();
    assert!(matches!(err.kind(), ProviderErrorKind::StreamInterrupted));
}

#[tokio::test]
async fn cancelling_mid_stream_drops_the_connection() {
    let body = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"model\":\"x\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
    );
    let t = ScriptedTransport::new(vec![Step::sse_then_hang(body.as_bytes().to_vec())]);
    let ctx = CallContext::new();
    let mut s = provider(&t).stream(req(), &ctx).await.unwrap();
    assert!(matches!(
        s.next().await,
        Some(Ok(StreamEvent::Start { .. }))
    ));
    assert!(matches!(
        s.next().await,
        Some(Ok(StreamEvent::TextDelta { .. }))
    ));
    assert_eq!(t.open_bodies(), 1);
    ctx.cancel.cancel();
    assert!(s.next().await.unwrap().unwrap_err().is_cancelled());
    drop(s);
    assert_eq!(t.open_bodies(), 0);
}

// --- errors ---------------------------------------------------------------------------

#[tokio::test]
async fn error_mapping() {
    let e = complete_err(
        429,
        fixture("anthropic", "error_rate_limit.json"),
        &[("retry-after", "30")],
    )
    .await;
    assert!(matches!(e.kind(), ProviderErrorKind::RateLimited { .. }));
    assert_eq!(e.retry_after(), Some(Duration::from_secs(30)));
    assert_eq!(e.request_id(), Some("req_011test"));

    let e = complete_err(401, fixture("anthropic", "error_auth.json"), &[]).await;
    assert!(matches!(e.kind(), ProviderErrorKind::Authentication));
    assert!(!format!("{e} {e:?}").contains(KEY));

    let e = complete_err(403, fixture("anthropic", "error_permission.json"), &[]).await;
    assert!(matches!(e.kind(), ProviderErrorKind::Authorization));

    let e = complete_err(400, fixture("anthropic", "error_invalid_request.json"), &[]).await;
    assert!(matches!(e.kind(), ProviderErrorKind::InvalidRequest));

    let e = complete_err(400, fixture("anthropic", "error_context_length.json"), &[]).await;
    assert!(matches!(e.kind(), ProviderErrorKind::ContextLengthExceeded));

    let e = complete_err(404, fixture("anthropic", "error_not_found_model.json"), &[]).await;
    assert!(matches!(e.kind(), ProviderErrorKind::ModelNotFound));

    let e = complete_err(529, fixture("anthropic", "error_overloaded.json"), &[]).await;
    assert!(matches!(
        e.kind(),
        ProviderErrorKind::Server { status: 529 }
    ));
    assert!(e.is_retryable());

    let e = complete_err(500, fixture("anthropic", "error_api.json"), &[]).await;
    assert!(matches!(
        e.kind(),
        ProviderErrorKind::Server { status: 500 }
    ));

    let e = complete_err(502, b"<html>gateway</html>".to_vec(), &[]).await;
    assert!(matches!(
        e.kind(),
        ProviderErrorKind::Server { status: 502 }
    ));
}

/// A 404 means "model not found" only when the body says the model is the problem
/// (Anthropic's `not_found_error` naming the model). Any other 404 is a wrong
/// endpoint: an unknown route of a proxy, Anthropic's own `not_found_error` for a
/// path, an HTML page or no body at all. Those are configuration errors pointing at
/// the base URL, carry no body text and keep the provider's request id.
#[tokio::test]
async fn not_found_is_model_not_found_only_when_the_body_names_the_model() {
    // Anthropic's documented unknown-model answer.
    let e = complete_err(404, fixture("anthropic", "error_not_found_model.json"), &[]).await;
    assert!(matches!(e.kind(), ProviderErrorKind::ModelNotFound));
    assert_eq!(e.status(), Some(404));
    assert_eq!(e.request_id(), Some("req_011test"));

    let unknown_routes: [(&str, Vec<u8>); 6] = [
        // A local proxy's unknown route (recorded live): non-Anthropic error type.
        (
            "proxy not_found",
            json!({"type": "error", "error": {"type": "not_found", "message": "No route for POST /v1/wrong/messages"}})
                .to_string()
                .into_bytes(),
        ),
        // Anthropic's own unknown route: the documented type, but no model named.
        (
            "anthropic not_found_error without model",
            json!({"type": "error", "error": {"type": "not_found_error", "message": "Not Found"}, "request_id": "req_body_id"})
                .to_string()
                .into_bytes(),
        ),
        // A path that merely contains the word "model" is not a model problem.
        (
            "route naming /models",
            json!({"type": "error", "error": {"type": "not_found_error", "message": "No route for GET /v2/models"}})
                .to_string()
                .into_bytes(),
        ),
        (
            "unrecognised type",
            json!({"error": {"type": "weird_error", "message": "gone"}})
                .to_string()
                .into_bytes(),
        ),
        ("html", b"<html><body>404 Not Found</body></html>".to_vec()),
        ("empty", Vec::new()),
    ];
    for (what, body) in unknown_routes {
        let e = complete_err(404, body, &[("request-id", "req_header_id")]).await;
        assert!(
            matches!(e.kind(), ProviderErrorKind::Configuration),
            "{what}: {:?}",
            e.kind()
        );
        assert_eq!(e.status(), Some(404), "{what}");
        assert!(!e.is_retryable(), "{what}");
        let shown = format!("{e}");
        assert!(shown.contains("base_url"), "{what}: {shown}");
        for leaked in ["No route", "Not Found", "gone", "<html>", "/v2/models"] {
            assert!(!shown.contains(leaked), "{what}: body echoed: {shown}");
        }
        assert!(e.request_id().is_some(), "{what}: request id lost");
    }
    // The body's request id wins over the header's, as for every other error.
    let e = complete_err(
        404,
        json!({"type": "error", "error": {"type": "not_found_error", "message": "Not Found"}, "request_id": "req_body_id"})
            .to_string()
            .into_bytes(),
        &[],
    )
    .await;
    assert_eq!(e.request_id(), Some("req_body_id"));

    // A lenient proxy that answers 400 for an unknown model stays a client error:
    // fallback on `model_not_found` does not fire there (documented).
    let e = complete_err(
        400,
        json!({"type": "error", "error": {"type": "invalid_request_error", "message": "Unknown model \"nope\""}})
            .to_string()
            .into_bytes(),
        &[],
    )
    .await;
    assert!(matches!(e.kind(), ProviderErrorKind::InvalidRequest));
}

#[tokio::test]
async fn error_bodies_echoing_the_key_are_redacted() {
    let body = json!({"type": "error", "error": {"type": "invalid_request_error", "message": format!("bad {KEY} here")}});
    let e = complete_err(400, body.to_string().into_bytes(), &[]).await;
    assert!(!format!("{e} {e:?}").contains(KEY));
}

#[tokio::test]
async fn transport_failures_and_http_stream_errors() {
    let t = ScriptedTransport::new(vec![Step::Fail(TransportError::Connect("refused".into()))]);
    let e = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Network));
    let t = ScriptedTransport::new(vec![Step::json(
        529,
        fixture("anthropic", "error_overloaded.json"),
    )]);
    let e = provider(&t)
        .stream(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(
        e.kind(),
        ProviderErrorKind::Server { status: 529 }
    ));
}

// --- capabilities and unsupported ---------------------------------------------------------

#[tokio::test]
async fn structured_output_and_seed_are_unsupported() {
    let t = ScriptedTransport::new(vec![]);
    let p = provider(&t);
    let mut r = req();
    r.response_format = ResponseFormat::JsonSchema {
        name: "n".into(),
        schema: json!({}),
        strict: true,
    };
    let e = p.complete(r, &CallContext::new()).await.unwrap_err();
    assert!(
        matches!(e.kind(), ProviderErrorKind::Unsupported { capability } if capability == "structured_output")
    );
    let mut r = req();
    r.params.seed = Some(5);
    let e = p.complete(r, &CallContext::new()).await.unwrap_err();
    assert!(
        matches!(e.kind(), ProviderErrorKind::Unsupported { capability } if capability == "seed")
    );
    assert_eq!(t.request_count(), 0);
}

#[tokio::test]
async fn reasoning_on_a_known_non_reasoning_model_is_unsupported() {
    let t = ScriptedTransport::new(vec![]);
    let mut r = req();
    r.model = ModelId::new("claude-3-5-haiku-20241022").unwrap();
    r.params.reasoning_effort = Some(ReasoningEffort::Low);
    let e = provider(&t)
        .complete(r, &CallContext::new())
        .await
        .unwrap_err();
    assert!(
        matches!(e.kind(), ProviderErrorKind::Unsupported { capability } if capability == "reasoning")
    );
}

#[test]
fn capabilities_are_reported() {
    let t = ScriptedTransport::new(vec![]);
    let c = provider(&t).capabilities();
    assert!(c.streaming && c.tool_calling && c.image_input && c.reasoning && c.model_listing);
    assert!(!c.structured_output);
}

#[tokio::test]
async fn model_metadata_and_listing_with_pagination() {
    let t = ScriptedTransport::new(vec![
        Step::json(200, fixture("anthropic", "models.json")),
        Step::json(200, fixture("anthropic", "models_page2.json")),
    ]);
    let p = provider(&t);
    let models = p.list_models(&CallContext::new()).await.unwrap();
    let ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "claude-sonnet-4-5-20250929",
            "claude-3-5-haiku-20241022",
            "claude-3-opus-20240229"
        ]
    );
    assert_eq!(models[0].display_name, "Claude Sonnet 4.5");
    assert!(models[0].capabilities.reasoning);
    assert!(!models[1].capabilities.reasoning);
    assert_eq!(models[2].capabilities.max_output_tokens, Some(4096));
    let reqs = t.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].url.query(), Some("limit=1000"));
    assert_eq!(
        reqs[1].url.query(),
        Some("limit=1000&after_id=claude-3-5-haiku-20241022")
    );
    assert_eq!(reqs[0].header("x-api-key"), Some(KEY));

    let info = p
        .model_metadata(
            &ModelId::new("claude-opus-4-1").unwrap(),
            &CallContext::new(),
        )
        .await
        .unwrap();
    assert_eq!(info.capabilities.context_window, 200_000);
    assert_eq!(info.capabilities.max_output_tokens, Some(32_000));
}

#[test]
fn secret_never_appears_in_debug_output_and_builder_validates() {
    let t = ScriptedTransport::new(vec![]);
    assert!(!format!("{:?}", provider(&t)).contains(KEY));
    assert!(
        AnthropicProvider::builder()
            .transport(t.arc())
            .build()
            .is_err()
    );
    assert!(
        AnthropicProvider::builder()
            .api_key(KEY)
            .default_max_tokens(0)
            .transport(t.arc())
            .build()
            .is_err()
    );
    let bad = ModelCapabilities {
        context_window: 0,
        max_output_tokens: None,
        tool_calling: false,
        streaming: false,
        image_input: false,
        reasoning: false,
        structured_output: false,
        provider_specific: Default::default(),
    };
    assert!(
        AnthropicProvider::builder()
            .api_key(KEY)
            .model_capabilities(ModelId::new("m").unwrap(), bad)
            .transport(t.arc())
            .build()
            .is_err()
    );
}
