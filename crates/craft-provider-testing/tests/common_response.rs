//! Response specs, SSE framing, failures and the step player (virtual time).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use bytes::Bytes;
use craft_provider::{TimeoutPhase, TransportError};
use craft_provider_testing::common::{
    PlayContext, Played, ResponseBody, ResponseKind, ResponseSpec, SseEvent, StepPlayer,
    StreamStep, TransportFailure, wait_for_head,
};
use serde_json::json;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

#[test]
fn constructors_set_status_headers_and_body() {
    let j = ResponseSpec::json(201, json!({"a": 1}));
    assert_eq!(j.status(), Some(201));
    assert_eq!(
        j.headers().unwrap().get("content-type"),
        Some("application/json")
    );
    assert_eq!(
        j.body(),
        Some(&ResponseBody::Bytes(Bytes::from_static(b"{\"a\":1}")))
    );

    let t = ResponseSpec::text(200, "hi");
    assert_eq!(
        t.headers().unwrap().get("content-type"),
        Some("text/plain; charset=utf-8")
    );

    let r = ResponseSpec::raw(200, &b"\x00\x01"[..]);
    assert!(r.headers().unwrap().get("content-type").is_none());
    let r = r
        .with_content_type("application/octet-stream")
        .with_header("X-Id", "7");
    assert_eq!(r.headers().unwrap().get("x-id"), Some("7"));

    let e = ResponseSpec::empty(204).with_status(205);
    assert_eq!(e.status(), Some(205));
    assert_eq!(e.body(), Some(&ResponseBody::Empty));

    let f = ResponseSpec::error(TransportFailure::ConnectionRefused);
    assert_eq!(f.status(), None);
    assert!(f.failure().is_some() && f.headers().is_none() && f.body().is_none());
    // Header setters are no-ops on failures instead of panicking.
    assert!(matches!(
        f.with_header("a", "b").with_status(200).kind(),
        ResponseKind::Fail(_)
    ));
}

#[test]
fn delay_is_data_not_behaviour() {
    let s = ResponseSpec::empty(200).delayed(Duration::from_secs(9));
    assert_eq!(s.delay(), Duration::from_secs(9));
}

#[test]
fn sse_framing_is_exact() {
    assert_eq!(SseEvent::data("x").render(), "data: x\n\n");
    assert_eq!(SseEvent::data("a\nb").render(), "data: a\ndata: b\n\n");
    assert_eq!(
        SseEvent::data("x").event("e").id("1").retry(5).render(),
        "event: e\nid: 1\nretry: 5\ndata: x\n\n"
    );
    // Field injection through line breaks is neutralised.
    assert_eq!(
        SseEvent::data("x").event("a\nevent: evil").render(),
        "event: a event: evil\ndata: x\n\n"
    );
    assert_eq!(SseEvent::done().render(), "data: [DONE]\n\n");
    assert_eq!(
        SseEvent::from(json!({"k": [1]})).render(),
        "data: {\"k\":[1]}\n\n"
    );
}

#[test]
fn sse_response_is_one_chunk_per_event_with_event_stream_content_type() {
    let s = ResponseSpec::sse([SseEvent::data("a"), SseEvent::data("b"), SseEvent::done()]);
    assert_eq!(s.status(), Some(200));
    assert_eq!(
        s.headers().unwrap().get("content-type"),
        Some("text/event-stream")
    );
    let Some(ResponseBody::Stream(steps)) = s.body() else {
        panic!("expected stream");
    };
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[0], StreamStep::chunk("data: a\n\n"));
}

#[test]
fn chunked_splits_and_clamps() {
    let steps = StreamStep::chunked(b"abcdefg", 3);
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[2], StreamStep::chunk("g"));
    assert_eq!(
        StreamStep::chunked(b"ab", 0).len(),
        2,
        "size 0 is clamped to 1"
    );
    assert!(StreamStep::chunked(b"", 4).is_empty());
}

#[test]
fn failures_map_to_transport_errors() {
    assert!(matches!(
        TransportFailure::ConnectionRefused.to_transport_error(),
        TransportError::Connect(_)
    ));
    assert_eq!(
        TransportFailure::timeout().to_transport_error(),
        TransportError::Timeout(TimeoutPhase::Response)
    );
    assert_eq!(
        TransportFailure::idle_timeout().to_transport_error(),
        TransportError::Timeout(TimeoutPhase::Idle)
    );
    assert_eq!(
        TransportFailure::io("reset").to_transport_error(),
        TransportError::Io("reset".into())
    );
    assert_eq!(
        TransportError::from(TransportFailure::Tls("bad cert".into())),
        TransportError::Tls("bad cert".into())
    );
    assert_eq!(
        TransportFailure::Cancelled.to_transport_error(),
        TransportError::Cancelled
    );
}

fn ctx() -> PlayContext {
    PlayContext::new(CancellationToken::new())
}

#[tokio::test(start_paused = true)]
async fn player_delivers_chunks_and_delays_in_virtual_time() {
    let start = Instant::now();
    let mut p = StepPlayer::new(vec![
        StreamStep::chunk("a"),
        StreamStep::delay_ms(100),
        StreamStep::delay_ms(150),
        StreamStep::chunk("b"),
        StreamStep::End,
        StreamStep::chunk("ignored"),
    ]);
    let c = ctx();
    assert_eq!(p.next(&c).await, Played::Chunk(Bytes::from_static(b"a")));
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert_eq!(p.next(&c).await, Played::Chunk(Bytes::from_static(b"b")));
    assert_eq!(start.elapsed(), Duration::from_millis(250));
    assert_eq!(p.next(&c).await, Played::End);
    assert!(p.is_finished());
    assert_eq!(
        p.next(&c).await,
        Played::End,
        "finished players stay finished"
    );
}

#[tokio::test(start_paused = true)]
async fn player_error_step_ends_the_stream() {
    let mut p = StepPlayer::new(vec![
        StreamStep::chunk("a"),
        StreamStep::Error(TransportFailure::io("boom")),
        StreamStep::chunk("never"),
    ]);
    let c = ctx();
    assert!(matches!(p.next(&c).await, Played::Chunk(_)));
    assert_eq!(
        p.next(&c).await,
        Played::Failed(TransportFailure::io("boom"))
    );
    assert_eq!(p.next(&c).await, Played::End);
}

#[tokio::test(start_paused = true)]
async fn running_out_of_steps_is_a_clean_end() {
    let mut p = StepPlayer::new(vec![StreamStep::chunk("a")]);
    let c = ctx();
    assert!(matches!(p.next(&c).await, Played::Chunk(_)));
    assert_eq!(p.next(&c).await, Played::End);
}

#[tokio::test(start_paused = true)]
async fn idle_timeout_measures_total_silence_and_delay_equal_to_limit_times_out() {
    let mut c = ctx();
    c.idle_timeout = Some(Duration::from_millis(200));
    // 100 + 100 of silence == limit: counts as a timeout.
    let mut p = StepPlayer::new(vec![
        StreamStep::delay_ms(100),
        StreamStep::delay_ms(100),
        StreamStep::chunk("late"),
    ]);
    let start = Instant::now();
    assert_eq!(
        p.next(&c).await,
        Played::Failed(TransportFailure::Timeout(TimeoutPhase::Idle))
    );
    assert_eq!(start.elapsed(), Duration::from_millis(200));
    // Just under the limit passes.
    let mut p = StepPlayer::new(vec![StreamStep::delay_ms(199), StreamStep::chunk("ok")]);
    assert!(matches!(p.next(&c).await, Played::Chunk(_)));
}

#[tokio::test(start_paused = true)]
async fn hang_times_out_on_idle_deadline_or_cancel() {
    // idle
    let mut c = ctx();
    c.idle_timeout = Some(Duration::from_secs(5));
    let mut p = StepPlayer::new(vec![StreamStep::Hang]);
    assert_eq!(
        p.next(&c).await,
        Played::Failed(TransportFailure::Timeout(TimeoutPhase::Idle))
    );
    // deadline
    let mut c = ctx();
    c.deadline = Some(Instant::now() + Duration::from_secs(2));
    let mut p = StepPlayer::new(vec![StreamStep::Hang]);
    assert_eq!(
        p.next(&c).await,
        Played::Failed(TransportFailure::Timeout(TimeoutPhase::Deadline))
    );
    // cancel
    let token = CancellationToken::new();
    let c = PlayContext::new(token.clone());
    let mut p = StepPlayer::new(vec![StreamStep::Hang]);
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(10)).await;
        token.cancel();
    });
    assert_eq!(
        p.next(&c).await,
        Played::Failed(TransportFailure::Cancelled)
    );
    canceller.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn cancel_wins_over_everything_and_applies_without_delays() {
    let token = CancellationToken::new();
    token.cancel();
    let c = PlayContext::new(token);
    let mut p = StepPlayer::new(vec![StreamStep::chunk("x")]);
    assert_eq!(
        p.next(&c).await,
        Played::Failed(TransportFailure::Cancelled)
    );
}

#[tokio::test(start_paused = true)]
async fn head_wait_respects_response_timeout_deadline_and_cancel() {
    let start = Instant::now();
    let mut c = ctx();
    wait_for_head(Duration::from_secs(1), &c).await.unwrap();
    assert_eq!(start.elapsed(), Duration::from_secs(1));

    c.response_timeout = Some(Duration::from_secs(3));
    assert_eq!(
        wait_for_head(Duration::from_secs(10), &c).await,
        Err(TransportFailure::Timeout(TimeoutPhase::Response))
    );
    assert!(wait_for_head(Duration::from_secs(2), &c).await.is_ok());

    c.deadline = Some(Instant::now() + Duration::from_millis(500));
    assert_eq!(
        wait_for_head(Duration::from_secs(2), &c).await,
        Err(TransportFailure::Timeout(TimeoutPhase::Deadline))
    );
    // A deadline already in the past fails even with zero delay.
    assert_eq!(
        wait_for_head(Duration::ZERO, &c).await,
        Err(TransportFailure::Timeout(TimeoutPhase::Deadline))
    );
}
