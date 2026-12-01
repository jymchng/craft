//! OpenAI-compatible adapter tests over the scripted transport.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::{ScriptedTransport, Step, fixture};
use craft_domain::entities::{ModelCapabilities, ReasoningEffort};
use craft_domain::names::ModelId;
use craft_provider::{
    AuthScheme, CallContext, ChatRequest, ContentBlock, FinishReason, ImageSource, Message,
    OpenAiCompatibleProvider, Provider, ProviderCapabilities, ProviderError, ProviderErrorKind,
    ResponseFormat, Role, StreamAccumulator, StreamEvent, ToolChoice, ToolDefinition,
    TransportError, UsageSource,
};
use futures::StreamExt;
use serde_json::json;

const KEY: &str = "test-key-placeholder-0123456789";

fn provider(t: &ScriptedTransport) -> OpenAiCompatibleProvider {
    OpenAiCompatibleProvider::builder()
        .api_key(KEY)
        .transport(t.arc())
        .build()
        .unwrap()
}

fn req(model: &str) -> ChatRequest {
    ChatRequest::new(ModelId::new(model).unwrap(), vec![Message::user("hello")])
}

fn weather_tool() -> ToolDefinition {
    ToolDefinition::new(
        "get_weather",
        "Weather for a city",
        json!({"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]}),
    )
}

async fn complete_err(step: Step) -> ProviderError {
    let t = ScriptedTransport::new(vec![step]);
    provider(&t)
        .complete(req("gpt-4o"), &CallContext::new())
        .await
        .unwrap_err()
}

// --- request construction -------------------------------------------------

#[tokio::test]
async fn request_url_headers_and_body() {
    let t = ScriptedTransport::new(vec![Step::json(200, fixture("openai", "chat_basic.json"))]);
    let p = provider(&t);
    let mut r = req("gpt-4o");
    r.system = Some("be brief".into());
    r.params.temperature = Some(0.7);
    r.params.max_tokens = Some(256);
    r.tools = vec![weather_tool()];
    r.tool_choice = ToolChoice::Tool {
        name: "get_weather".into(),
    };
    r.metadata.insert("session".into(), json!("never-sent"));
    p.complete(r, &CallContext::new()).await.unwrap();

    let sent = t.last();
    assert_eq!(
        sent.url.as_str(),
        "https://api.openai.com/v1/chat/completions"
    );
    assert_eq!(sent.method.as_str(), "POST");
    assert_eq!(
        sent.header("authorization"),
        Some(&*format!("Bearer {KEY}"))
    );
    assert_eq!(sent.header("accept"), Some("application/json"));
    let body = sent.json();
    assert_eq!(body["model"], "gpt-4o");
    assert_eq!(body["temperature"], 0.7);
    assert_eq!(body["max_completion_tokens"], 256);
    assert_eq!(
        body["messages"][0],
        json!({"role": "system", "content": "be brief"})
    );
    assert_eq!(
        body["messages"][1],
        json!({"role": "user", "content": "hello"})
    );
    assert_eq!(body["tools"][0]["function"]["name"], "get_weather");
    assert_eq!(body["tool_choice"]["function"]["name"], "get_weather");
    assert!(body.get("stream").is_none());
    assert!(!String::from_utf8_lossy(&sent.body).contains("never-sent"));
    assert!(!String::from_utf8_lossy(&sent.body).contains(KEY));
}

#[tokio::test]
async fn streaming_request_asks_for_usage() {
    let t = ScriptedTransport::new(vec![Step::sse_whole(fixture("openai", "stream_text.sse"))]);
    let p = provider(&t);
    let _ = p.stream(req("gpt-4o"), &CallContext::new()).await.unwrap();
    let sent = t.last();
    assert_eq!(sent.header("accept"), Some("text/event-stream"));
    assert_eq!(sent.json()["stream"], true);
    assert_eq!(sent.json()["stream_options"]["include_usage"], true);
}

#[tokio::test]
async fn base_url_path_prefix_extra_headers_and_query() {
    let t = ScriptedTransport::new(vec![Step::json(200, fixture("openai", "chat_basic.json"))]);
    let p = OpenAiCompatibleProvider::builder()
        .api_key(KEY)
        .base_url("https://gateway.example.test/openai/deployments/d1/")
        .query("api-version", "2024-06-01")
        .header("x-team", "craft")
        .auth(AuthScheme::Header {
            name: "api-key".into(),
            prefix: None,
        })
        .transport(t.arc())
        .build()
        .unwrap();
    p.complete(req("gpt-4o"), &CallContext::new())
        .await
        .unwrap();
    let sent = t.last();
    assert_eq!(
        sent.url.as_str(),
        "https://gateway.example.test/openai/deployments/d1/chat/completions?api-version=2024-06-01"
    );
    assert_eq!(sent.header("api-key"), Some(KEY));
    assert_eq!(sent.header("x-team"), Some("craft"));
    assert!(sent.header("authorization").is_none());
}

#[tokio::test]
async fn local_preset_sends_no_credentials_and_legacy_max_tokens() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("openai", "chat_no_usage.json"),
    )]);
    let p = OpenAiCompatibleProvider::local_builder()
        .transport(t.arc())
        .build()
        .unwrap();
    assert_eq!(p.id().as_str(), "local");
    let mut r = req("llama3:8b");
    r.params.max_tokens = Some(64);
    p.complete(r, &CallContext::new()).await.unwrap();
    let sent = t.last();
    assert_eq!(
        sent.url.as_str(),
        "http://localhost:11434/v1/chat/completions"
    );
    assert!(sent.header("authorization").is_none());
    assert_eq!(sent.json()["max_tokens"], 64);
    assert!(sent.json().get("max_completion_tokens").is_none());
}

#[tokio::test]
async fn tool_results_and_assistant_tool_calls_roundtrip_in_history() {
    let t = ScriptedTransport::new(vec![Step::json(200, fixture("openai", "chat_basic.json"))]);
    let p = provider(&t);
    let mut r = req("gpt-4o");
    r.tools = vec![weather_tool()];
    r.messages = vec![
        Message::user("weather?"),
        Message::assistant_blocks(vec![ContentBlock::tool_call(
            "call_1",
            "get_weather",
            json!({"city": "SG"}),
        )]),
        Message::tool_results(vec![ContentBlock::tool_result("call_1", "sunny")]),
    ];
    p.complete(r, &CallContext::new()).await.unwrap();
    let body = t.last().json();
    let msgs = body["messages"].as_array().unwrap();
    assert_eq!(msgs[1]["tool_calls"][0]["id"], "call_1");
    assert_eq!(
        msgs[1]["tool_calls"][0]["function"]["arguments"],
        "{\"city\":\"SG\"}"
    );
    assert_eq!(msgs[2]["role"], "tool");
    assert_eq!(msgs[2]["tool_call_id"], "call_1");
}

// --- response parsing -------------------------------------------------------

#[tokio::test]
async fn basic_response_usage_and_metadata() {
    let t = ScriptedTransport::new(vec![Step::json_with(
        200,
        fixture("openai", "chat_basic.json"),
        &[("x-request-id", "req_abc")],
    )]);
    let r = provider(&t)
        .complete(req("gpt-4o"), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(r.text(), "Hello! How can I help you today?");
    assert_eq!(r.finish_reason, FinishReason::Stop);
    assert_eq!(r.raw_finish_reason.as_deref(), Some("stop"));
    assert_eq!(r.id.as_deref(), Some("chatcmpl-9basic001"));
    assert_eq!(r.model, "gpt-4o-2024-08-06");
    assert_eq!(r.request_id.as_deref(), Some("req_abc"));
    let u = r.usage.unwrap();
    assert_eq!(
        (u.input_tokens, u.output_tokens, u.total_tokens),
        (13, 9, 22)
    );
    assert_eq!(u.cache_read_tokens, Some(4));
    assert_eq!(u.source, UsageSource::Reported);
    assert_eq!(r.provider_metadata["system_fingerprint"], "fp_test123");
    assert_eq!(r.provider_metadata["service_tier"], "default");
}

#[tokio::test]
async fn tool_call_response() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("openai", "chat_tool_call.json"),
    )]);
    let r = provider(&t)
        .complete(req("gpt-4o"), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(r.finish_reason, FinishReason::ToolCalls);
    assert_eq!(
        r.tool_calls(),
        vec![(
            "call_weather_1",
            "get_weather",
            &json!({"city": "Singapore", "unit": "celsius"})
        )]
    );
    assert!(r.text().is_empty());
}

#[tokio::test]
async fn multiple_tool_calls_keep_order_and_text() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("openai", "chat_multi_tool_calls.json"),
    )]);
    let r = provider(&t)
        .complete(req("gpt-4o"), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(r.text(), "Checking both.");
    let calls = r.tool_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!((calls[0].0, calls[0].1), ("call_a", "get_weather"));
    assert_eq!((calls[1].0, calls[1].1), ("call_b", "get_time"));
}

#[tokio::test]
async fn length_finish_and_reasoning_tokens() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("openai", "chat_reasoning_usage.json"),
    )]);
    let r = provider(&t)
        .complete(req("o3-mini"), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(r.finish_reason, FinishReason::Length);
    assert_eq!(r.usage.unwrap().reasoning_tokens, Some(256));
}

#[tokio::test]
async fn missing_usage_is_none_not_fabricated() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("openai", "chat_no_usage.json"),
    )]);
    let r = provider(&t)
        .complete(req("llama3:8b"), &CallContext::new())
        .await
        .unwrap();
    assert!(r.usage.is_none());
}

#[tokio::test]
async fn invalid_tool_arguments_are_a_parse_error() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("openai", "bad_tool_arguments.json"),
    )]);
    let e = provider(&t)
        .complete(req("gpt-4o"), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::ResponseParse));
    assert!(!e.to_string().contains("{\"a\""));
}

/// LiteLLM (and other proxies in front of Anthropic-format upstreams) report prompt
/// cache writes as well as reads: `prompt_tokens_details.cache_creation_tokens` /
/// `cache_write_tokens` and the top-level `cache_creation_input_tokens` /
/// `cache_read_input_tokens`. Reads and writes both reach `Usage`, buffered and
/// streamed; OpenAI's own `cached_tokens` keeps its meaning.
#[tokio::test]
async fn cache_reads_and_writes_reported_by_proxies_are_extracted() {
    let usages = [
        (
            "litellm details",
            json!({"prompt_tokens": 20, "completion_tokens": 4, "total_tokens": 24,
                   "completion_tokens_details": {"reasoning_tokens": 0, "text_tokens": 4},
                   "prompt_tokens_details": {"cached_tokens": 3, "cache_write_tokens": 5, "text_tokens": 12, "cache_creation_tokens": 5},
                   "cache_creation_input_tokens": 5, "cache_read_input_tokens": 3}),
            Some(3),
            Some(5),
        ),
        (
            "top-level only",
            json!({"prompt_tokens": 20, "completion_tokens": 4, "total_tokens": 24,
                   "cache_creation_input_tokens": 2, "cache_read_input_tokens": 4}),
            Some(4),
            Some(2),
        ),
        (
            "openai",
            json!({"prompt_tokens": 20, "completion_tokens": 4, "total_tokens": 24,
                   "prompt_tokens_details": {"cached_tokens": 8}}),
            Some(8),
            None,
        ),
        (
            "none",
            json!({"prompt_tokens": 20, "completion_tokens": 4, "total_tokens": 24}),
            None,
            None,
        ),
    ];
    for (what, usage, read, write) in usages {
        let body = json!({"id": "chatcmpl-1", "object": "chat.completion", "model": "gpt-4o",
            "choices": [{"index": 0, "finish_reason": "stop",
                         "message": {"role": "assistant", "content": "hi",
                                     "provider_specific_fields": {"citations": null, "thinking_blocks": null}}}],
            "usage": usage});
        let t = ScriptedTransport::new(vec![Step::json(200, body.to_string().into_bytes())]);
        let r = provider(&t)
            .complete(req("gpt-4o"), &CallContext::new())
            .await
            .unwrap();
        let u = r.usage.unwrap();
        assert_eq!((u.input_tokens, u.output_tokens), (20, 4), "{what}");
        assert_eq!(
            (u.cache_read_tokens, u.cache_write_tokens),
            (read, write),
            "{what} (complete)"
        );

        let sse = format!(
            "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({"id": "c", "model": "gpt-4o", "choices": [{"index": 0, "delta": {"role": "assistant", "content": "hi"}}]}),
            json!({"id": "c", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
            json!({"id": "c", "choices": [], "usage": usage}),
        );
        let t = ScriptedTransport::new(vec![Step::sse(sse.into_bytes(), 11)]);
        let r = provider(&t)
            .stream(req("gpt-4o"), &CallContext::new())
            .await
            .unwrap()
            .collect_response()
            .await
            .unwrap();
        let u = r.usage.unwrap();
        assert_eq!(
            (u.cache_read_tokens, u.cache_write_tokens),
            (read, write),
            "{what} (stream)"
        );
    }
}

#[tokio::test]
async fn malformed_json_is_a_parse_error() {
    let e = complete_err(Step::json(200, fixture("openai", "malformed.json"))).await;
    assert!(matches!(e.kind(), ProviderErrorKind::ResponseParse));
}

#[tokio::test]
async fn oversized_response_is_rejected() {
    let t = ScriptedTransport::new(vec![Step::json(200, fixture("openai", "chat_basic.json"))]);
    let p = OpenAiCompatibleProvider::builder()
        .api_key(KEY)
        .max_response_bytes(64)
        .transport(t.arc())
        .build()
        .unwrap();
    let e = p
        .complete(req("gpt-4o"), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::ResponseParse));
}

// --- streaming ---------------------------------------------------------------

async fn collect_events(step: Step) -> Vec<Result<StreamEvent, ProviderError>> {
    let t = ScriptedTransport::new(vec![step]);
    let s = provider(&t)
        .stream(req("gpt-4o"), &CallContext::new())
        .await
        .unwrap();
    s.collect::<Vec<_>>().await
}

#[tokio::test]
async fn streaming_text_is_invariant_under_chunking() {
    let body = fixture("openai", "stream_text.sse");
    let mut baseline = None;
    for size in [1usize, 2, 3, 7, 13, 64, usize::MAX] {
        let events = collect_events(Step::sse(body.clone(), size)).await;
        assert!(events.iter().all(Result::is_ok), "chunk size {size}");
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
        assert_eq!(r.request_id.as_deref(), Some("req_sse_1"));
        let u = r.usage.clone().unwrap();
        assert_eq!(
            (u.input_tokens, u.output_tokens, u.total_tokens),
            (11, 4, 15)
        );
        assert_eq!(r.provider_metadata["system_fingerprint"], "fp_s1");
        match &baseline {
            None => baseline = Some(r),
            Some(b) => assert_eq!(b, &r, "chunk size {size}"),
        }
    }
}

#[tokio::test]
async fn streaming_tool_calls_assemble_partial_arguments() {
    let t = ScriptedTransport::new(vec![Step::sse(
        fixture("openai", "stream_tool_call.sse"),
        11,
    )]);
    let mut r = req("gpt-4o");
    r.tools = vec![weather_tool()];
    let s = provider(&t).stream(r, &CallContext::new()).await.unwrap();
    let resp = s.collect_response().await.unwrap();
    assert_eq!(resp.finish_reason, FinishReason::ToolCalls);
    let calls = resp.tool_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[0],
        (
            "call_stream_1",
            "get_weather",
            &json!({"city": "Singapore"})
        )
    );
    assert_eq!(
        calls[1],
        ("call_stream_2", "get_time", &json!({"tz": "UTC"}))
    );
}

#[tokio::test]
async fn stream_deltas_are_emitted_incrementally() {
    let events = collect_events(Step::sse(fixture("openai", "stream_text.sse"), 5)).await;
    let texts: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Ok(StreamEvent::TextDelta { text }) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["Hello", ", world"]);
}

#[tokio::test]
async fn stream_without_done_marker_still_finishes() {
    let events = collect_events(Step::sse_whole(fixture("openai", "stream_no_done.sse"))).await;
    assert!(matches!(
        events.last(),
        Some(Ok(StreamEvent::Finish { .. }))
    ));
}

#[tokio::test]
async fn midstream_error_is_surfaced_after_partial_output() {
    let events = collect_events(Step::sse_whole(fixture(
        "openai",
        "stream_midstream_error.sse",
    )))
    .await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Ok(StreamEvent::TextDelta { text }) if text == "Partial"))
    );
    let err = events.last().unwrap().as_ref().unwrap_err();
    assert!(matches!(err.kind(), ProviderErrorKind::Server { .. }));
    assert!(err.is_retryable());
    assert_eq!(err.provider(), Some("openai"));
}

#[tokio::test]
async fn truncated_stream_is_an_interruption() {
    let events = collect_events(Step::sse_whole(fixture("openai", "stream_truncated.sse"))).await;
    let err = events.last().unwrap().as_ref().unwrap_err();
    assert!(matches!(err.kind(), ProviderErrorKind::StreamInterrupted));
}

#[tokio::test]
async fn transport_error_mid_stream_becomes_network_error() {
    let events = collect_events(Step::sse_then_error(
        b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"x\"}}]}\n\n".to_vec(),
        TransportError::Io("connection reset".into()),
    ))
    .await;
    assert!(matches!(
        events.last().unwrap().as_ref().unwrap_err().kind(),
        ProviderErrorKind::Network
    ));
}

#[tokio::test]
async fn cancelling_mid_stream_drops_the_connection() {
    let t = ScriptedTransport::new(vec![Step::sse_then_hang(
        b"data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n"
            .to_vec(),
    )]);
    let ctx = CallContext::new();
    let mut s = provider(&t).stream(req("gpt-4o"), &ctx).await.unwrap();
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
    let item = s.next().await.unwrap();
    assert!(item.unwrap_err().is_cancelled());
    assert!(s.next().await.is_none());
    drop(s);
    assert_eq!(t.open_bodies(), 0);
}

#[tokio::test]
async fn dropping_the_stream_drops_the_connection() {
    let t = ScriptedTransport::new(vec![Step::sse_then_hang(
        b"data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n"
            .to_vec(),
    )]);
    let mut s = provider(&t)
        .stream(req("gpt-4o"), &CallContext::new())
        .await
        .unwrap();
    let _ = s.next().await;
    assert_eq!(t.open_bodies(), 1);
    drop(s);
    assert_eq!(t.open_bodies(), 0);
}

#[tokio::test]
async fn explicit_stream_cancel_does_not_cancel_the_caller() {
    let t = ScriptedTransport::new(vec![Step::sse_then_hang(
        b"data: {\"choices\":[]}\n\n".to_vec(),
    )]);
    let ctx = CallContext::new();
    let mut s = provider(&t).stream(req("gpt-4o"), &ctx).await.unwrap();
    let _ = s.next().await;
    s.cancel();
    assert!(s.next().await.unwrap().unwrap_err().is_cancelled());
    assert!(!ctx.cancel.is_cancelled());
}

// --- errors --------------------------------------------------------------------

#[tokio::test]
async fn rate_limit_carries_retry_after() {
    let e = complete_err(Step::json_with(
        429,
        fixture("openai", "error_rate_limit.json"),
        &[("retry-after", "7"), ("x-request-id", "req_rl")],
    ))
    .await;
    assert!(matches!(e.kind(), ProviderErrorKind::RateLimited { .. }));
    assert_eq!(e.retry_after(), Some(Duration::from_secs(7)));
    assert!(e.is_retryable());
    assert_eq!(e.status(), Some(429));
    assert_eq!(e.request_id(), Some("req_rl"));
}

#[tokio::test]
async fn retry_after_ms_header_is_honoured() {
    let e = complete_err(Step::json_with(
        429,
        fixture("openai", "error_rate_limit.json"),
        &[("retry-after-ms", "1500")],
    ))
    .await;
    assert_eq!(e.retry_after(), Some(Duration::from_millis(1500)));
}

#[tokio::test]
async fn auth_error_does_not_leak_key_fragments() {
    let e = complete_err(Step::json(401, fixture("openai", "error_auth.json"))).await;
    assert!(matches!(e.kind(), ProviderErrorKind::Authentication));
    assert!(!e.is_retryable());
    let shown = format!("{e} {e:?}");
    assert!(!shown.contains("PLACEHOLDER"));
    assert!(!shown.contains(KEY));
}

#[tokio::test]
async fn invalid_request_context_length_model_and_server_errors() {
    let e = complete_err(Step::json(
        400,
        fixture("openai", "error_invalid_request.json"),
    ))
    .await;
    assert!(matches!(e.kind(), ProviderErrorKind::InvalidRequest));
    assert!(e.to_string().contains("temperature"));
    assert!(!e.is_retryable());

    let e = complete_err(Step::json(
        400,
        fixture("openai", "error_context_length.json"),
    ))
    .await;
    assert!(matches!(e.kind(), ProviderErrorKind::ContextLengthExceeded));

    let e = complete_err(Step::json(
        404,
        fixture("openai", "error_model_not_found.json"),
    ))
    .await;
    assert!(matches!(e.kind(), ProviderErrorKind::ModelNotFound));

    let e = complete_err(Step::json(500, fixture("openai", "error_server.json"))).await;
    assert!(matches!(
        e.kind(),
        ProviderErrorKind::Server { status: 500 }
    ));
    assert!(e.is_retryable());

    let e = complete_err(Step::json(502, b"<html>Bad gateway</html>".to_vec())).await;
    assert!(matches!(
        e.kind(),
        ProviderErrorKind::Server { status: 502 }
    ));
    assert!(!e.to_string().contains("<html>"));

    let e = complete_err(Step::json(404, b"<html>nope</html>".to_vec())).await;
    assert!(matches!(e.kind(), ProviderErrorKind::Configuration));
}

/// A 404 is `ModelNotFound` only when the body identifies a model problem (the
/// `model_not_found` code, or a message naming the model as OpenAI, vLLM and Ollama
/// send); any other 404 is a wrong endpoint, reported as a configuration error that
/// points at the base URL, without echoing the body and with the request id kept.
#[tokio::test]
async fn not_found_is_model_not_found_only_when_the_body_names_the_model() {
    let model_errors: [(&str, serde_json::Value); 4] = [
        (
            "openai code",
            serde_json::from_slice(&fixture("openai", "error_model_not_found.json")).unwrap(),
        ),
        (
            "code without message",
            json!({"error": {"code": "model_not_found"}}),
        ),
        (
            "vllm",
            json!({"object": "error", "message": "The model `x` does not exist.", "type": "NotFoundError", "code": 404}),
        ),
        (
            "ollama",
            json!({"error": "model \"llama9\" not found, try pulling it first"}),
        ),
    ];
    for (what, body) in model_errors {
        let e = complete_err(Step::json(404, body.to_string().into_bytes())).await;
        assert!(
            matches!(e.kind(), ProviderErrorKind::ModelNotFound),
            "{what}: {:?}",
            e.kind()
        );
        assert_eq!(e.status(), Some(404), "{what}");
    }

    let unknown_routes: [(&str, Vec<u8>); 5] = [
        (
            "anthropic-style proxy route",
            json!({"type": "error", "error": {"type": "not_found", "message": "No route for POST /v1/chat/completions"}})
                .to_string()
                .into_bytes(),
        ),
        (
            "openai unknown url",
            json!({"error": {"message": "Invalid URL (POST /v1/chat/complete)", "type": "invalid_request_error", "param": null, "code": null}})
                .to_string()
                .into_bytes(),
        ),
        (
            "route naming /models",
            json!({"error": {"message": "Not found: GET /api/models"}})
                .to_string()
                .into_bytes(),
        ),
        ("plain text", b"404 page not found".to_vec()),
        ("empty", Vec::new()),
    ];
    for (what, body) in unknown_routes {
        let t = ScriptedTransport::new(vec![Step::json_with(
            404,
            body,
            &[("x-request-id", "req_header_id")],
        )]);
        let e = provider(&t)
            .complete(req("gpt-4o"), &CallContext::new())
            .await
            .unwrap_err();
        assert!(
            matches!(e.kind(), ProviderErrorKind::Configuration),
            "{what}: {:?}",
            e.kind()
        );
        assert_eq!(e.status(), Some(404), "{what}");
        assert_eq!(e.request_id(), Some("req_header_id"), "{what}");
        let shown = format!("{e}");
        assert!(shown.contains("base_url"), "{what}: {shown}");
        for leaked in ["No route", "Invalid URL", "page not found", "/api/models"] {
            assert!(!shown.contains(leaked), "{what}: body echoed: {shown}");
        }
    }

    // `model_not_found` identifies the model whatever the status; a lenient proxy's
    // 400 without that code stays `InvalidRequest`.
    let e = complete_err(Step::json(
        400,
        json!({"error": {"message": "unknown model nope", "type": "invalid_request_error", "code": "model_not_found"}})
            .to_string()
            .into_bytes(),
    ))
    .await;
    assert!(matches!(e.kind(), ProviderErrorKind::ModelNotFound));
    let e = complete_err(Step::json(
        400,
        json!({"error": {"message": "unknown model nope", "type": "invalid_request_error"}})
            .to_string()
            .into_bytes(),
    ))
    .await;
    assert!(matches!(e.kind(), ProviderErrorKind::InvalidRequest));
}

#[tokio::test]
async fn error_bodies_echoing_the_key_are_redacted() {
    let body = json!({"error": {"message": format!("bad request near {KEY} oops"), "type": "invalid_request_error"}});
    let e = complete_err(Step::json(400, body.to_string().into_bytes())).await;
    let shown = format!("{e} {e:?}");
    assert!(!shown.contains(KEY), "{shown}");
}

#[tokio::test]
async fn http_errors_for_streams_are_returned_before_the_stream_starts() {
    let t = ScriptedTransport::new(vec![Step::json(
        429,
        fixture("openai", "error_rate_limit.json"),
    )]);
    let e = provider(&t)
        .stream(req("gpt-4o"), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::RateLimited { .. }));
}

#[tokio::test]
async fn transport_failures_map_to_provider_errors() {
    let e = complete_err(Step::Fail(TransportError::Connect("refused".into()))).await;
    assert!(matches!(e.kind(), ProviderErrorKind::Network));
    let e = complete_err(Step::Fail(TransportError::Timeout(
        craft_provider::TimeoutPhase::Response,
    )))
    .await;
    assert!(matches!(e.kind(), ProviderErrorKind::Timeout));
    let e = complete_err(Step::Fail(TransportError::Cancelled)).await;
    assert!(e.is_cancelled());
}

#[tokio::test]
async fn cancelled_or_expired_context_never_reaches_the_network() {
    let t = ScriptedTransport::new(vec![]);
    let ctx = CallContext::new();
    ctx.cancel.cancel();
    let e = provider(&t)
        .complete(req("gpt-4o"), &ctx)
        .await
        .unwrap_err();
    assert!(e.is_cancelled());
    let ctx = CallContext::new().with_timeout(Duration::ZERO);
    let e = provider(&t)
        .complete(req("gpt-4o"), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Timeout));
    assert_eq!(t.request_count(), 0);
}

// --- capabilities -------------------------------------------------------------------

#[tokio::test]
async fn unsupported_features_fail_before_any_request() {
    let t = ScriptedTransport::new(vec![]);
    let p = provider(&t);
    let ctx = CallContext::new();

    // Reasoning effort on a model known not to reason.
    let mut r = req("gpt-4o");
    r.params.reasoning_effort = Some(ReasoningEffort::High);
    let e = p.complete(r, &ctx).await.unwrap_err();
    assert!(
        matches!(e.kind(), ProviderErrorKind::Unsupported { capability } if capability == "reasoning")
    );

    // Images on a text-only model.
    let mut r = req("gpt-3.5-turbo");
    r.messages.push(Message {
        role: Role::User,
        content: vec![ContentBlock::Image {
            source: ImageSource::Reference {
                uri: "https://example.test/a.png".into(),
            },
        }],
    });
    let e = p.complete(r, &ctx).await.unwrap_err();
    assert!(
        matches!(e.kind(), ProviderErrorKind::Unsupported { capability } if capability == "image_input")
    );

    // Structured output on a model with no such capability.
    let mut r = req("gpt-3.5-turbo");
    r.response_format = ResponseFormat::JsonSchema {
        name: "n".into(),
        schema: json!({}),
        strict: true,
    };
    let e = p.complete(r, &ctx).await.unwrap_err();
    assert!(
        matches!(e.kind(), ProviderErrorKind::Unsupported { capability } if capability == "structured_output")
    );

    assert_eq!(t.request_count(), 0);
}

#[tokio::test]
async fn provider_level_capability_overrides_are_enforced() {
    let t = ScriptedTransport::new(vec![]);
    let p = OpenAiCompatibleProvider::local_builder()
        .capabilities(ProviderCapabilities {
            tool_calling: false,
            streaming: false,
            ..ProviderCapabilities::NONE
        })
        .transport(t.arc())
        .build()
        .unwrap();
    let mut r = req("llama3:8b");
    r.tools = vec![weather_tool()];
    let e = p.complete(r, &CallContext::new()).await.unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Unsupported { .. }));
    let e = p
        .stream(req("llama3:8b"), &CallContext::new())
        .await
        .unwrap_err();
    assert!(
        matches!(e.kind(), ProviderErrorKind::Unsupported { capability } if capability == "streaming")
    );
}

#[tokio::test]
async fn invalid_requests_are_rejected_locally() {
    let t = ScriptedTransport::new(vec![]);
    let p = provider(&t);
    let mut r = req("gpt-4o");
    r.messages.clear();
    let e = p.complete(r, &CallContext::new()).await.unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::InvalidRequest));
    assert_eq!(t.request_count(), 0);
}

#[tokio::test]
async fn model_metadata_comes_from_override_builtin_or_default() {
    let t = ScriptedTransport::new(vec![]);
    let custom = ModelCapabilities {
        context_window: 32_000,
        max_output_tokens: Some(4_000),
        tool_calling: false,
        streaming: true,
        image_input: false,
        reasoning: false,
        structured_output: false,
        provider_specific: Default::default(),
    };
    let p = OpenAiCompatibleProvider::builder()
        .api_key(KEY)
        .transport(t.arc())
        .model_capabilities(ModelId::new("my-tuned").unwrap(), custom.clone())
        .build()
        .unwrap();
    let ctx = CallContext::new();
    let known = p
        .model_metadata(&ModelId::new("gpt-4.1-mini").unwrap(), &ctx)
        .await
        .unwrap();
    assert_eq!(known.capabilities.context_window, 1_047_576);
    assert_eq!(
        known.capabilities.provider_specific["capability_source"],
        "builtin"
    );
    let over = p
        .model_metadata(&ModelId::new("my-tuned").unwrap(), &ctx)
        .await
        .unwrap();
    assert_eq!(over.capabilities.context_window, 32_000);
    assert!(!over.capabilities.tool_calling);
    assert_eq!(
        over.capabilities.provider_specific["capability_source"],
        "override"
    );
    let unknown = p
        .model_metadata(&ModelId::new("mystery").unwrap(), &ctx)
        .await
        .unwrap();
    assert_eq!(
        unknown.capabilities.provider_specific["capability_source"],
        "default"
    );
    assert_eq!(unknown.provider_id.as_str(), "openai");

    // The override is enforced on requests.
    let mut r = req("my-tuned");
    r.tools = vec![weather_tool()];
    assert!(p.complete(r, &ctx).await.is_err());
}

#[tokio::test]
async fn list_models_parses_and_skips_invalid_ids() {
    let t = ScriptedTransport::new(vec![Step::json(200, fixture("openai", "models.json"))]);
    let models = provider(&t).list_models(&CallContext::new()).await.unwrap();
    let ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["gpt-4o", "o3-mini", "llama3:8b"]);
    assert!(models[1].capabilities.reasoning);
    assert_eq!(t.last().url.as_str(), "https://api.openai.com/v1/models");
    assert_eq!(t.last().method.as_str(), "GET");
}

#[test]
fn provider_capabilities_are_reported() {
    let t = ScriptedTransport::new(vec![]);
    let caps = provider(&t).capabilities();
    assert!(caps.streaming && caps.tool_calling && caps.image_input && caps.structured_output);
    let local = OpenAiCompatibleProvider::local_builder()
        .transport(t.arc())
        .build()
        .unwrap();
    assert!(!local.capabilities().reasoning);
}

// --- secrets & builder ---------------------------------------------------------------

#[test]
fn secret_never_appears_in_debug_output() {
    let t = ScriptedTransport::new(vec![]);
    let p = provider(&t);
    let shown = format!("{p:?}");
    assert!(!shown.contains(KEY), "{shown}");
}

#[test]
fn builder_validation() {
    let t = ScriptedTransport::new(vec![]);
    // Bearer auth requires a key.
    assert!(
        OpenAiCompatibleProvider::builder()
            .transport(t.arc())
            .build()
            .is_err()
    );
    // A key with auth disabled is a contradiction.
    assert!(
        OpenAiCompatibleProvider::builder()
            .api_key(KEY)
            .no_auth()
            .transport(t.arc())
            .build()
            .is_err()
    );
    // Bad URLs and ids.
    assert!(
        OpenAiCompatibleProvider::builder()
            .api_key(KEY)
            .base_url("nope")
            .transport(t.arc())
            .build()
            .is_err()
    );
    assert!(
        OpenAiCompatibleProvider::builder()
            .api_key(KEY)
            .id("bad id")
            .transport(t.arc())
            .build()
            .is_err()
    );
    assert!(
        OpenAiCompatibleProvider::builder()
            .api_key("")
            .transport(t.arc())
            .build()
            .is_err()
    );
    // Invalid capability override.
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
        OpenAiCompatibleProvider::builder()
            .api_key(KEY)
            .model_capabilities(ModelId::new("m").unwrap(), bad)
            .transport(t.arc())
            .build()
            .is_err()
    );
}

#[tokio::test]
async fn provider_extra_params_pass_through_without_overriding() {
    let t = ScriptedTransport::new(vec![Step::json(200, fixture("openai", "chat_basic.json"))]);
    let mut r = req("gpt-4o");
    r.params
        .extra
        .insert("logit_bias".into(), json!({"50256": -100}));
    r.params.extra.insert("messages".into(), json!("evil"));
    provider(&t).complete(r, &CallContext::new()).await.unwrap();
    let body = t.last().json();
    assert_eq!(body["logit_bias"]["50256"], -100);
    assert!(body["messages"].is_array());
}

#[tokio::test]
async fn call_context_attempt_is_visible_to_transport() {
    let t = ScriptedTransport::new(vec![Step::json(200, fixture("openai", "chat_basic.json"))]);
    let mut ctx = CallContext::new();
    ctx.attempt = 3;
    provider(&t).complete(req("gpt-4o"), &ctx).await.unwrap();
    assert_eq!(t.last().ctx_attempt, 3);
}
