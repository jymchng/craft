//! Streaming: scripts, derived streams, tool-call streaming, delays, mid-stream
//! failures, cancellation and recording.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use craft_domain::names::ModelId;
use craft_provider::{
    CallContext, ChatRequest, FinishReason, Message, Provider, ProviderErrorKind,
    StreamAccumulator, StreamEvent,
};
use craft_provider_testing::provider::{
    MockError, MockResponse, MockStreamChunk, MockToolCall, MockedProvider, StreamStatus,
};
use futures::StreamExt;
use serde_json::json;

fn req() -> ChatRequest {
    ChatRequest::new(
        ModelId::new("mock-model").unwrap(),
        vec![Message::user("hi")],
    )
}

async fn events(p: &MockedProvider) -> Vec<Result<StreamEvent, craft_provider::ProviderError>> {
    let mut s = p.stream(req(), &CallContext::new()).await.unwrap();
    let mut out = Vec::new();
    while let Some(i) = s.next().await {
        out.push(i);
    }
    out
}

#[tokio::test]
async fn scripted_text_chunks_get_start_and_finish() {
    let mock = MockedProvider::builder()
        .stream_chunks([
            MockStreamChunk::text("Hello"),
            MockStreamChunk::text(", "),
            MockStreamChunk::text("world!"),
        ])
        .build()
        .unwrap();
    let evs: Vec<_> = events(&mock)
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect();
    assert!(matches!(evs[0], StreamEvent::Start { .. }));
    assert_eq!(
        evs[1..4],
        [
            StreamEvent::TextDelta {
                text: "Hello".into()
            },
            StreamEvent::TextDelta { text: ", ".into() },
            StreamEvent::TextDelta {
                text: "world!".into()
            },
        ]
    );
    assert!(matches!(
        evs[4],
        StreamEvent::Finish {
            reason: FinishReason::Stop,
            ..
        }
    ));
    assert_eq!(evs.len(), 5);

    // complete() of a script accumulates it.
    let r = mock.complete(req(), &CallContext::new()).await.unwrap();
    assert_eq!(r.text(), "Hello, world!");
}

#[tokio::test]
async fn script_is_emitted_in_the_given_order_verbatim() {
    // Unusual ordering: usage before text; explicit start and finish are respected.
    let mock = MockedProvider::builder()
        .stream_chunks([
            MockStreamChunk::start("resp-x", "served-model"),
            MockStreamChunk::usage_tokens(7, 1),
            MockStreamChunk::text("late text"),
            MockStreamChunk::finish_with_raw(FinishReason::Length, "max_tokens"),
        ])
        .build()
        .unwrap();
    let evs: Vec<_> = events(&mock)
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect();
    assert_eq!(evs.len(), 4, "no automatic events added: {evs:?}");
    assert!(
        matches!(&evs[0], StreamEvent::Start { id: Some(i), model: Some(m), .. } if i == "resp-x" && m == "served-model")
    );
    assert!(matches!(evs[1], StreamEvent::Usage(_)));
    assert!(matches!(evs[2], StreamEvent::TextDelta { .. }));
    let r = mock.complete(req(), &CallContext::new()).await.unwrap();
    assert_eq!(r.finish_reason, FinishReason::Length);
    assert_eq!(r.raw_finish_reason.as_deref(), Some("max_tokens"));
    assert_eq!(r.usage.unwrap().input_tokens, 7);
}

#[tokio::test]
async fn empty_streams() {
    // No chunks: a well-formed empty completion.
    let mock = MockedProvider::builder().stream_chunks([]).build().unwrap();
    let evs: Vec<_> = events(&mock)
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect();
    assert!(matches!(evs[0], StreamEvent::Start { .. }));
    assert!(matches!(evs[1], StreamEvent::Finish { .. }));
    assert_eq!(evs.len(), 2);
    let r = mock.complete(req(), &CallContext::new()).await.unwrap();
    assert!(r.content.is_empty());

    // truncate() alone: no events at all (a connection that closed immediately).
    let silent = MockedProvider::builder()
        .stream_chunks([MockStreamChunk::truncate()])
        .build()
        .unwrap();
    assert!(events(&silent).await.is_empty());
    let e = silent
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::StreamInterrupted);
}

#[tokio::test]
async fn derived_stream_from_completion_with_chunk_size() {
    let mock = MockedProvider::builder()
        .respond_with(MockResponse::text("Hello, world!").chunk_size(5))
        .build()
        .unwrap();
    let evs: Vec<_> = events(&mock)
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect();
    let deltas: Vec<_> = evs
        .iter()
        .filter_map(|e| match e {
            StreamEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, ["Hello", ", wor", "ld!"]);
    // Start first, usage then finish last.
    assert!(matches!(
        evs.first(),
        Some(StreamEvent::Start { id: Some(_), .. })
    ));
    assert!(matches!(evs[evs.len() - 2], StreamEvent::Usage(_)));
    assert!(matches!(evs.last(), Some(StreamEvent::Finish { .. })));
}

#[tokio::test]
async fn tool_call_streaming_assembles_partial_arguments() {
    let mock = MockedProvider::builder()
        .stream_chunks([
            MockStreamChunk::text("Checking. "),
            MockStreamChunk::tool_call_start(0, "call-1", "get_weather"),
            MockStreamChunk::tool_call_delta(0, "{\"ci"),
            MockStreamChunk::tool_call_delta(0, "ty\": \"Sing"),
            MockStreamChunk::tool_call_delta(0, "apore\"}"),
            MockStreamChunk::tool_call(1, "call-2", "list_dir", "{}"),
        ])
        .build()
        .unwrap();
    let r = mock
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap();
    assert_eq!(r.text(), "Checking. ");
    assert_eq!(
        r.tool_calls(),
        vec![
            ("call-1", "get_weather", &json!({"city": "Singapore"})),
            ("call-2", "list_dir", &json!({})),
        ]
    );
    assert_eq!(
        r.finish_reason,
        FinishReason::ToolCalls,
        "derived from tool deltas"
    );
}

#[tokio::test]
async fn derived_tool_call_streaming_splits_arguments() {
    let mock = MockedProvider::builder()
        .respond_with(
            MockResponse::tool_calls([MockToolCall::new("call-1", "get_weather")
                .arguments(json!({"city": "Singapore", "unit": "c"}))])
            .chunk_size(4),
        )
        .build()
        .unwrap();
    let evs: Vec<_> = events(&mock)
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect();
    let arg_pieces = evs
        .iter()
        .filter(|e| matches!(e, StreamEvent::ToolCallDelta { arguments_delta, .. } if !arguments_delta.is_empty()))
        .count();
    assert!(
        arg_pieces > 3,
        "arguments should arrive in several partial pieces"
    );
    let mut acc = StreamAccumulator::new();
    for e in evs {
        acc.push(e).unwrap();
    }
    let r = acc.finish().unwrap();
    assert_eq!(
        r.tool_calls()[0].2,
        &json!({"city": "Singapore", "unit": "c"})
    );
}

#[tokio::test]
async fn invalid_streamed_arguments_fail_at_accumulation() {
    let mock = MockedProvider::builder()
        .stream_chunks([MockStreamChunk::tool_call(0, "c", "t", "{\"unterminated")])
        .build()
        .unwrap();
    let e = mock
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::ResponseParse);
}

#[tokio::test]
async fn usage_events_in_streams() {
    let mock = MockedProvider::builder()
        .stream_chunks([
            MockStreamChunk::text("x"),
            MockStreamChunk::usage_tokens(3, 1),
            MockStreamChunk::usage_tokens(3, 2),
        ])
        .build()
        .unwrap();
    let r = mock
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap();
    assert_eq!(r.usage.unwrap().output_tokens, 2, "last snapshot wins");
}

#[tokio::test(start_paused = true)]
async fn delayed_chunks_use_virtual_time() {
    let mock = MockedProvider::builder()
        .stream_chunks([
            MockStreamChunk::text("a"),
            MockStreamChunk::delay(Duration::from_secs(10)),
            MockStreamChunk::text("b"),
            MockStreamChunk::delay(Duration::from_secs(20)),
            MockStreamChunk::text("c"),
        ])
        .build()
        .unwrap();
    let start = tokio::time::Instant::now();
    let r = mock
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap();
    assert_eq!(r.text(), "abc");
    assert_eq!(
        start.elapsed(),
        Duration::from_secs(30),
        "virtual time advanced exactly"
    );
}

#[tokio::test(start_paused = true)]
async fn derived_stream_chunk_delay_and_latency() {
    let mock = MockedProvider::builder()
        .respond_with(
            MockResponse::text("abcd")
                .chunk_size(1)
                .chunk_delay(Duration::from_secs(1))
                .latency(Duration::from_secs(5)),
        )
        .build()
        .unwrap();
    let start = tokio::time::Instant::now();
    let mut s = mock.stream(req(), &CallContext::new()).await.unwrap();
    // First event (Start) only after the latency.
    assert!(matches!(
        s.next().await,
        Some(Ok(StreamEvent::Start { .. }))
    ));
    assert_eq!(start.elapsed(), Duration::from_secs(5));
    let r = s.collect_response().await;
    // Start was already consumed, so the accumulator sees no start; still finishes.
    assert_eq!(r.unwrap().text(), "abcd");
    assert_eq!(start.elapsed(), Duration::from_secs(9));
}

#[tokio::test]
async fn mid_stream_failure_is_an_err_item_then_the_stream_ends() {
    let mock = MockedProvider::builder()
        .stream_chunks([
            MockStreamChunk::text("partial"),
            MockStreamChunk::error(MockError::StreamInterrupted),
            MockStreamChunk::text("never delivered"),
        ])
        .build()
        .unwrap();
    let items = events(&mock).await;
    assert_eq!(items.len(), 3, "start, one delta, error: {items:?}");
    let err = items[2].as_ref().unwrap_err();
    assert_eq!(err.kind(), &ProviderErrorKind::StreamInterrupted);
    assert!(err.is_retryable());

    let inv = mock.last_invocation().unwrap();
    let rec = inv.stream_record().unwrap();
    assert!(
        matches!(&rec.status, StreamStatus::Failed(e) if e.kind() == &ProviderErrorKind::StreamInterrupted)
    );
    assert_eq!(rec.events.len(), 3);
    assert!(matches!(rec.events[2], StreamEvent::Error(_)));
    assert!(inv.error().is_some());

    // complete() of the same script fails with the same kind.
    let e = mock.complete(req(), &CallContext::new()).await.unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::StreamInterrupted);
}

#[tokio::test]
async fn error_as_first_chunk_fails_before_any_event() {
    let mock = MockedProvider::builder()
        .stream_chunks([MockStreamChunk::error(MockError::Server { status: 503 })])
        .build()
        .unwrap();
    let items = events(&mock).await;
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].as_ref().unwrap_err().kind(),
        &ProviderErrorKind::Server { status: 503 }
    );
}

#[tokio::test]
async fn truncated_stream_is_recorded_and_interrupts_accumulation() {
    let mock = MockedProvider::builder()
        .stream_chunks([MockStreamChunk::text("cut"), MockStreamChunk::truncate()])
        .build()
        .unwrap();
    let items = events(&mock).await;
    assert_eq!(items.len(), 2, "start + text, no finish");
    let rec = mock.last_invocation().unwrap();
    assert_eq!(rec.stream_record().unwrap().status, StreamStatus::Truncated);
    let e = mock
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::StreamInterrupted);
}

#[tokio::test]
async fn stream_failure_before_the_response_is_an_err_from_stream() {
    let mock = MockedProvider::builder()
        .fail_with(MockError::RateLimited { retry_after: None })
        .build()
        .unwrap();
    let e = mock.stream(req(), &CallContext::new()).await.unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::RateLimited { .. }));
}

// --- cancellation -----------------------------------------------------------------------------

fn slow_script() -> MockedProvider {
    MockedProvider::builder()
        .stream_chunks([
            MockStreamChunk::text("first"),
            MockStreamChunk::delay(Duration::from_secs(3600)),
            MockStreamChunk::text("never"),
        ])
        .build()
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn dropping_a_stream_cancels_and_records_cancelled() {
    let mock = slow_script();
    let mut s = mock.stream(req(), &CallContext::new()).await.unwrap();
    assert!(matches!(
        s.next().await,
        Some(Ok(StreamEvent::Start { .. }))
    ));
    assert!(matches!(
        s.next().await,
        Some(Ok(StreamEvent::TextDelta { .. }))
    ));
    assert_eq!(
        mock.last_invocation()
            .unwrap()
            .stream_record()
            .unwrap()
            .status,
        StreamStatus::InProgress
    );
    drop(s);
    let rec = mock.last_invocation().unwrap();
    assert_eq!(rec.stream_record().unwrap().status, StreamStatus::Cancelled);
    assert_eq!(rec.stream_record().unwrap().events.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn cancel_method_interrupts_a_pending_delay_promptly() {
    let mock = slow_script();
    let mut s = mock.stream(req(), &CallContext::new()).await.unwrap();
    s.next().await; // start
    s.next().await; // "first"
    let start = tokio::time::Instant::now();
    let token = s.cancel_token().clone();
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        token.cancel();
    });
    // Without cancellation this would wait an hour of virtual time.
    let next = s.next().await;
    assert!(
        matches!(next, Some(Err(ref e)) if e.is_cancelled()),
        "{next:?}"
    );
    assert!(s.next().await.is_none(), "cancellation is reported once");
    assert!(start.elapsed() < Duration::from_secs(60));
    canceller.await.unwrap();
    assert_eq!(
        mock.last_invocation()
            .unwrap()
            .stream_record()
            .unwrap()
            .status,
        StreamStatus::Cancelled,
        "recorded without waiting for the stream to be dropped"
    );
}

#[tokio::test(start_paused = true)]
async fn call_context_cancellation_stops_the_stream() {
    let mock = slow_script();
    let ctx = CallContext::new();
    let mut s = mock.stream(req(), &ctx).await.unwrap();
    s.next().await;
    s.next().await;
    let token = ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        token.cancel();
    });
    let next = s.next().await;
    assert!(matches!(next, Some(Err(ref e)) if e.is_cancelled()));
    assert_eq!(
        mock.last_invocation()
            .unwrap()
            .stream_record()
            .unwrap()
            .status,
        StreamStatus::Cancelled
    );
}

#[tokio::test(start_paused = true)]
async fn dropping_a_stream_does_not_cancel_the_callers_context() {
    let mock = slow_script();
    let ctx = CallContext::new();
    let s = mock.stream(req(), &ctx).await.unwrap();
    drop(s);
    assert!(!ctx.cancel.is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn deadline_during_a_delay_is_a_timeout_item() {
    let mock = slow_script();
    let ctx = CallContext::new().with_timeout(Duration::from_secs(10));
    let mut s = mock.stream(req(), &ctx).await.unwrap();
    s.next().await;
    s.next().await;
    let item = s.next().await.unwrap();
    assert_eq!(item.unwrap_err().kind(), &ProviderErrorKind::Timeout);
}

#[tokio::test]
async fn finished_stream_stays_finished_after_drop() {
    let mock = MockedProvider::builder()
        .respond_with_text("done")
        .build()
        .unwrap();
    let s = mock.stream(req(), &CallContext::new()).await.unwrap();
    let r = s.collect_response().await.unwrap();
    assert_eq!(r.text(), "done");
    let status = mock
        .last_invocation()
        .unwrap()
        .stream_record()
        .unwrap()
        .status
        .clone();
    assert_eq!(status, StreamStatus::Finished);
}
