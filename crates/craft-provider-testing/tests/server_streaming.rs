//! Streaming and SSE behaviour of `MockedProviderServer` (PRD 03 §6.5), observed both on
//! the raw wire and through the production `ReqwestTransport`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod server_support;

use std::time::{Duration, Instant};

use bytes::Bytes;
use craft_provider::{CallContext, HttpRequest, HttpResponse, HttpTransport, TransportError};
use craft_provider_testing::common::{ResponseSpec, SseEvent, StreamStep, TransportFailure};
use craft_provider_testing::server::{ExchangeOutcome, MockedProviderServer};
use futures::StreamExt;
use serde_json::json;
use server_support::{eventually, get_request, raw_exchange, transport, within};
use url::Url;

async fn server_with(spec: ResponseSpec) -> MockedProviderServer {
    MockedProviderServer::builder()
        .route("GET", "/s")
        .any_times()
        .respond_with(spec)
        .build()
        .await
        .unwrap()
}

async fn open(
    server: &MockedProviderServer,
    ctx: &CallContext,
) -> Result<HttpResponse, TransportError> {
    let url = Url::parse(&server.url("/s")).unwrap();
    transport().send(HttpRequest::get(url), ctx).await
}

async fn next_chunk(r: &mut HttpResponse) -> Option<Result<Bytes, TransportError>> {
    within(r.body.next()).await
}

#[tokio::test]
async fn sse_framing_is_byte_exact() {
    let server = server_with(ResponseSpec::sse([
        SseEvent::data("line one\nline two").event("note"),
        SseEvent::json(&json!({"k": 1})),
        SseEvent::done(),
    ]))
    .await;
    let raw = raw_exchange(server.local_addr(), &get_request("/s")).await;
    assert_eq!(raw.status(), 200);
    assert_eq!(
        raw.header("content-type").as_deref(),
        Some("text/event-stream")
    );
    assert_eq!(raw.header("cache-control").as_deref(), Some("no-cache"));
    assert_eq!(raw.header("transfer-encoding").as_deref(), Some("chunked"));
    assert_eq!(
        raw.body_text(),
        "event: note\ndata: line one\ndata: line two\n\ndata: {\"k\":1}\n\ndata: [DONE]\n\n"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn explicit_cache_control_is_not_overridden_and_json_gets_none() {
    let server = MockedProviderServer::builder()
        .route("GET", "/custom")
        .respond_with(ResponseSpec::sse(["x"]).with_header("cache-control", "no-store"))
        .route("GET", "/json")
        .respond_with_json(200, json!({}))
        .build()
        .await
        .unwrap();
    let a = raw_exchange(server.local_addr(), &get_request("/custom")).await;
    assert_eq!(a.header("cache-control").as_deref(), Some("no-store"));
    let b = raw_exchange(server.local_addr(), &get_request("/json")).await;
    assert!(b.header("cache-control").is_none());
    server.shutdown().await;
}

#[tokio::test]
async fn delivery_is_incremental_the_first_event_arrives_before_the_stream_ends() {
    // The script never ends (it hangs after the first event), so observing the event proves
    // the server does not buffer the body until the end.
    let server = server_with(ResponseSpec::stream(
        200,
        vec![StreamStep::chunk("data: first\n\n"), StreamStep::Hang],
    ))
    .await;
    let mut resp = within(open(&server, &CallContext::new())).await.unwrap();
    let first = next_chunk(&mut resp).await.unwrap().unwrap();
    assert_eq!(first, "data: first\n\n");
    // The exchange is demonstrably still running on the server.
    assert_eq!(
        server.exchange(0).unwrap().outcome,
        ExchangeOutcome::Pending
    );
    assert_eq!(server.open_streams(), 1);
    drop(resp);
    server.shutdown().await;
}

#[tokio::test]
async fn an_event_can_be_split_across_tcp_writes() {
    let server = server_with(ResponseSpec::stream(
        200,
        vec![StreamStep::chunk("data: he"), StreamStep::Hang],
    ))
    .await;
    let mut resp = within(open(&server, &CallContext::new())).await.unwrap();
    // Half an event reached the client while the rest is still withheld.
    assert_eq!(next_chunk(&mut resp).await.unwrap().unwrap(), "data: he");
    drop(resp);
    server.shutdown().await;
}

#[tokio::test]
async fn every_scripted_chunk_is_its_own_body_chunk() {
    let steps: Vec<StreamStep> = (0..5)
        .flat_map(|i| [StreamStep::chunk(format!("c{i};")), StreamStep::delay_ms(5)])
        .collect();
    let server = server_with(ResponseSpec::stream(200, steps)).await;
    let mut resp = within(open(&server, &CallContext::new())).await.unwrap();
    let mut chunks = Vec::new();
    while let Some(c) = next_chunk(&mut resp).await {
        chunks.push(String::from_utf8(c.unwrap().to_vec()).unwrap());
    }
    assert_eq!(chunks.concat(), "c0;c1;c2;c3;c4;");
    assert!(
        chunks.len() >= 3,
        "chunks arrive separately, got {chunks:?}"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn delays_between_events_are_honoured() {
    let server = server_with(ResponseSpec::stream(
        200,
        vec![
            StreamStep::chunk("a"),
            StreamStep::Delay(Duration::from_millis(200)),
            StreamStep::chunk("b"),
        ],
    ))
    .await;
    // Lower bound measured from before the request: robust against a slow reader.
    let started = Instant::now();
    let mut resp = within(open(&server, &CallContext::new())).await.unwrap();
    assert_eq!(next_chunk(&mut resp).await.unwrap().unwrap(), "a");
    assert_eq!(next_chunk(&mut resp).await.unwrap().unwrap(), "b");
    assert!(
        started.elapsed() >= Duration::from_millis(200),
        "the scripted delay lies between the two chunks"
    );
    assert!(next_chunk(&mut resp).await.is_none());
    server.shutdown().await;
}

#[tokio::test]
async fn an_empty_stream_is_a_valid_empty_body() {
    let server =
        server_with(ResponseSpec::stream(200, vec![]).with_content_type("text/event-stream")).await;
    let mut resp = within(open(&server, &CallContext::new())).await.unwrap();
    assert_eq!(resp.status, 200);
    assert!(next_chunk(&mut resp).await.is_none());
    assert_eq!(
        within(server.wait_until_finished(0)).await.outcome,
        ExchangeOutcome::Completed
    );
    server.shutdown().await;
}

#[tokio::test]
async fn mid_stream_abort_is_a_transport_error_not_a_clean_end() {
    let server = server_with(ResponseSpec::stream(
        200,
        vec![
            StreamStep::chunk("data: one\n\n"),
            StreamStep::Error(TransportFailure::io("scripted abort")),
            StreamStep::chunk("data: never\n\n"),
        ],
    ))
    .await;
    let mut resp = within(open(&server, &CallContext::new())).await.unwrap();
    let mut got = String::new();
    let err = loop {
        match next_chunk(&mut resp).await {
            Some(Ok(b)) => got.push_str(&String::from_utf8_lossy(&b)),
            Some(Err(e)) => break e,
            None => panic!("a clean EOF would hide the failure; got {got:?}"),
        }
    };
    assert_eq!(got, "data: one\n\n");
    assert!(
        matches!(err, TransportError::Io(_) | TransportError::Other(_)),
        "{err:?}"
    );
    assert_eq!(
        within(server.wait_until_finished(0)).await.outcome,
        ExchangeOutcome::ScriptedAbort
    );
    server.shutdown().await;
}

#[tokio::test]
async fn truncation_is_a_clean_close_without_the_terminal_marker() {
    let server = server_with(ResponseSpec::sse(["partial"])).await;
    let mut resp = within(open(&server, &CallContext::new())).await.unwrap();
    let mut got = String::new();
    while let Some(c) = next_chunk(&mut resp).await {
        got.push_str(&String::from_utf8_lossy(&c.unwrap()));
    }
    assert_eq!(
        got, "data: partial\n\n",
        "no [DONE]: the client sees plain truncation"
    );
    assert_eq!(
        within(server.wait_until_finished(0)).await.outcome,
        ExchangeOutcome::Completed
    );
    server.shutdown().await;
}

#[tokio::test]
async fn failure_before_the_head_aborts_the_connection() {
    let server = server_with(ResponseSpec::error(TransportFailure::ConnectionRefused)).await;
    let err = within(open(&server, &CallContext::new()))
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            TransportError::Io(_) | TransportError::Connect(_) | TransportError::Other(_)
        ),
        "{err:?}"
    );
    let e = within(server.wait_until_finished(0)).await;
    assert_eq!(
        (e.outcome, e.status),
        (ExchangeOutcome::ScriptedAbort, None)
    );
    server.shutdown().await;
}

#[tokio::test]
async fn client_disconnect_is_detected_and_the_server_side_stops() {
    let server = server_with(ResponseSpec::stream(
        200,
        vec![StreamStep::chunk("data: tick\n\n"), StreamStep::Hang],
    ))
    .await;
    let monitor = server.task_monitor();
    let mut resp = within(open(&server, &CallContext::new())).await.unwrap();
    next_chunk(&mut resp).await.unwrap().unwrap();
    assert_eq!(server.open_streams(), 1);

    drop(resp); // the client walks away mid-stream

    let e = within(server.wait_for_outcome(0, ExchangeOutcome::ClientDisconnected)).await;
    assert_eq!(e.status, Some(200), "the head had been sent");
    eventually(|| server.open_streams() == 0).await;
    // Recorded as an interrupted stream; the connection task has ended too.
    assert_eq!(server.interrupted_streams(), vec![0]);
    assert!(server.engine().verify_streams_completed().is_err());
    eventually(|| monitor.live() == 1).await; // only the supervisor remains
    server.shutdown().await;
}

#[tokio::test]
async fn cancelling_the_call_context_disconnects_from_the_server_s_point_of_view() {
    let server = server_with(ResponseSpec::stream(
        200,
        vec![StreamStep::chunk("data: tick\n\n"), StreamStep::Hang],
    ))
    .await;
    let ctx = CallContext::new();
    let mut resp = within(open(&server, &ctx)).await.unwrap();
    next_chunk(&mut resp).await.unwrap().unwrap();
    ctx.cancel.cancel();
    // The production transport reports the cancellation to the consumer...
    let item = next_chunk(&mut resp).await;
    assert!(
        matches!(item, Some(Err(TransportError::Cancelled)) | None),
        "{item:?}"
    );
    drop(resp);
    // ...and the server sees the connection go away.
    within(server.wait_for_outcome(0, ExchangeOutcome::ClientDisconnected)).await;
    server.shutdown().await;
}

#[tokio::test]
async fn a_head_that_never_comes_is_seen_as_a_disconnect_when_the_client_gives_up() {
    let server =
        server_with(ResponseSpec::text(200, "late").delayed(Duration::from_secs(3600))).await;
    let ctx = CallContext::new();
    let sending = open(&server, &ctx);
    let canceller = async {
        within(server.wait_for_request()).await.unwrap();
        ctx.cancel.cancel();
    };
    let (sent, ()) = tokio::join!(sending, canceller);
    assert!(sent.is_err());
    within(server.wait_for_outcome(0, ExchangeOutcome::ClientDisconnected)).await;
    server.shutdown().await;
}

#[tokio::test]
async fn graceful_shutdown_lets_an_in_flight_stream_complete() {
    let steps: Vec<StreamStep> = (0..4)
        .flat_map(|i| {
            [
                StreamStep::delay_ms(60),
                StreamStep::chunk(format!("e{i};")),
            ]
        })
        .collect();
    let server = server_with(ResponseSpec::stream(200, steps)).await;
    let mut resp = within(open(&server, &CallContext::new())).await.unwrap();
    assert_eq!(next_chunk(&mut resp).await.unwrap().unwrap(), "e0;");
    let report = within(async {
        let (report, tail) = tokio::join!(server.shutdown(), async {
            let mut rest = String::new();
            while let Some(c) = resp.body.next().await {
                rest.push_str(&String::from_utf8_lossy(&c.unwrap()));
            }
            rest
        });
        assert_eq!(tail, "e1;e2;e3;");
        report
    })
    .await;
    assert!(report.graceful, "{report:?}");
    assert_eq!(
        server.exchange(0).unwrap().outcome,
        ExchangeOutcome::Completed
    );
    assert_eq!(server.task_monitor().live(), 0);
}

#[tokio::test]
async fn timeouts_on_the_client_side_cut_a_stalled_stream_and_the_server_notices() {
    let server = server_with(ResponseSpec::stream(
        200,
        vec![StreamStep::chunk("data: x\n\n"), StreamStep::Hang],
    ))
    .await;
    let url = Url::parse(&server.url("/s")).unwrap();
    let mut req = HttpRequest::get(url);
    req.idle_timeout = Some(Duration::from_millis(150));
    let mut resp = within(transport().send(req, &CallContext::new()))
        .await
        .unwrap();
    assert!(next_chunk(&mut resp).await.unwrap().is_ok());
    let err = next_chunk(&mut resp).await.unwrap().unwrap_err();
    assert!(
        matches!(
            err,
            TransportError::Timeout(craft_provider::TimeoutPhase::Idle)
        ),
        "{err:?}"
    );
    drop(resp);
    within(server.wait_for_outcome(0, ExchangeOutcome::ClientDisconnected)).await;
    server.shutdown().await;
}
