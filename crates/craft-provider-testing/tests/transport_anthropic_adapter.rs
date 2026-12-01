//! Validation of `MockedTransport` against the production `AnthropicProvider`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common_support;

use std::sync::Arc;
use std::time::Duration;

use common_support::DUMMY_KEY;
use craft_domain::names::ModelId;
use craft_provider::{
    AnthropicProvider, CallContext, ChatRequest, FinishReason, Message, Provider,
    ProviderErrorKind, StreamEvent, ToolDefinition,
};
use craft_provider_testing::common::{ResponseSpec, SseEvent, StreamStep, TransportFailure};
use craft_provider_testing::fixtures::transport_support::{
    json_fixture_response, sse_fixture_response,
};
use craft_provider_testing::transport::MockedTransport;
use futures::StreamExt;
use serde_json::json;
use tokio::time::Instant;

const MODEL: &str = "claude-sonnet-4-5-20250929";

fn provider(t: &MockedTransport) -> AnthropicProvider {
    AnthropicProvider::builder()
        .api_key(DUMMY_KEY)
        .transport(Arc::new(t.clone()))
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

fn one(name: &str, status: u16) -> MockedTransport {
    MockedTransport::builder()
        .redact_secret(DUMMY_KEY)
        .respond_with(json_fixture_response("anthropic", name, status).unwrap())
        .build()
}

#[tokio::test]
async fn request_construction_and_authentication() {
    let t = MockedTransport::builder()
        .expect_request()
        .method("POST")
        .url("https://api.anthropic.com/v1/messages")
        .header("x-api-key", DUMMY_KEY)
        .header("anthropic-version", "2023-06-01")
        .header_absent("authorization")
        .header("content-type", "application/json")
        .json_body_contains(json!({
            "model": MODEL,
            "max_tokens": 8192,
            "system": "be brief",
            "messages": [{"role": "user"}],
            "tools": [{"name": "get_weather"}],
        }))
        .respond_with(json_fixture_response("anthropic", "message_basic.json", 200).unwrap())
        .redact_secret(DUMMY_KEY)
        .build();
    let mut r = req();
    r.system = Some("be brief".into());
    r.tools = vec![weather_tool()];
    provider(&t).complete(r, &CallContext::new()).await.unwrap();
    t.assert_all_expectations_matched();
    t.assert_no_mock_errors();
}

#[tokio::test]
async fn text_completion() {
    let t = one("message_basic.json", 200);
    let r = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap();
    assert!(!r.text().is_empty());
    assert_eq!(r.finish_reason, FinishReason::Stop);
    assert!(r.usage.is_some());
}

#[tokio::test]
async fn tool_use_completion() {
    let t = one("message_tool_use.json", 200);
    let r = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(r.finish_reason, FinishReason::ToolCalls);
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
async fn streaming_text_fixture_under_every_chunking() {
    let mut baseline = None;
    for size in [1usize, 5, 23, usize::MAX] {
        let t = MockedTransport::builder()
            .expect_request()
            .json_body_contains(json!({"stream": true}))
            .respond_with(sse_fixture_response("anthropic", "stream_text.sse", size).unwrap())
            .build();
        let resp = provider(&t)
            .stream(req(), &CallContext::new())
            .await
            .unwrap()
            .collect_response()
            .await
            .unwrap();
        assert_eq!(resp.text(), "Hello, world");
        t.assert_all_expectations_matched();
        match &baseline {
            None => baseline = Some(resp),
            Some(b) => assert_eq!(b, &resp, "chunk size {size}"),
        }
    }
}

#[tokio::test]
async fn streaming_tool_use_fixture() {
    let t = MockedTransport::builder()
        .respond_with(sse_fixture_response("anthropic", "stream_tool_use.sse", 9).unwrap())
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
async fn streaming_text_from_scripted_named_sse_events() {
    // Anthropic frames events with `event:` names; SseEvent renders them.
    let ev = |name: &str, data: serde_json::Value| SseEvent::json(&data).event(name);
    let t = MockedTransport::builder()
        .respond_with_sse([
            ev(
                "message_start",
                json!({"type": "message_start", "message": {"id": "msg_1", "type": "message",
                    "role": "assistant", "model": MODEL, "content": [],
                    "usage": {"input_tokens": 3, "output_tokens": 0}}}),
            ),
            ev(
                "content_block_start",
                json!({"type": "content_block_start", "index": 0,
                    "content_block": {"type": "text", "text": ""}}),
            ),
            ev(
                "content_block_delta",
                json!({"type": "content_block_delta", "index": 0,
                    "delta": {"type": "text_delta", "text": "Hi there"}}),
            ),
            ev(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            ev(
                "message_delta",
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
                    "usage": {"output_tokens": 2}}),
            ),
            ev("message_stop", json!({"type": "message_stop"})),
        ])
        .build();
    let resp = provider(&t)
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap();
    assert_eq!(resp.text(), "Hi there");
    assert_eq!(resp.finish_reason, FinishReason::Stop);
}

#[tokio::test]
async fn rate_limit_with_retry_after() {
    let t = MockedTransport::builder()
        .respond_with(
            json_fixture_response("anthropic", "error_rate_limit.json", 429)
                .unwrap()
                .with_header("retry-after", "30")
                .with_header("request-id", "req_011test"),
        )
        .build();
    let e = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::RateLimited { .. }));
    assert_eq!(e.retry_after(), Some(Duration::from_secs(30)));
    assert!(e.is_retryable());
}

#[tokio::test]
async fn auth_permission_and_invalid_request_errors() {
    let t = one("error_auth.json", 401);
    let e = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Authentication));
    assert!(!format!("{e} {e:?}").contains(DUMMY_KEY));

    let t = one("error_permission.json", 403);
    let e = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Authorization));

    let t = one("error_invalid_request.json", 400);
    let e = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::InvalidRequest));

    let t = one("error_overloaded.json", 529);
    let e = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(
        e.kind(),
        ProviderErrorKind::Server { status: 529 }
    ));
}

#[tokio::test]
async fn malformed_json_is_a_parse_error() {
    let t = one("malformed.json", 200);
    let e = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::ResponseParse));
}

#[tokio::test]
async fn in_stream_overloaded_error() {
    let t = MockedTransport::builder()
        .respond_with(sse_fixture_response("anthropic", "stream_error.sse", 40).unwrap())
        .build();
    let events: Vec<_> = provider(&t)
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect()
        .await;
    let err = events.last().unwrap().as_ref().unwrap_err();
    assert!(matches!(
        err.kind(),
        ProviderErrorKind::Server { status: 529 }
    ));
    assert!(err.is_retryable());
}

#[tokio::test]
async fn truncated_stream_fixture_is_interrupted() {
    let t = MockedTransport::builder()
        .respond_with(sse_fixture_response("anthropic", "stream_truncated.sse", 1000).unwrap())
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
async fn mid_stream_connection_reset_is_a_network_error() {
    let t = MockedTransport::builder()
        .respond_with_stream(
            200,
            vec![
                StreamStep::chunk("event: ping\ndata: {\"type\":\"ping\"}\n\n"),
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

#[tokio::test(start_paused = true)]
async fn cancellation_mid_stream_and_idle_timeout() {
    let stalled = || {
        MockedTransport::builder()
            .respond_with_stream(
                200,
                vec![
                    StreamStep::chunk("event: ping\ndata: {\"type\":\"ping\"}\n\n"),
                    StreamStep::Hang,
                ],
            )
            .build()
    };

    // Cancellation.
    let t = stalled();
    let ctx = CallContext::new();
    let mut s = provider(&t).stream(req(), &ctx).await.unwrap();
    let token = ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        token.cancel();
    });
    let start = Instant::now();
    let mut last = None;
    while let Some(item) = s.next().await {
        last = Some(item);
    }
    assert!(last.unwrap().unwrap_err().is_cancelled());
    assert_eq!(start.elapsed(), Duration::from_millis(20));
    drop(s);
    assert_eq!(t.open_streams(), 0);

    // Idle timeout (adapter default 60 s).
    let t = stalled();
    let start = Instant::now();
    let events: Vec<_> = provider(&t)
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect()
        .await;
    assert!(matches!(
        events.last().unwrap().as_ref().unwrap_err().kind(),
        ProviderErrorKind::Timeout
    ));
    assert_eq!(start.elapsed(), Duration::from_secs(60));
}

#[tokio::test(start_paused = true)]
async fn slow_head_times_out() {
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::text(200, "late").delayed(Duration::from_secs(1000)))
        .build();
    let e = provider(&t)
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Timeout));
}

#[tokio::test]
async fn text_delta_events_arrive_incrementally_with_scripted_pacing() {
    // Chunk-by-chunk delivery lets tests observe incremental events deterministically.
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::sse_body(
            std::fs::read(
                craft_provider_testing::fixtures::transport_support::provider_fixture_dir()
                    .join("anthropic")
                    .join("stream_text.sse"),
            )
            .unwrap(),
            7,
        ))
        .build();
    let mut s = provider(&t)
        .stream(req(), &CallContext::new())
        .await
        .unwrap();
    let mut deltas = 0;
    while let Some(ev) = s.next().await {
        if matches!(ev.unwrap(), StreamEvent::TextDelta { .. }) {
            deltas += 1;
        }
    }
    assert!(deltas >= 2, "text arrives as several deltas, got {deltas}");
}
