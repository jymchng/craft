//! Delays, timeouts, deadlines, cancellation and streaming failures, all in virtual time.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common_support;

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use common_support::{drain, get, send};
use craft_provider::{CallContext, HttpTransport, TimeoutPhase, TransportError};
use craft_provider_testing::common::{
    ManualClock, MockError, ResponseSpec, StreamStep, TransportFailure,
};
use craft_provider_testing::transport::MockedTransport;
use futures::StreamExt;
use serde_json::json;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

fn chunk(s: &'static str) -> StreamStep {
    StreamStep::chunk(Bytes::from_static(s.as_bytes()))
}

#[tokio::test(start_paused = true)]
async fn delayed_response_waits_in_virtual_time() {
    let t = MockedTransport::builder()
        .expect_request()
        .path("/slow")
        .delayed(Duration::from_secs(30))
        .respond_with_json(200, json!({}))
        .build();
    let start = Instant::now();
    let r = send(&t, get("http://h.test/slow")).await.unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(start.elapsed(), Duration::from_secs(30));
}

#[tokio::test(start_paused = true)]
async fn request_is_recorded_on_arrival_not_after_the_delay() {
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::empty(200).delayed(Duration::from_secs(10)))
        .build();
    let t2 = t.clone();
    let h = tokio::spawn(async move { send(&t2, get("http://h.test/")).await.map(|r| r.status) });
    tokio::time::timeout(Duration::from_secs(1), t.wait_for_request_count(1))
        .await
        .unwrap();
    assert_eq!(t.request_count(), 1);
    assert!(!h.is_finished());
    assert_eq!(h.await.unwrap().unwrap(), 200);
}

#[tokio::test(start_paused = true)]
async fn received_at_follows_the_injected_clock_not_the_wall_clock() {
    let clock = Arc::new(ManualClock::new());
    let t = MockedTransport::builder()
        .clock(clock.clone())
        .permissive()
        .build();
    drop(send(&t, get("http://h.test/")).await.unwrap());
    clock.advance(Duration::from_secs(90));
    drop(send(&t, get("http://h.test/")).await.unwrap());
    let r = t.received_requests();
    assert_eq!(r[0].received_at(), Duration::ZERO);
    assert_eq!(r[1].received_at(), Duration::from_secs(90));
}

#[tokio::test(start_paused = true)]
async fn default_clock_follows_tokio_virtual_time() {
    let t = MockedTransport::builder().permissive().build();
    drop(send(&t, get("http://h.test/")).await.unwrap());
    tokio::time::advance(Duration::from_secs(5)).await;
    drop(send(&t, get("http://h.test/")).await.unwrap());
    let r = t.received_requests();
    assert_eq!(
        r[1].received_at() - r[0].received_at(),
        Duration::from_secs(5)
    );
}

#[tokio::test(start_paused = true)]
async fn response_timeout_cuts_a_slow_head() {
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::empty(200).delayed(Duration::from_secs(10)))
        .build();
    let start = Instant::now();
    let err = send(
        &t,
        get("http://h.test/").with_timeout(Duration::from_secs(2)),
    )
    .await
    .unwrap_err();
    assert_eq!(err, TransportError::Timeout(TimeoutPhase::Response));
    assert_eq!(start.elapsed(), Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn deadline_cuts_a_slow_head_and_a_stalled_body() {
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::empty(200).delayed(Duration::from_secs(10)))
        .respond_with_stream(200, vec![chunk("a"), StreamStep::Hang])
        .build();
    let ctx = CallContext::new().with_timeout(Duration::from_secs(3));
    let start = Instant::now();
    let err = t.send(get("http://h.test/"), &ctx).await.unwrap_err();
    assert_eq!(err, TransportError::Timeout(TimeoutPhase::Deadline));
    assert_eq!(start.elapsed(), Duration::from_secs(3));

    let ctx = CallContext::new().with_timeout(Duration::from_secs(4));
    let start = Instant::now();
    let resp = t.send(get("http://h.test/"), &ctx).await.unwrap();
    let items = drain(resp).await;
    assert_eq!(items.len(), 2);
    assert!(items[0].is_ok());
    assert_eq!(
        items[1],
        Err(TransportError::Timeout(TimeoutPhase::Deadline))
    );
    assert_eq!(start.elapsed(), Duration::from_secs(4));
}

#[tokio::test(start_paused = true)]
async fn cancellation_aborts_a_delayed_head_promptly() {
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::empty(200).delayed(Duration::from_secs(3600)))
        .build();
    let token = CancellationToken::new();
    let ctx = CallContext::with_cancel(token.clone());
    let start = Instant::now();
    let t2 = t.clone();
    let h = tokio::spawn(async move { t2.send(get("http://h.test/"), &ctx).await.map(|_| ()) });
    tokio::time::sleep(Duration::from_millis(25)).await;
    token.cancel();
    assert_eq!(h.await.unwrap().unwrap_err(), TransportError::Cancelled);
    assert_eq!(start.elapsed(), Duration::from_millis(25));
}

#[tokio::test(start_paused = true)]
async fn already_cancelled_or_expired_calls_fail_without_recording() {
    let t = MockedTransport::builder().permissive().build();
    let ctx = CallContext::new();
    ctx.cancel.cancel();
    assert_eq!(
        t.send(get("http://h.test/"), &ctx).await.unwrap_err(),
        TransportError::Cancelled
    );
    let ctx = CallContext::new().with_timeout(Duration::ZERO);
    assert_eq!(
        t.send(get("http://h.test/"), &ctx).await.unwrap_err(),
        TransportError::Timeout(TimeoutPhase::Deadline)
    );
    assert_eq!(t.request_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn stream_chunks_and_delays_arrive_in_scripted_order_and_time() {
    let t = MockedTransport::builder()
        .respond_with_stream(
            200,
            vec![
                chunk("one"),
                StreamStep::delay_ms(100),
                chunk("two"),
                StreamStep::delay_ms(100),
                chunk("three"),
                StreamStep::End,
            ],
        )
        .build();
    let resp = send(&t, get("http://h.test/")).await.unwrap();
    let start = Instant::now();
    let mut body = resp.body;
    let mut seen = Vec::new();
    while let Some(item) = body.next().await {
        seen.push((start.elapsed(), item.unwrap()));
    }
    assert_eq!(
        seen,
        vec![
            (Duration::ZERO, Bytes::from_static(b"one")),
            (Duration::from_millis(100), Bytes::from_static(b"two")),
            (Duration::from_millis(200), Bytes::from_static(b"three")),
        ]
    );
    t.assert_streams_completed();
    assert_eq!(t.open_streams(), 0);
}

#[tokio::test(start_paused = true)]
async fn mid_stream_error_is_delivered_after_earlier_chunks_then_stream_ends() {
    let t = MockedTransport::builder()
        .respond_with_stream(
            200,
            vec![
                chunk("partial"),
                StreamStep::Error(TransportFailure::io("connection reset by peer")),
                chunk("never"),
            ],
        )
        .build();
    let items = drain(send(&t, get("http://h.test/")).await.unwrap()).await;
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].as_ref().unwrap(), &Bytes::from_static(b"partial"));
    assert_eq!(
        items[1],
        Err(TransportError::Io("connection reset by peer".into()))
    );
    t.assert_streams_completed();
    assert_eq!(t.open_streams(), 0);
}

#[tokio::test(start_paused = true)]
async fn truncated_stream_just_ends_early() {
    // An SSE body cut in the middle of an event: a clean end of body.
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::sse_body("data: {\"a\":1}\n\ndata: {\"b\"", 5))
        .build();
    let resp = send(&t, get("http://h.test/")).await.unwrap();
    let all: Vec<u8> = drain(resp)
        .await
        .into_iter()
        .flat_map(|c| c.unwrap().to_vec())
        .collect();
    assert_eq!(&all, b"data: {\"a\":1}\n\ndata: {\"b\"");
}

#[tokio::test(start_paused = true)]
async fn stalled_stream_times_out_on_idle_timeout() {
    let t = MockedTransport::builder()
        .respond_with_stream(200, vec![chunk("a"), StreamStep::Hang])
        .build();
    let resp = send(
        &t,
        get("http://h.test/").with_idle_timeout(Duration::from_secs(5)),
    )
    .await
    .unwrap();
    let start = Instant::now();
    let items = drain(resp).await;
    assert_eq!(items.len(), 2);
    assert_eq!(items[1], Err(TransportError::Timeout(TimeoutPhase::Idle)));
    assert_eq!(start.elapsed(), Duration::from_secs(5));
}

#[tokio::test(start_paused = true)]
async fn long_scripted_gap_beyond_idle_timeout_is_an_idle_timeout() {
    let t = MockedTransport::builder()
        .respond_with_stream(
            200,
            vec![chunk("a"), StreamStep::delay_ms(2000), chunk("b")],
        )
        .build();
    let resp = send(
        &t,
        get("http://h.test/").with_idle_timeout(Duration::from_millis(1500)),
    )
    .await
    .unwrap();
    let items = drain(resp).await;
    assert!(items[0].is_ok());
    assert_eq!(items[1], Err(TransportError::Timeout(TimeoutPhase::Idle)));
    assert_eq!(items.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_stalled_stream_aborts_it_promptly_and_releases_the_connection() {
    let t = MockedTransport::builder()
        .respond_with_stream(200, vec![chunk("a"), StreamStep::Hang])
        .build();
    let token = CancellationToken::new();
    let ctx = CallContext::with_cancel(token.clone());
    let resp = t.send(get("http://h.test/"), &ctx).await.unwrap();
    assert_eq!(t.open_streams(), 1);
    let mut body = resp.body;
    assert!(body.next().await.unwrap().is_ok());
    let start = Instant::now();
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        token.cancel();
    });
    assert_eq!(
        body.next().await.unwrap().unwrap_err(),
        TransportError::Cancelled
    );
    assert_eq!(start.elapsed(), Duration::from_millis(40));
    assert!(body.next().await.is_none());
    canceller.await.unwrap();
    // Cancellation counts as the stream having terminated, not as an interruption.
    drop(body);
    assert_eq!(t.open_streams(), 0);
    t.assert_streams_completed();
}

#[tokio::test(start_paused = true)]
async fn dropping_a_body_early_releases_the_stream_and_is_reported() {
    let t = MockedTransport::builder()
        .respond_with_stream(200, vec![chunk("a"), chunk("b"), chunk("c")])
        .build();
    let resp = send(&t, get("http://h.test/")).await.unwrap();
    assert_eq!(t.open_streams(), 1);
    let mut body = resp.body;
    let _ = body.next().await;
    drop(body);
    assert_eq!(t.open_streams(), 0);
    assert_eq!(t.engine().interrupted_streams(), [0]);
    let err = t.verify_streams_completed().unwrap_err();
    assert!(matches!(
        err,
        MockError::StreamTerminatedUnexpectedly {
            request_sequence: 0
        }
    ));
    assert!(err.to_string().contains("terminated unexpectedly"));
}

#[tokio::test(start_paused = true)]
async fn failure_with_delay_waits_then_fails() {
    let t = MockedTransport::builder()
        .respond_with(
            ResponseSpec::error(TransportFailure::ConnectionRefused)
                .delayed(Duration::from_millis(300)),
        )
        .build();
    let start = Instant::now();
    let err = send(&t, get("http://h.test/")).await.unwrap_err();
    assert!(matches!(err, TransportError::Connect(_)));
    assert_eq!(start.elapsed(), Duration::from_millis(300));
}

#[tokio::test(start_paused = true)]
async fn slow_response_does_not_change_response_assignment() {
    // Request 0 gets a slow response, request 1 a fast one; assignment follows arrival.
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::text(200, "first").delayed(Duration::from_secs(5)))
        .respond_with(ResponseSpec::text(200, "second"))
        .build();
    let (t1, t2) = (t.clone(), t.clone());
    let h1 = tokio::spawn(async move {
        let r = send(&t1, get("http://h.test/")).await.unwrap();
        (Instant::now(), r.collect_body(100).await.unwrap())
    });
    // Let h1 arrive first.
    tokio::task::yield_now().await;
    let h2 = tokio::spawn(async move {
        let r = send(&t2, get("http://h.test/")).await.unwrap();
        (Instant::now(), r.collect_body(100).await.unwrap())
    });
    let (at1, b1) = h1.await.unwrap();
    let (at2, b2) = h2.await.unwrap();
    assert_eq!(&b1[..], b"first");
    assert_eq!(&b2[..], b"second");
    assert!(at2 < at1, "the fast response completes first");
}
