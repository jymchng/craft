//! Connection reuse of the production adapters over the real `ReqwestTransport`
//! (live-testing finding 2).
//!
//! N sequential calls through one adapter (one pooled HTTP client) against one
//! `MockedProviderServer` must need **one** TCP connection, for buffered and for
//! streamed calls. A streamed call ends at the provider's terminal event
//! (`message_stop`, `[DONE]`); the adapter then reads the rest of the body to its end
//! within a small bounded budget, so the connection goes back to the pool. A server
//! that keeps the body open after the terminal event costs at most that budget and
//! the connection is dropped, as before.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod server_support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use craft_provider::{Provider, StreamEvent};
use craft_provider_testing::common::{ResponseSpec, StreamStep};
use craft_provider_testing::server::emulation::{self, Reply, StreamOptions};
use craft_provider_testing::server::{MockedProviderServer, MockedProviderServerBuilder};
use futures::StreamExt;
use server_support::{KEY, anthropic_provider, chat_request, ctx, openai_provider, within};

/// Sequential calls per measurement.
const CALLS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flavor {
    OpenAi,
    Anthropic,
}

const FLAVORS: [Flavor; 2] = [Flavor::OpenAi, Flavor::Anthropic];

fn builder(f: Flavor) -> MockedProviderServerBuilder {
    let b = MockedProviderServer::builder().require_api_key(KEY);
    match f {
        Flavor::OpenAi => b.openai(),
        Flavor::Anthropic => b.anthropic(),
    }
}

fn provider(f: Flavor, server: &MockedProviderServer) -> Arc<dyn Provider> {
    match f {
        Flavor::OpenAi => Arc::new(openai_provider(server)),
        Flavor::Anthropic => Arc::new(anthropic_provider(server)),
    }
}

/// The dialect's complete event stream for a short text reply, as raw SSE bytes.
fn stream_bytes(f: Flavor) -> Vec<u8> {
    let reply = Reply::text("pooled");
    let events = match f {
        Flavor::OpenAi => {
            emulation::openai::chat_stream_events(&reply, "mock-model", &StreamOptions::new())
        }
        Flavor::Anthropic => {
            emulation::anthropic::message_stream_events(&reply, "mock-model", &StreamOptions::new())
        }
    };
    events
        .iter()
        .flat_map(|e| e.render().into_bytes())
        .collect()
}

/// An SSE answer: the complete event stream, then `tail`.
fn sse_then(f: Flavor, tail: Vec<StreamStep>) -> ResponseSpec {
    let mut steps = vec![StreamStep::chunk(stream_bytes(f))];
    steps.extend(tail);
    ResponseSpec::stream(200, steps).with_content_type("text/event-stream")
}

async fn streamed_calls(f: Flavor, server: &MockedProviderServer) {
    let p = provider(f, server);
    for i in 0..CALLS {
        let r = within(async {
            p.stream(chat_request("hi"), &ctx())
                .await
                .unwrap()
                .collect_response()
                .await
        })
        .await
        .unwrap();
        assert_eq!(r.text(), "pooled", "{f:?} call {i}");
    }
}

#[tokio::test]
async fn sequential_buffered_calls_share_one_connection() {
    for f in FLAVORS {
        let server = builder(f)
            .respond_with_text("pooled")
            .repeat_last_answer()
            .build()
            .await
            .unwrap();
        let p = provider(f, &server);
        for _ in 0..CALLS {
            let r = within(p.complete(chat_request("hi"), &ctx()))
                .await
                .unwrap();
            assert_eq!(r.text(), "pooled");
        }
        eprintln!(
            "{f:?}: {CALLS} buffered calls used {} connection(s)",
            server.accepted_connections()
        );
        assert_eq!(server.accepted_connections(), 1, "{f:?}");
        within(server.shutdown()).await;
    }
}

#[tokio::test]
async fn sequential_streamed_calls_share_one_connection() {
    let mut counts = Vec::new();
    for f in FLAVORS {
        let server = builder(f)
            .stream_text("pooled")
            .repeat_last_answer()
            .build()
            .await
            .unwrap();
        streamed_calls(f, &server).await;
        eprintln!(
            "{f:?}: {CALLS} streamed calls used {} connection(s)",
            server.accepted_connections()
        );
        counts.push((f, server.accepted_connections()));
        server.assert_streams_completed();
        within(server.shutdown()).await;
    }
    for (f, n) in counts {
        assert_eq!(
            n, 1,
            "{f:?}: a streamed call must leave its connection reusable"
        );
    }
}

/// The server sends the end of the body a little after the terminal event (a
/// separate TCP segment, as a proxy may do). The bounded wait still catches it.
#[tokio::test]
async fn a_late_end_of_body_is_still_read_and_the_connection_reused() {
    let mut counts = Vec::new();
    for f in FLAVORS {
        let server = builder(f)
            .respond_with_spec(sse_then(f, vec![StreamStep::delay_ms(20), StreamStep::End]))
            .repeat_last_answer()
            .build()
            .await
            .unwrap();
        streamed_calls(f, &server).await;
        eprintln!(
            "{f:?}: {CALLS} streamed calls with a late end used {} connection(s)",
            server.accepted_connections()
        );
        counts.push((f, server.accepted_connections()));
        within(server.shutdown()).await;
    }
    for (f, n) in counts {
        assert_eq!(n, 1, "{f:?}");
    }
}

/// A server that keeps the body open after the terminal event: the final events are
/// delivered at once, the stream ends after the bounded drain budget (not at the idle
/// timeout, which defaults to a minute) and the connection is dropped, not reused.
#[tokio::test]
async fn a_body_left_open_after_the_terminal_event_costs_only_the_drain_budget() {
    for f in FLAVORS {
        let server = builder(f)
            .respond_with_spec(sse_then(f, vec![StreamStep::Hang]))
            .repeat_last_answer()
            .build()
            .await
            .unwrap();
        let p = provider(f, &server);
        for i in 0..2 {
            let mut s = within(p.stream(chat_request("hi"), &ctx())).await.unwrap();
            let mut finished = false;
            while let Some(item) = within(s.next()).await {
                if matches!(item.unwrap(), StreamEvent::Finish { .. }) {
                    finished = true;
                    break;
                }
            }
            assert!(finished, "{f:?} call {i}: Finish delivered");
            let started = Instant::now();
            assert!(
                within(s.next()).await.is_none(),
                "{f:?}: nothing after Finish"
            );
            let waited = started.elapsed();
            eprintln!("{f:?} call {i}: stream ended {waited:?} after Finish");
            assert!(
                waited < Duration::from_secs(5),
                "{f:?}: the drain is bounded, waited {waited:?}"
            );
        }
        // Neither connection could be reused: the body never ended.
        assert_eq!(server.accepted_connections(), 2, "{f:?}");
        within(server.shutdown()).await;
    }
}

/// Cancelling while the adapter drains after the terminal event ends the stream at
/// once (the drain honours the stream's cancellation like every other read).
#[tokio::test]
async fn cancelling_after_the_terminal_event_is_prompt() {
    for f in FLAVORS {
        let server = builder(f)
            .respond_with_spec(sse_then(f, vec![StreamStep::Hang]))
            .build()
            .await
            .unwrap();
        let p = provider(f, &server);
        let mut s = within(p.stream(chat_request("hi"), &ctx())).await.unwrap();
        while let Some(item) = within(s.next()).await {
            if matches!(item.unwrap(), StreamEvent::Finish { .. }) {
                break;
            }
        }
        s.cancel();
        let started = Instant::now();
        let next = within(s.next()).await;
        assert!(
            next.is_some_and(|r| r.is_err_and(|e| e.is_cancelled())),
            "{f:?}"
        );
        assert!(within(s.next()).await.is_none(), "{f:?}");
        assert!(started.elapsed() < Duration::from_millis(200), "{f:?}");
        within(server.shutdown()).await;
    }
}
