//! `craft-provider`'s interim `ScriptedTransport` scenarios, re-expressed with
//! `MockedTransport`. This proves the interim helper (`craft-provider/tests/common`) can
//! be replaced without losing coverage.
//!
//! | interim `ScriptedTransport` | `MockedTransport` |
//! |---|---|
//! | `Step::json(status, body)` | `ResponseSpec::json` / `json_fixture_response` |
//! | `Step::json_with(.., headers)` | `.with_header(..)` |
//! | `Step::sse(body, chunk)` | `ResponseSpec::sse_body(body, chunk)` |
//! | `Step::sse_then_hang(body)` | `ResponseSpec::stream(200, [chunk, StreamStep::Hang])` |
//! | `Step::sse_then_error(body, e)` | `[chunk, StreamStep::Error(failure)]` |
//! | `Step::Fail(e)` | `ResponseSpec::error(TransportFailure)` |
//! | `t.last()` / `t.requests()` | `t.last_request()` / `t.received_requests()` |
//! | `t.open_bodies()` | `t.open_streams()` |
//! | exhausted script => `Other("...no more steps")` | strict mode => `MockError::SequenceExhausted` |
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common_support;

use std::sync::Arc;
use std::time::Duration;

use common_support::DUMMY_KEY;
use craft_domain::names::ModelId;
use craft_provider::{
    CallContext, ChatRequest, Message, OpenAiCompatibleProvider, Provider, ProviderErrorKind,
    StreamEvent, ToolChoice, ToolDefinition, TransportError,
};
use craft_provider_testing::common::{ResponseSpec, StreamStep, TransportFailure};
use craft_provider_testing::fixtures::transport_support::{
    json_fixture_response, provider_fixture,
};
use craft_provider_testing::transport::MockedTransport;
use futures::StreamExt;
use serde_json::json;

fn provider(t: &MockedTransport) -> OpenAiCompatibleProvider {
    OpenAiCompatibleProvider::builder()
        .api_key(DUMMY_KEY)
        .transport(Arc::new(t.clone()))
        .build()
        .unwrap()
}

fn req(model: &str) -> ChatRequest {
    ChatRequest::new(ModelId::new(model).unwrap(), vec![Message::user("hello")])
}

/// Port of `request_url_headers_and_body`.
#[tokio::test]
async fn ported_request_url_headers_and_body() {
    let t = MockedTransport::builder()
        .respond_with(json_fixture_response("openai", "chat_basic.json", 200).unwrap())
        .build();
    let mut r = req("gpt-4o");
    r.system = Some("be brief".into());
    r.params.temperature = Some(0.7);
    r.params.max_tokens = Some(256);
    r.tools = vec![ToolDefinition::new(
        "get_weather",
        "Weather for a city",
        json!({"type": "object", "properties": {"city": {"type": "string"}}}),
    )];
    r.tool_choice = ToolChoice::Tool {
        name: "get_weather".into(),
    };
    r.metadata.insert("session".into(), json!("never-sent"));
    provider(&t).complete(r, &CallContext::new()).await.unwrap();

    let sent = t.last_request().unwrap();
    assert_eq!(
        sent.url().as_str(),
        "https://api.openai.com/v1/chat/completions"
    );
    assert_eq!(sent.method(), "POST");
    assert_eq!(
        sent.header("authorization").unwrap().expose(),
        format!("Bearer {DUMMY_KEY}")
    );
    assert_eq!(sent.header("accept").unwrap().expose(), "application/json");
    let body = sent.json_body().unwrap();
    assert_eq!(body["model"], "gpt-4o");
    assert_eq!(body["max_completion_tokens"], 256);
    assert_eq!(body["tool_choice"]["function"]["name"], "get_weather");
    assert!(body.get("stream").is_none());
    assert!(!String::from_utf8_lossy(sent.body()).contains("never-sent"));
    assert!(!String::from_utf8_lossy(sent.body()).contains(DUMMY_KEY));
}

/// Port of `rate_limit_carries_retry_after`.
#[tokio::test]
async fn ported_rate_limit_carries_retry_after() {
    let t = MockedTransport::builder()
        .respond_with(
            json_fixture_response("openai", "error_rate_limit.json", 429)
                .unwrap()
                .with_header("retry-after", "7")
                .with_header("x-request-id", "req_rl"),
        )
        .build();
    let e = provider(&t)
        .complete(req("gpt-4o"), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::RateLimited { .. }));
    assert_eq!(e.retry_after(), Some(Duration::from_secs(7)));
    assert_eq!(e.status(), Some(429));
    assert_eq!(e.request_id(), Some("req_rl"));
}

/// Port of `cancelling_mid_stream_drops_the_connection` (with `open_bodies` ->
/// `open_streams`).
#[tokio::test]
async fn ported_cancelling_mid_stream_drops_the_connection() {
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::stream(
            200,
            vec![
                StreamStep::chunk(
                    "data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
                ),
                StreamStep::Hang,
            ],
        ).with_content_type("text/event-stream"))
        .build();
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
    assert_eq!(t.open_streams(), 1);
    ctx.cancel.cancel();
    let item = s.next().await.unwrap();
    assert!(item.unwrap_err().is_cancelled());
    assert!(s.next().await.is_none());
    drop(s);
    assert_eq!(t.open_streams(), 0);
}

/// Port of `transport_error_mid_stream_becomes_network_error`.
#[tokio::test]
async fn ported_transport_error_mid_stream_becomes_network_error() {
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::stream(
            200,
            vec![
                StreamStep::chunk(
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"x\"}}]}\n\n",
                ),
                StreamStep::Error(TransportFailure::io("connection reset")),
            ],
        ))
        .build();
    let events: Vec<_> = provider(&t)
        .stream(req("gpt-4o"), &CallContext::new())
        .await
        .unwrap()
        .collect()
        .await;
    assert!(matches!(
        events.last().unwrap().as_ref().unwrap_err().kind(),
        ProviderErrorKind::Network
    ));
}

/// Port of `cancelled_or_expired_context_never_reaches_the_network`: the adapter itself
/// refuses, so the mock sees zero requests.
#[tokio::test]
async fn ported_cancelled_or_expired_context_never_reaches_the_network() {
    let t = MockedTransport::builder().build();
    let ctx = CallContext::new();
    ctx.cancel.cancel();
    assert!(
        provider(&t)
            .complete(req("gpt-4o"), &ctx)
            .await
            .unwrap_err()
            .is_cancelled()
    );
    let ctx = CallContext::new().with_timeout(Duration::ZERO);
    let e = provider(&t)
        .complete(req("gpt-4o"), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Timeout));
    t.assert_request_count(0);
}

/// Port of `streaming_text_is_invariant_under_chunking` using the byte-level chunker.
#[tokio::test]
async fn ported_streaming_text_is_invariant_under_chunking() {
    let body = provider_fixture("openai", "stream_text.sse").unwrap();
    let mut baseline = None;
    for size in [1usize, 2, 3, 7, 13, 64, usize::MAX] {
        let t = MockedTransport::builder()
            .respond_with(ResponseSpec::sse_body(&body, size))
            .build();
        let events: Vec<_> = provider(&t)
            .stream(req("gpt-4o"), &CallContext::new())
            .await
            .unwrap()
            .collect()
            .await;
        let events: Vec<_> = events.into_iter().map(Result::unwrap).collect();
        match &baseline {
            None => baseline = Some(events),
            Some(b) => assert_eq!(b, &events, "chunk size {size}"),
        }
    }
}

/// The interim script's "exhausted script" behaviour, now a structured, assertable error.
#[tokio::test]
async fn exhausted_script_is_a_structured_mock_error() {
    let t = MockedTransport::builder()
        .respond_with(json_fixture_response("openai", "chat_basic.json", 200).unwrap())
        .build();
    let p = provider(&t);
    p.complete(req("gpt-4o"), &CallContext::new())
        .await
        .unwrap();
    let e = p
        .complete(req("gpt-4o"), &CallContext::new())
        .await
        .unwrap_err();
    // The adapter classifies the transport failure; the mock keeps the structured detail.
    assert!(matches!(e.kind(), ProviderErrorKind::Network));
    let errs = t.mock_errors();
    assert_eq!(errs.len(), 1);
    assert!(errs[0].to_string().contains("exhausted"));
    let _ = TransportError::Other(String::new());
}
