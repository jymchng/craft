//! Loop guards: iterations, budgets, repeated calls, response limits.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support_agent;

use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::{PortResult, ProviderUsageSink};
use craft_domain::clock::ManualClock;
use craft_domain::entities::{Budgets, SideEffectClass, TokenUsage, UsageRecord, UsageTotals};
use craft_domain::ids::ProviderInvocationId;
use craft_domain::names::{ModelId, ProviderId};
use craft_provider_testing::provider::{MockResponse, MockToolCall, MockedProvider};
use craft_runtime::agent::CostEstimator;
use craft_runtime::seam::TurnEnd;
use serde_json::json;
use support_agent::{Behavior, ScriptedToolHost, World, WorldOptions};

fn read_host() -> ScriptedToolHost {
    ScriptedToolHost::new().with_tool(
        "read",
        Behavior::Text("data".into()),
        SideEffectClass::PureReadOnly,
    )
}

fn failed_code(end: &TurnEnd) -> (&str, bool) {
    match end {
        TurnEnd::Failed {
            code, retryable, ..
        } => (code.as_str(), *retryable),
        other => panic!("expected Failed, got {other:?}"),
    }
}

/// A provider that keeps asking for the tool with different arguments.
fn endless_distinct_calls(n: usize) -> MockedProvider {
    let mut b = MockedProvider::builder();
    for i in 0..n {
        b = b
            .scenario()
            .respond_with(
                MockResponse::empty()
                    .with_tool_call(MockToolCall::new("c", "read").arguments(json!({"i": i}))),
            )
            .done();
    }
    b.build().unwrap()
}

#[tokio::test]
async fn iteration_guard_stops_a_runaway_loop() {
    let w = World::with_options(
        endless_distinct_calls(20),
        read_host(),
        WorldOptions {
            configure: Box::new(|c| c.max_iterations = 4),
            ..WorldOptions::default()
        },
    )
    .await;
    w.user_says("loop").await;
    let end = w.run().await;
    assert_eq!(failed_code(&end), ("iteration_limit_exceeded", false));
    w.provider.assert_invocation_count(4);
    assert_eq!(w.host.runs("read"), 4);
}

#[tokio::test]
async fn identical_tool_call_batches_in_a_row_fail_the_turn() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with_tool_calls([MockToolCall::new("c", "read").arguments(json!({"p": 1}))])
        .repeat_forever()
        .build()
        .unwrap();
    let w = World::new(provider, read_host()).await;
    w.user_says("loop").await;
    let end = w.run().await;
    assert_eq!(failed_code(&end), ("repeated_tool_call", false));
    // Default is 3 identical batches: the third is never executed.
    assert_eq!(w.host.runs("read"), 2);
}

#[tokio::test]
async fn too_many_tool_calls_in_one_response_fail_without_running_any() {
    let provider = MockedProvider::builder()
        .respond_with_tool_calls([
            MockToolCall::new("a", "read").arguments(json!({"i": 1})),
            MockToolCall::new("b", "read").arguments(json!({"i": 2})),
            MockToolCall::new("c", "read").arguments(json!({"i": 3})),
        ])
        .build()
        .unwrap();
    let w = World::with_options(
        provider,
        read_host(),
        WorldOptions {
            configure: Box::new(|c| c.max_tool_calls_per_response = 2),
            ..WorldOptions::default()
        },
    )
    .await;
    w.user_says("go").await;
    let end = w.run().await;
    assert_eq!(failed_code(&end), ("too_many_tool_calls", false));
    assert_eq!(w.host.total_runs(), 0);
}

#[tokio::test]
async fn empty_model_response_is_a_retryable_failure() {
    let provider = MockedProvider::builder()
        .respond_with(MockResponse::empty())
        .build()
        .unwrap();
    let w = World::new(provider, ScriptedToolHost::new()).await;
    w.user_says("hi").await;
    let end = w.run().await;
    assert_eq!(failed_code(&end), ("empty_response", true));
}

#[tokio::test]
async fn token_budget_exhaustion_fails_with_a_clear_non_retryable_code() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with(
            MockResponse::empty()
                .with_tool_call(MockToolCall::new("c", "read").arguments(json!({"i": 1})))
                .usage_tokens(600, 500),
        )
        .scenario()
        .respond_with_text("never reached")
        .build()
        .unwrap();
    let w = World::new(provider.clone(), read_host()).await;
    w.source.configure(|i| {
        i.config.budgets = Budgets {
            max_tokens: Some(1000),
            ..Budgets::default()
        };
    });
    w.user_says("go").await;
    let end = w.run().await;
    assert_eq!(failed_code(&end), ("budget_exceeded.tokens", false));
    provider.assert_invocation_count(1);
}

#[derive(Debug)]
struct FlatPrice(u64);

impl CostEstimator for FlatPrice {
    fn cost_micro_usd(&self, _p: &ProviderId, _m: &ModelId, _u: &TokenUsage) -> u64 {
        self.0
    }
}

#[tokio::test]
async fn cost_budget_uses_the_cost_estimator() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with(
            MockResponse::empty()
                .with_tool_call(MockToolCall::new("c", "read").arguments(json!({"i": 1}))),
        )
        .scenario()
        .respond_with_text("never reached")
        .build()
        .unwrap();
    let w = World::with_options(
        provider,
        read_host(),
        WorldOptions {
            customize: Box::new(|b| b.cost_estimator(Arc::new(FlatPrice(600_000)))),
            ..WorldOptions::default()
        },
    )
    .await;
    w.source.configure(|i| {
        i.config.budgets = Budgets {
            max_cost_micro_usd: Some(500_000),
            ..Budgets::default()
        };
    });
    w.user_says("go").await;
    let end = w.run().await;
    assert_eq!(failed_code(&end), ("budget_exceeded.cost", false));
}

#[tokio::test]
async fn duration_budget_is_measured_with_the_injected_clock() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with(
            MockResponse::empty()
                .with_tool_call(MockToolCall::new("c", "read").arguments(json!({"i": 1}))),
        )
        .scenario()
        .respond_with_text("never reached")
        .build()
        .unwrap();
    let w = World::new(provider, read_host()).await;
    w.source.configure(|i| {
        i.config.budgets = Budgets {
            max_duration_secs: Some(60),
            ..Budgets::default()
        };
    });
    let clock: Arc<ManualClock> = Arc::clone(&w.clock);
    w.host
        .on_run(move |_| clock.advance(chrono::Duration::seconds(61)));
    w.user_says("go").await;
    let end = w.run().await;
    assert_eq!(failed_code(&end), ("budget_exceeded.duration", false));
}

/// Session totals already used before this turn count against the budget.
#[derive(Debug)]
struct PriorUsage(u64);

#[async_trait]
impl ProviderUsageSink for PriorUsage {
    async fn record_usage(
        &self,
        _r: UsageRecord,
        _i: Option<ProviderInvocationId>,
    ) -> PortResult<()> {
        Ok(())
    }
    async fn session_totals(&self, _s: &craft_domain::ids::SessionId) -> PortResult<UsageTotals> {
        Ok(UsageTotals {
            tokens: TokenUsage {
                input_tokens: self.0,
                ..TokenUsage::default()
            },
            ..UsageTotals::default()
        })
    }
}

#[tokio::test]
async fn budget_includes_usage_from_earlier_turns_of_the_session() {
    let provider = MockedProvider::builder()
        .respond_with_text("never reached")
        .build()
        .unwrap();
    let w = World::with_options(
        provider.clone(),
        ScriptedToolHost::new(),
        WorldOptions {
            customize: Box::new(|b| b.usage_sink(Arc::new(PriorUsage(5_000)))),
            ..WorldOptions::default()
        },
    )
    .await;
    w.source.configure(|i| {
        i.config.budgets = Budgets {
            max_tokens: Some(1_000),
            ..Budgets::default()
        };
    });
    w.user_says("go").await;
    let end = w.run().await;
    assert_eq!(failed_code(&end), ("budget_exceeded.tokens", false));
    provider.assert_not_called();
}
