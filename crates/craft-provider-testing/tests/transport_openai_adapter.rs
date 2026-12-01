//! Validation of `MockedTransport` against the production `OpenAiCompatibleProvider`.
//!
//! Realistic payloads come from `craft-provider`'s fixtures (single source of truth) via
//! `fixtures::transport_support`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common_support;

use std::time::Duration;

use common_support::DUMMY_KEY;
use craft_domain::names::ModelId;
use craft_provider::{
    CallContext, ChatRequest, FinishReason, Message, OpenAiCompatibleProvider, Provider,
    ProviderErrorKind, StreamEvent, Timeouts, ToolDefinition,
};
use craft_provider_testing::common::{ResponseSpec, SseEvent, StreamStep, TransportFailure};
use craft_provider_testing::fixtures::transport_support::{
    json_fixture_response, provider_fixture_json, sse_fixture_response,
};
use craft_provider_testing::transport::MockedTransport;
use futures::StreamExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::time::Instant;

fn provider(t: &MockedTransport) -> OpenAiCompatibleProvider {
    OpenAiCompatibleProvider::builder()
        .api_key(DUMMY_KEY)
        .transport(Arc::new(t.clone()))
        .build()
        .unwrap()
}

fn req() -> ChatRequest {
    ChatRequest::new(
        ModelId::new("gpt-4o").unwrap(),
        vec![Message::user("hello")],
    )
}

fn weather_tool() -> ToolDefinition {
    ToolDefinition::new(
        "get_weather",
        "Weather for a city",
        json!({"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]}),
    )
}

fn transport_with(name: &str, status: u16) -> MockedTransport {
    MockedTransport::builder()
        .expect_request()
        .method("POST")
        .path("/v1/chat/completions")
        .respond_with(json_fixture_response("openai", name, status).unwrap())
        .redact_secret(DUMMY_KEY)
        .build()
}

// --- request construction + authentication ---------------------------------------------

#[tokio::test]
async fn request_is_built_exactly_as_the_adapter_promises() {
    let t = MockedTransport::builder()
        .expect_request()
        .method("POST")
        .url("https://api.openai.com/v1/chat/completions")
        .header("authorization", format!("Bearer {DUMMY_KEY}"))
        .header("accept", "application/json")
        .header("content-type", "application/json")
        .json_body_contains(json!({
            "model": "gpt-4o",
            "messages": [{"role": "system", "content": "be brief"}, {"role": "user", "content": "hello"}],
            "temperature": 0.7,
            "max_completion_tokens": 256,
            "tools": [{"type": "function", "function": {"name": "get_weather"}}],
        }))
        .respond_with(json_fixture_response("openai", "chat_basic.json", 200).unwrap())
        .redact_secret(DUMMY_KEY)
        .build();
    let mut r = req();
    r.system = Some("be brief".into());
    r.params.temperature = Some(0.7);
    r.params.max_tokens = Some(256);
    r.tools = vec![weather_tool()];
    provider(&t).complete(r, &CallContext::new()).await.unwrap();
    t.assert_all_expectations_matched();
    t.assert_no_mock_errors();
}

#[tokio::test]
async fn wrong_auth_header_is_caught_and_the_diagnostic_hides_the_key() {
    let t = MockedTransport::builder()
        .redact_secret(DUMMY_KEY)
        .expect_request()
        .header("authorization", "Bearer some-other-key-xyz")
        .respond_with_empty(200)
        .build();
    let err = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    // The adapter reports a sanitised network-class error; the mock keeps the details.
    let shown = format!("{err} {err:?}");
    assert!(!shown.contains(DUMMY_KEY), "{shown}");
    let mock_err = &t.mock_errors()[0];
    let detail = t.engine().diagnostics().render_error(mock_err);
    assert!(!detail.contains(DUMMY_KEY), "{detail}");
    assert!(!detail.contains("some-other-key"), "{detail}");
    assert!(detail.contains("authorization"), "{detail}");
}

// --- non-streaming ---------------------------------------------------------------------

#[tokio::test]
async fn text_completion_with_usage() {
    let t = transport_with("chat_basic.json", 200);
    let r = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(r.text(), "Hello! How can I help you today?");
    assert_eq!(r.finish_reason, FinishReason::Stop);
    let u = r.usage.unwrap();
    assert_eq!(
        (u.input_tokens, u.output_tokens, u.total_tokens),
        (13, 9, 22)
    );
    t.assert_request_count(1);
}

#[tokio::test]
async fn tool_call_completion() {
    let t = transport_with("chat_tool_call.json", 200);
    let mut r = req();
    r.tools = vec![weather_tool()];
    let resp = provider(&t).complete(r, &CallContext::new()).await.unwrap();
    assert_eq!(resp.finish_reason, FinishReason::ToolCalls);
    assert_eq!(
        resp.tool_calls(),
        vec![(
            "call_weather_1",
            "get_weather",
            &json!({"city": "Singapore", "unit": "celsius"})
        )]
    );
}

#[tokio::test]
async fn fixture_json_can_also_be_built_from_the_typed_value() {
    // Same payload, but through ResponseSpec::json from the parsed fixture.
    let body: Value = provider_fixture_json("openai", "chat_basic.json").unwrap();
    let t = MockedTransport::builder()
        .respond_with_json(200, body)
        .build();
    let r = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(r.text(), "Hello! How can I help you today?");
}

// --- streaming -------------------------------------------------------------------------

fn chunk_event(delta: Value, finish: Value) -> SseEvent {
    SseEvent::json(&json!({
        "id": "chatcmpl-x", "object": "chat.completion.chunk", "model": "gpt-4o",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]
    }))
}

#[tokio::test]
async fn streaming_text_from_scripted_sse_events() {
    let t = MockedTransport::builder()
        .expect_request()
        .json_body_contains(json!({"stream": true, "stream_options": {"include_usage": true}}))
        .header("accept", "text/event-stream")
        .respond_with_sse([
            chunk_event(json!({"role": "assistant", "content": ""}), Value::Null),
            chunk_event(json!({"content": "Hel"}), Value::Null),
            chunk_event(json!({"content": "lo"}), Value::Null),
            chunk_event(json!({}), json!("stop")),
            SseEvent::done(),
        ])
        .build();
    let events: Vec<_> = provider(&t)
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect()
        .await;
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            Ok(StreamEvent::TextDelta { text }) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Hello");
    assert!(matches!(
        events.last(),
        Some(Ok(StreamEvent::Finish { .. }))
    ));
    t.assert_all_expectations_matched();
    t.assert_streams_completed();
    assert_eq!(t.open_streams(), 0);
}

#[tokio::test]
async fn streaming_text_fixture_is_invariant_under_chunking() {
    let mut baseline = None;
    for size in [1usize, 3, 17, usize::MAX] {
        let t = MockedTransport::builder()
            .respond_with(sse_fixture_response("openai", "stream_text.sse", size).unwrap())
            .build();
        let resp = provider(&t)
            .stream(req(), &CallContext::new())
            .await
            .unwrap()
            .collect_response()
            .await
            .unwrap();
        assert_eq!(resp.text(), "Hello, world");
        match &baseline {
            None => baseline = Some(resp),
            Some(b) => assert_eq!(b, &resp, "chunk size {size}"),
        }
    }
}

#[tokio::test]
async fn streaming_tool_calls_fixture() {
    let t = MockedTransport::builder()
        .respond_with(sse_fixture_response("openai", "stream_tool_call.sse", 11).unwrap())
        .build();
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
    assert_eq!(resp.tool_calls().len(), 2);
    assert_eq!(resp.tool_calls()[0].0, "call_stream_1");
}

#[tokio::test]
async fn streaming_tool_call_from_scripted_partial_argument_deltas() {
    let tool_delta = |args: &str, first: bool| {
        let mut call = json!({"index": 0, "function": {"arguments": args}});
        if first {
            call["id"] = json!("call_s1");
            call["type"] = json!("function");
            call["function"]["name"] = json!("get_weather");
        }
        chunk_event(json!({"tool_calls": [call]}), Value::Null)
    };
    let t = MockedTransport::builder()
        .respond_with_sse([
            tool_delta("", true),
            tool_delta("{\"city\":", false),
            tool_delta("\"Singapore\"}", false),
            chunk_event(json!({}), json!("tool_calls")),
            SseEvent::done(),
        ])
        .build();
    let resp = provider(&t)
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap();
    assert_eq!(
        resp.tool_calls(),
        vec![("call_s1", "get_weather", &json!({"city": "Singapore"}))]
    );
}

// --- errors ----------------------------------------------------------------------------

#[tokio::test]
async fn rate_limit_with_retry_after() {
    let t = MockedTransport::builder()
        .respond_with(
            json_fixture_response("openai", "error_rate_limit.json", 429)
                .unwrap()
                .with_header("retry-after", "7")
                .with_header("x-request-id", "req_rl"),
        )
        .build();
    let e = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::RateLimited { .. }));
    assert_eq!(e.retry_after(), Some(Duration::from_secs(7)));
    assert!(e.is_retryable());
    assert_eq!(e.request_id(), Some("req_rl"));
}

#[tokio::test]
async fn authentication_error_does_not_leak_the_key() {
    let t = transport_with("error_auth.json", 401);
    let e = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Authentication));
    assert!(!format!("{e} {e:?}").contains(DUMMY_KEY));
    // The recorded request still carries the real key for assertions, redacted in Debug.
    let r = t.last_request().unwrap();
    assert_eq!(
        r.header("authorization").unwrap().expose(),
        format!("Bearer {DUMMY_KEY}")
    );
    assert!(!format!("{r:?}").contains(DUMMY_KEY));
}

#[tokio::test]
async fn malformed_json_body_is_a_parse_error() {
    let t = transport_with("malformed.json", 200);
    let e = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::ResponseParse));
}

#[tokio::test]
async fn server_error_context_length_and_model_not_found_map() {
    for (file, status, check) in [
        ("error_server.json", 500u16, 0u8),
        ("error_context_length.json", 400, 1),
        ("error_model_not_found.json", 404, 2),
    ] {
        let t = transport_with(file, status);
        let e = provider(&t)
            .complete(req(), &CallContext::new())
            .await
            .unwrap_err();
        match check {
            0 => assert!(
                matches!(e.kind(), ProviderErrorKind::Server { .. }),
                "{file}"
            ),
            1 => assert!(
                matches!(e.kind(), ProviderErrorKind::ContextLengthExceeded),
                "{file}"
            ),
            _ => assert!(
                matches!(e.kind(), ProviderErrorKind::ModelNotFound),
                "{file}"
            ),
        }
    }
}

#[tokio::test]
async fn in_stream_error_event_after_partial_output() {
    let t = MockedTransport::builder()
        .respond_with(sse_fixture_response("openai", "stream_midstream_error.sse", 64).unwrap())
        .build();
    let events: Vec<_> = provider(&t)
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect()
        .await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Ok(StreamEvent::TextDelta { text }) if text == "Partial"))
    );
    let err = events.last().unwrap().as_ref().unwrap_err();
    assert!(matches!(err.kind(), ProviderErrorKind::Server { .. }));
}

#[tokio::test]
async fn transport_level_mid_stream_error_becomes_a_network_error() {
    let t = MockedTransport::builder()
        .respond_with_stream(
            200,
            vec![
                StreamStep::chunk(
                    "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"x\"}}]}\n\n",
                ),
                StreamStep::Error(TransportFailure::io("connection reset")),
            ],
        )
        .build();
    let events: Vec<_> = provider(&t)
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect()
        .await;
    assert!(matches!(
        events.last().unwrap().as_ref().unwrap_err().kind(),
        ProviderErrorKind::Network
    ));
}

#[tokio::test]
async fn truncated_stream_fixture_is_an_interruption() {
    let t = MockedTransport::builder()
        .respond_with(sse_fixture_response("openai", "stream_truncated.sse", 1024).unwrap())
        .build();
    let events: Vec<_> = provider(&t)
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect()
        .await;
    assert!(matches!(
        events.last().unwrap().as_ref().unwrap_err().kind(),
        ProviderErrorKind::StreamInterrupted
    ));
}

#[tokio::test]
async fn body_cut_mid_event_is_an_interruption() {
    let t = MockedTransport::builder()
        .respond_with_stream(
            200,
            vec![
                StreamStep::chunk(
                    "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"x\"}}]}\n\ndata: {\"id\":\"c\",\"choi",
                ),
                StreamStep::End,
            ],
        )
        .build();
    let events: Vec<_> = provider(&t)
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect()
        .await;
    assert!(events.last().unwrap().is_err());
}

// --- cancellation and timeouts (virtual time) ----------------------------------------

#[tokio::test(start_paused = true)]
async fn cancelling_a_stalled_stream_is_prompt_and_frees_the_connection() {
    let t = MockedTransport::builder()
        .respond_with_stream(
            200,
            vec![
                StreamStep::chunk(
                    "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
                ),
                StreamStep::Hang,
            ],
        )
        .build();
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
    assert_eq!(t.open_streams(), 1);
    let token = ctx.cancel.clone();
    let start = Instant::now();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        token.cancel();
    });
    let item = s.next().await.unwrap();
    assert!(item.unwrap_err().is_cancelled());
    assert_eq!(start.elapsed(), Duration::from_millis(30));
    drop(s);
    assert_eq!(t.open_streams(), 0);
}

#[tokio::test(start_paused = true)]
async fn dropping_the_provider_stream_releases_the_mock_connection() {
    let t = MockedTransport::builder()
        .respond_with_stream(
            200,
            vec![StreamStep::chunk("data: {}\n\n"), StreamStep::Hang],
        )
        .build();
    let mut s = provider(&t)
        .stream(req(), &CallContext::new())
        .await
        .unwrap();
    let _ = s.next().await;
    assert_eq!(t.open_streams(), 1);
    drop(s);
    assert_eq!(t.open_streams(), 0);
}

#[tokio::test(start_paused = true)]
async fn slow_response_head_hits_the_adapters_response_timeout() {
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::text(200, "late").delayed(Duration::from_secs(600)))
        .build();
    let start = Instant::now();
    let e = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Timeout), "{e}");
    // Default response timeout is 120s; nothing like 600s elapsed.
    assert_eq!(start.elapsed(), Duration::from_secs(120));
}

#[tokio::test(start_paused = true)]
async fn custom_adapter_timeouts_and_idle_stream_timeout() {
    let t = MockedTransport::builder()
        .respond_with_stream(
            200,
            vec![
                StreamStep::chunk(
                    "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
                ),
                StreamStep::Hang,
            ],
        )
        .build();
    let p = OpenAiCompatibleProvider::builder()
        .api_key(DUMMY_KEY)
        .transport(Arc::new(t.clone()))
        .timeouts(Timeouts {
            response: Duration::from_secs(5),
            stream_idle: Duration::from_secs(2),
            total: None,
        })
        .build()
        .unwrap();
    let events: Vec<_> = p
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect()
        .await;
    assert!(matches!(
        events.last().unwrap().as_ref().unwrap_err().kind(),
        ProviderErrorKind::Timeout
    ));
}

#[tokio::test(start_paused = true)]
async fn call_deadline_is_honoured() {
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::text(200, "late").delayed(Duration::from_secs(60)))
        .build();
    let ctx = CallContext::new().with_timeout(Duration::from_secs(3));
    let start = Instant::now();
    let e = provider(&t).complete(req(), &ctx).await.unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Timeout));
    assert!(start.elapsed() <= Duration::from_secs(3));
}

#[tokio::test]
async fn transport_failures_map_to_provider_errors() {
    for (failure, expect_network, expect_timeout) in [
        (TransportFailure::ConnectionRefused, true, false),
        (TransportFailure::io("reset"), true, false),
        (TransportFailure::timeout(), false, true),
    ] {
        let t = MockedTransport::builder()
            .respond_with_error(failure)
            .build();
        let e = provider(&t)
            .complete(req(), &CallContext::new())
            .await
            .unwrap_err();
        assert_eq!(
            matches!(e.kind(), ProviderErrorKind::Network),
            expect_network
        );
        assert_eq!(
            matches!(e.kind(), ProviderErrorKind::Timeout),
            expect_timeout
        );
    }
    let t = MockedTransport::builder()
        .respond_with_error(TransportFailure::Cancelled)
        .build();
    assert!(
        provider(&t)
            .complete(req(), &CallContext::new())
            .await
            .unwrap_err()
            .is_cancelled()
    );
}

#[tokio::test]
async fn retry_style_sequence_429_then_success() {
    // The shape a router retry test needs: first call throttled, second succeeds.
    let t = MockedTransport::builder()
        .respond_with(
            json_fixture_response("openai", "error_rate_limit.json", 429)
                .unwrap()
                .with_header("retry-after", "1"),
        )
        .respond_with(json_fixture_response("openai", "chat_basic.json", 200).unwrap())
        .build();
    let p = provider(&t);
    let first = p.complete(req(), &CallContext::new()).await.unwrap_err();
    assert!(first.is_retryable());
    let second = p.complete(req(), &CallContext::new()).await.unwrap();
    assert_eq!(second.text(), "Hello! How can I help you today?");
    t.assert_request_count(2);
    t.assert_all_expectations_matched();
}
