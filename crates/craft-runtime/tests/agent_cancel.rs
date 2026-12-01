//! Cancellation (PRD 01 §11.4): propagation, persisted interrupted state,
//! prompt return and bounded forced termination.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support_agent;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use craft_domain::entities::{
    ItemKind, ItemPayload, ModelCapabilities, ModelInfo, SideEffectClass,
};
use craft_domain::events::EventType;
use craft_domain::names::{ModelId, ProviderId};
use craft_domain::state::{ItemStatus, ProviderInvocationStatus};
use craft_provider::{
    CallContext, ChatRequest, ChatResponse, ChatStream, Provider, ProviderCapabilities,
    ProviderError, ProviderResult,
};
use craft_provider_testing::provider::{MockError, MockResponse, MockToolCall, MockedProvider};
use craft_runtime::seam::TurnEnd;
use support_agent::{Behavior, ScriptedToolHost, World, WorldOptions};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

#[tokio::test(start_paused = true)]
async fn cancel_mid_stream_persists_the_partial_item_as_interrupted() {
    let provider = MockedProvider::builder()
        .respond_with(
            MockResponse::text("0123456789abcdefghij")
                .chunk_size(5)
                .chunk_delay(Duration::from_millis(100)),
        )
        .build()
        .unwrap();
    let w = World::new(provider, ScriptedToolHost::new()).await;
    w.user_says("go").await;

    let cancel = CancellationToken::new();
    let started = Instant::now();
    let (end, ()) = tokio::join!(w.run_with(w.assignment(false), cancel.clone()), async {
        tokio::time::sleep(Duration::from_millis(250)).await;
        cancel.cancel();
    });

    assert_eq!(end, TurnEnd::Interrupted);
    // Returned promptly: right after the cancel, not after the full stream.
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "{:?}",
        started.elapsed()
    );

    let items = w.items().await;
    let assistant = items
        .iter()
        .find(|i| i.kind() == ItemKind::AssistantMessage)
        .unwrap();
    assert_eq!(assistant.status, ItemStatus::Interrupted);
    let text = assistant.payload.streaming_text().unwrap();
    assert!(!text.is_finalized(), "interrupted content is not final");
    assert!(
        text.text().starts_with("01234") && text.text().len() < 20,
        "partial text persisted: {:?}",
        text.text()
    );
    // The cancelled attempt has its own terminal record.
    let invs = w.invocations().await;
    assert_eq!(invs.len(), 1);
    assert_eq!(invs[0].status, ProviderInvocationStatus::Cancelled);
    assert_eq!(w.count_events(EventType::ProviderInvocationCancelled), 1);
    assert_eq!(w.count_events(EventType::ItemCancelled), 1);
    assert_eq!(w.count_events(EventType::ItemCompleted), 0);
}

#[tokio::test(start_paused = true)]
async fn cancel_during_provider_latency_returns_promptly() {
    let provider = MockedProvider::builder()
        .respond_with(MockResponse::text("late").latency(Duration::from_secs(60)))
        .build()
        .unwrap();
    let w = World::new(provider, ScriptedToolHost::new()).await;
    w.user_says("go").await;
    let cancel = CancellationToken::new();
    let started = Instant::now();
    let (end, ()) = tokio::join!(w.run_with(w.assignment(false), cancel.clone()), async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        cancel.cancel();
    });
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(started.elapsed() < Duration::from_secs(1));
    let invs = w.invocations().await;
    assert_eq!(invs[0].status, ProviderInvocationStatus::Cancelled);
}

#[tokio::test(start_paused = true)]
async fn cancel_mid_tool_reaches_the_tool_and_returns_interrupted() {
    let provider = MockedProvider::builder()
        .respond_with_tool_calls([MockToolCall::new("c1", "wait")])
        .build()
        .unwrap();
    let host = ScriptedToolHost::new().with_tool(
        "wait",
        Behavior::WaitForCancel,
        SideEffectClass::PureReadOnly,
    );
    let w = World::new(provider.clone(), host).await;
    w.user_says("go").await;
    let cancel = CancellationToken::new();
    let started = Instant::now();
    let (end, ()) = tokio::join!(w.run_with(w.assignment(false), cancel.clone()), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
    });
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(started.elapsed() < Duration::from_secs(1));
    // The tool saw the cancellation and its (cancelled) result is recorded;
    // the model was not called again.
    provider.assert_invocation_count(1);
    let items = w.items().await;
    let result = items
        .iter()
        .find_map(|i| match &i.payload {
            ItemPayload::ToolResult(r) => Some(r.clone()),
            _ => None,
        })
        .unwrap();
    assert!(result.is_error);
    assert_eq!(result.output, "cancelled");
}

#[tokio::test(start_paused = true)]
async fn uncooperative_tool_is_dropped_after_the_grace_period() {
    let provider = MockedProvider::builder()
        .respond_with_tool_calls([MockToolCall::new("c1", "stuck")])
        .build()
        .unwrap();
    let host =
        ScriptedToolHost::new().with_tool("stuck", Behavior::Hang, SideEffectClass::SideEffecting);
    let w = World::new(provider, host).await;
    w.user_says("go").await;
    let cancel = CancellationToken::new();
    let started = Instant::now();
    let (end, ()) = tokio::join!(w.run_with(w.assignment(false), cancel.clone()), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
    });
    assert_eq!(end, TurnEnd::Interrupted);
    // cancel at 50ms + 200ms grace (test config): bounded, not forever.
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(250) && elapsed < Duration::from_millis(400),
        "{elapsed:?}"
    );
    // The call item is durable; the result never arrived.
    let kinds: Vec<_> = w.items().await.iter().map(|i| i.kind()).collect();
    assert_eq!(kinds, vec![ItemKind::UserMessage, ItemKind::ToolCall]);
}

#[tokio::test(start_paused = true)]
async fn tool_batch_timeout_needs_intervention() {
    let provider = MockedProvider::builder()
        .respond_with_tool_calls([MockToolCall::new("c1", "stuck")])
        .build()
        .unwrap();
    let host =
        ScriptedToolHost::new().with_tool("stuck", Behavior::Hang, SideEffectClass::SideEffecting);
    let w = World::with_options(
        provider,
        host,
        WorldOptions {
            configure: Box::new(|c| c.tool_batch_timeout = Duration::from_secs(5)),
            ..WorldOptions::default()
        },
    )
    .await;
    w.user_says("go").await;
    let end = w.run().await;
    assert!(
        matches!(end, TurnEnd::NeedsIntervention { .. }),
        "got {end:?}"
    );
}

#[tokio::test]
async fn cancelled_before_start_writes_nothing() {
    let provider = MockedProvider::builder()
        .respond_with_text("never")
        .build()
        .unwrap();
    let w = World::new(provider.clone(), ScriptedToolHost::new()).await;
    w.user_says("go").await;
    let cancel = CancellationToken::new();
    cancel.cancel();
    let events_before = w.events().len();
    let end = w.run_with(w.assignment(false), cancel).await;
    assert_eq!(end, TurnEnd::Interrupted);
    provider.assert_not_called();
    assert_eq!(w.events().len(), events_before);
    assert_eq!(w.items().await.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn cancel_during_retry_backoff_is_prompt() {
    let provider = MockedProvider::builder()
        .scenario()
        .fail_with(MockError::Server { status: 503 })
        .repeat_forever()
        .build()
        .unwrap();
    let w = World::with_options(
        provider.clone(),
        ScriptedToolHost::new(),
        WorldOptions {
            configure: Box::new(|c| {
                c.retry = craft_observability::RetryPolicy::new(5)
                    .with_backoff(Duration::from_secs(30), Duration::from_secs(60))
                    .with_jitter(craft_config::JitterMode::None);
            }),
            ..WorldOptions::default()
        },
    )
    .await;
    w.user_says("go").await;
    let cancel = CancellationToken::new();
    let started = Instant::now();
    let (end, ()) = tokio::join!(w.run_with(w.assignment(false), cancel.clone()), async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        cancel.cancel();
    });
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(started.elapsed() < Duration::from_secs(5));
    provider.assert_invocation_count(1);
}

/// A provider that ignores cancellation entirely.
#[derive(Debug)]
struct StuckProvider {
    id: ProviderId,
}

#[async_trait]
impl Provider for StuckProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            streaming: true,
            tool_calling: true,
            ..ProviderCapabilities::NONE
        }
    }
    async fn list_models(&self, _ctx: &CallContext) -> ProviderResult<Vec<ModelInfo>> {
        Ok(Vec::new())
    }
    async fn model_metadata(
        &self,
        model: &ModelId,
        _ctx: &CallContext,
    ) -> ProviderResult<ModelInfo> {
        Ok(ModelInfo {
            id: model.clone(),
            provider_id: self.id.clone(),
            display_name: "stuck".into(),
            capabilities: ModelCapabilities {
                context_window: 100_000,
                max_output_tokens: Some(1000),
                tool_calling: true,
                streaming: true,
                image_input: false,
                reasoning: false,
                structured_output: false,
                provider_specific: Default::default(),
            },
        })
    }
    async fn complete(&self, _r: ChatRequest, _c: &CallContext) -> ProviderResult<ChatResponse> {
        futures::future::pending::<()>().await;
        Err(ProviderError::cancelled())
    }
    async fn stream(&self, _r: ChatRequest, _c: &CallContext) -> ProviderResult<ChatStream> {
        futures::future::pending::<()>().await;
        Err(ProviderError::cancelled())
    }
}

#[tokio::test(start_paused = true)]
async fn uncooperative_provider_cannot_hang_the_loop() {
    let stuck: Arc<dyn Provider> = Arc::new(StuckProvider {
        id: ProviderId::new("stuck").unwrap(),
    });
    let w = World::with_options(
        MockedProvider::builder()
            .respond_with_text("x")
            .build()
            .unwrap(),
        ScriptedToolHost::new(),
        WorldOptions {
            provider_override: Some(stuck),
            ..WorldOptions::default()
        },
    )
    .await;
    w.user_says("go").await;
    let cancel = CancellationToken::new();
    let started = Instant::now();
    let (end, ()) = tokio::join!(w.run_with(w.assignment(false), cancel.clone()), async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel.cancel();
    });
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(started.elapsed() < Duration::from_millis(400));
    assert_eq!(
        w.invocations().await[0].status,
        ProviderInvocationStatus::Cancelled
    );
}
