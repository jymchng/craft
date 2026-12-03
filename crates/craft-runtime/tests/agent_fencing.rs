//! A superseded worker must go quiet (ADR 0004, CLAUDE.md §6).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support_agent;

use std::sync::Arc;
use std::time::Duration;

use craft_domain::clock::ManualClock;
use craft_domain::entities::{ItemKind, SideEffectClass};
use craft_provider_testing::provider::{MockResponse, MockToolCall, MockedProvider};
use craft_runtime::seam::TurnEnd;
use support_agent::{Behavior, ScriptedToolHost, World};
use tokio_util::sync::CancellationToken;

fn fenced(end: &TurnEnd) -> bool {
    matches!(end, TurnEnd::Failed { code, retryable: false, .. } if code == "fenced")
}

#[tokio::test]
async fn a_stale_generation_at_start_writes_nothing() {
    let provider = MockedProvider::builder()
        .respond_with_text("never")
        .build()
        .unwrap();
    let w = World::new(provider.clone(), ScriptedToolHost::new()).await;
    w.user_says("hi").await;
    let stale = w.assignment(false);
    // The supervisor replaced the runtime before this worker started.
    w.restart_runtime().await;
    let events_before = w.events().len();
    let items_before = w.items().await.len();

    let end = w.run_with(stale, CancellationToken::new()).await;

    assert!(fenced(&end), "{end:?}");
    assert_eq!(w.events().len(), events_before);
    assert_eq!(w.items().await.len(), items_before);
    // The stale worker tried exactly one write and then stopped.
    assert_eq!(w.gateway.rejected(), 1);
}

#[tokio::test]
async fn superseded_while_a_tool_runs_stops_without_further_writes() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with_tool_calls([MockToolCall::new("c1", "work")])
        .scenario()
        .respond_with_text("never reached")
        .build()
        .unwrap();
    let host = ScriptedToolHost::new().with_tool(
        "work",
        Behavior::Text("done".into()),
        SideEffectClass::PureReadOnly,
    );
    let w = World::new(provider.clone(), host).await;
    w.user_says("go").await;
    // While the tool body runs, the lease expires (another runtime took over).
    let clock: Arc<ManualClock> = Arc::clone(&w.clock);
    w.host
        .on_run(move |_| clock.advance(chrono::Duration::minutes(11)));

    let end = w.run().await;

    assert!(fenced(&end), "{end:?}");
    // The tool's result was never appended, the model never called again,
    // and after the first rejection no further gateway call was attempted.
    provider.assert_invocation_count(1);
    let kinds: Vec<_> = w.items().await.iter().map(|i| i.kind()).collect();
    assert_eq!(kinds, vec![ItemKind::UserMessage, ItemKind::ToolCall]);
    assert_eq!(w.gateway.rejected(), 1);
}

#[tokio::test(start_paused = true)]
async fn superseded_while_streaming_drops_the_stream_quietly() {
    let provider = MockedProvider::builder()
        .respond_with(
            MockResponse::text("x".repeat(2000))
                .chunk_size(100)
                .chunk_delay(Duration::from_millis(50)),
        )
        .build()
        .unwrap();
    let w = World::new(provider, ScriptedToolHost::new()).await;
    w.user_says("go").await;
    let clock: Arc<ManualClock> = Arc::clone(&w.clock);
    let (end, ()) = tokio::join!(w.run(), async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        clock.advance(chrono::Duration::minutes(11));
    });
    assert!(fenced(&end), "{end:?}");
    assert_eq!(w.gateway.rejected(), 1);
    // Nothing was finalized by the stale worker.
    assert_eq!(
        w.count_events(craft_domain::events::EventType::ItemCompleted),
        0
    );
}
