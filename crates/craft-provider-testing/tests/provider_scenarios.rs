//! Scenario sequencing, matching, repetition, exhaustion, fallback and concurrency.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::sync::Arc;

use craft_domain::names::ModelId;
use craft_provider::{
    CallContext, ChatRequest, ContentBlock, Message, Provider, ProviderErrorKind, ToolDefinition,
};
use craft_provider_testing::provider::{
    EXHAUSTED_MARKER, InvocationMatcher, MockResponse, MockToolCall, MockedProvider,
    ScenarioSelection,
};
use serde_json::json;

fn req_for(model: &str, text: &str) -> ChatRequest {
    ChatRequest::new(ModelId::new(model).unwrap(), vec![Message::user(text)])
}

fn req(text: &str) -> ChatRequest {
    req_for("mock-model", text)
}

async fn text_of(p: &MockedProvider, r: ChatRequest) -> String {
    p.complete(r, &CallContext::new()).await.unwrap().text()
}

#[tokio::test]
async fn scenarios_are_consumed_in_order() {
    let mock = MockedProvider::builder()
        .scenario()
        .respond_with_tool_calls([MockToolCall::new("call-1", "get_weather")])
        .scenario()
        .respond_with_text("The task is complete.")
        .build()
        .unwrap();
    let first = mock.complete(req("a"), &CallContext::new()).await.unwrap();
    assert_eq!(first.tool_calls().len(), 1);
    assert_eq!(text_of(&mock, req("b")).await, "The task is complete.");
    mock.assert_all_scenarios_consumed();
    let sel: Vec<_> = mock.invocations().into_iter().map(|i| i.scenario).collect();
    assert_eq!(
        sel,
        vec![
            ScenarioSelection::Scenario {
                index: 0,
                label: None
            },
            ScenarioSelection::Scenario {
                index: 1,
                label: None
            },
        ]
    );
}

#[tokio::test]
async fn exhaustion_returns_a_structured_error_not_a_panic() {
    let mock = MockedProvider::builder()
        .id("exhaust")
        .scenario()
        .label("only")
        .respond_with_text("one")
        .build()
        .unwrap();
    assert_eq!(text_of(&mock, req("a")).await, "one");
    let e = mock
        .complete(req("secret prompt text"), &CallContext::new())
        .await
        .unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::Configuration);
    assert!(MockedProvider::is_exhaustion_error(&e));
    assert!(e.detail().starts_with(EXHAUSTED_MARKER));
    assert!(e.detail().contains("invocation #1"), "{e}");
    assert!(e.detail().contains("1 defined"), "{e}");
    assert!(!e.is_retryable());
    // No prompt content in the diagnostic.
    assert!(!e.to_string().contains("secret prompt text"));
    // Recorded, for stream() too.
    let e2 = mock
        .stream(req("x"), &CallContext::new())
        .await
        .unwrap_err();
    assert!(MockedProvider::is_exhaustion_error(&e2));
    let inv = mock.invocations();
    assert_eq!(inv[1].scenario, ScenarioSelection::Exhausted);
    assert_eq!(inv[2].scenario, ScenarioSelection::Exhausted);
    assert_eq!(
        inv[1].error().unwrap(),
        &e.clone().with_request_id("mock-req-1").clone()
    );
}

#[tokio::test]
async fn no_scenarios_and_no_fallback_is_also_an_error_not_a_panic() {
    let mock = MockedProvider::builder().build().unwrap();
    let e = mock
        .complete(req("x"), &CallContext::new())
        .await
        .unwrap_err();
    assert!(MockedProvider::is_exhaustion_error(&e));
    assert!(e.detail().contains("0 defined"));
}

#[tokio::test]
async fn fallback_serves_after_scenarios_run_out_and_is_never_consumed() {
    let mock = MockedProvider::builder()
        .scenario()
        .respond_with_text("first")
        .done()
        .respond_with_text("fallback")
        .build()
        .unwrap();
    assert_eq!(text_of(&mock, req("a")).await, "first");
    for _ in 0..3 {
        assert_eq!(text_of(&mock, req("a")).await, "fallback");
    }
    let sel: Vec<_> = mock.invocations().into_iter().map(|i| i.scenario).collect();
    assert_eq!(sel[1], ScenarioSelection::Fallback);
    mock.assert_all_scenarios_consumed();
}

#[tokio::test]
async fn times_and_repeat_forever() {
    let mock = MockedProvider::builder()
        .scenario()
        .times(3)
        .respond_with_text("three")
        .scenario()
        .repeat_forever()
        .respond_with_text("forever")
        .build()
        .unwrap();
    let mut seen = Vec::new();
    for _ in 0..7 {
        seen.push(text_of(&mock, req("x")).await);
    }
    assert_eq!(
        seen,
        [
            "three", "three", "three", "forever", "forever", "forever", "forever"
        ]
    );
    let st = mock.scenario_status();
    assert_eq!((st[0].consumed, st[0].times), (3, Some(3)));
    assert_eq!((st[1].consumed, st[1].times), (4, None));
}

fn tools_req(text: &str) -> ChatRequest {
    let mut r = req(text);
    r.tools = vec![
        ToolDefinition::new("get_weather", "w", json!({"type": "object"})),
        ToolDefinition::new("read_file", "r", json!({"type": "object"})),
    ];
    r
}

#[tokio::test]
async fn matching_by_model_message_tools_and_index() {
    let mock = MockedProvider::builder()
        .scenario()
        .label("by model")
        .when_model("special")
        .respond_with_text("special model")
        .scenario()
        .label("by text")
        .when_last_user_message_contains("weather")
        .respond_with_text("weather answer")
        .scenario()
        .label("by tool presence")
        .when_tool_named("read_file")
        .respond_with_text("has read_file")
        .scenario()
        .label("any tools")
        .when_tools_present()
        .respond_with_text("tools")
        .scenario()
        .label("by index")
        .on_invocation(5)
        .respond_with_text("fifth")
        .scenario()
        .label("custom")
        .when(|v| v.request.messages.len() == 2)
        .respond_with_text("two messages")
        .done()
        .respond_with_text("fallback")
        .build()
        .unwrap();

    // Out-of-order consumption: the matching scenario is used, others are untouched.
    assert_eq!(
        text_of(&mock, req_for("special", "hi")).await,
        "special model"
    ); // #0
    assert_eq!(
        text_of(&mock, req("what is the weather?")).await,
        "weather answer"
    ); // #1
    assert_eq!(text_of(&mock, tools_req("hello")).await, "has read_file"); // #2
    assert_eq!(text_of(&mock, tools_req("hello")).await, "tools"); // #3
    let mut two = req("a");
    two.messages.push(Message::assistant("b"));
    assert_eq!(text_of(&mock, two).await, "two messages"); // #4
    assert_eq!(text_of(&mock, req("plain")).await, "fifth"); // #5
    assert_eq!(text_of(&mock, req("plain")).await, "fallback"); // #6

    let labels: Vec<_> = mock
        .invocations()
        .into_iter()
        .map(|i| match i.scenario {
            ScenarioSelection::Scenario { label, .. } => label.unwrap(),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(
        labels,
        [
            "by model",
            "by text",
            "by tool presence",
            "any tools",
            "custom",
            "by index",
            "Fallback"
        ]
    );
}

#[tokio::test]
async fn non_matching_scenario_is_not_consumed() {
    let mock = MockedProvider::builder()
        .scenario()
        .when_last_user_message_contains("needle")
        .respond_with_text("found")
        .build()
        .unwrap();
    for _ in 0..3 {
        let e = mock
            .complete(req("haystack"), &CallContext::new())
            .await
            .unwrap_err();
        assert!(MockedProvider::is_exhaustion_error(&e));
    }
    assert_eq!(mock.scenario_status()[0].consumed, 0);
    assert_eq!(text_of(&mock, req("a needle")).await, "found");
}

#[tokio::test]
async fn tool_loop_matching_distinguishes_turns() {
    // The agent loop's first call has no tool result; the second ends with one.
    let mock = MockedProvider::builder()
        .scenario()
        .repeat_forever()
        .when_last_message_is_tool_result()
        .respond_with_text("final answer")
        .scenario()
        .repeat_forever()
        .respond_with_tool_calls([MockToolCall::new("call-1", "get_weather")])
        .build()
        .unwrap();
    let first = mock.complete(req("q"), &CallContext::new()).await.unwrap();
    assert_eq!(first.tool_calls().len(), 1);
    let mut second = req("q");
    second
        .messages
        .push(Message::assistant_blocks(first.content));
    second
        .messages
        .push(Message::tool_results(vec![ContentBlock::tool_result(
            "call-1", "sunny",
        )]));
    assert_eq!(text_of(&mock, second).await, "final answer");
}

#[tokio::test]
async fn matcher_value_can_be_prebuilt_and_is_debuggable() {
    let m = InvocationMatcher::any()
        .model("m")
        .streaming(false)
        .last_user_message_contains("x");
    let dbg = format!("{m:?}");
    assert!(dbg.contains("model") && dbg.contains("streaming"));
    let mock = MockedProvider::builder()
        .scenario()
        .matching(InvocationMatcher::any().streaming(true))
        .respond_with_text("streamed only")
        .build()
        .unwrap();
    assert!(mock.complete(req("x"), &CallContext::new()).await.is_err());
    let s = mock.stream(req("x"), &CallContext::new()).await.unwrap();
    assert_eq!(s.collect_response().await.unwrap().text(), "streamed only");
}

#[tokio::test]
async fn reset_restores_scenarios_and_counters_clear_does_not() {
    let mock = MockedProvider::builder()
        .scenario()
        .respond_with_text("a")
        .scenario()
        .respond_with_text("b")
        .build()
        .unwrap();
    assert_eq!(text_of(&mock, req("x")).await, "a");
    mock.clear();
    assert_eq!(mock.invocation_count(), 0);
    assert_eq!(
        text_of(&mock, req("x")).await,
        "b",
        "clear keeps consumption"
    );
    assert_eq!(
        mock.last_invocation().unwrap().index,
        1,
        "clear keeps counting"
    );
    assert_eq!(mock.invocation(1).unwrap().index, 1);
    assert!(mock.invocation(0).is_none());

    mock.reset();
    assert_eq!(mock.invocation_count(), 0);
    assert_eq!(text_of(&mock, req("x")).await, "a");
    assert_eq!(mock.last_invocation().unwrap().index, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sixty_four_concurrent_invocations_consume_exactly_one_scenario_each() {
    const N: usize = 64;
    let mut b = MockedProvider::builder();
    for i in 0..N {
        b = b
            .scenario()
            .label(format!("s{i}"))
            .respond_with_text(format!("r{i}"))
            .done();
    }
    let mock = b.build().unwrap();

    let barrier = Arc::new(tokio::sync::Barrier::new(N));
    let mut tasks = Vec::new();
    for i in 0..N {
        let mock = mock.clone();
        let barrier = barrier.clone();
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            let r = mock
                .complete(req(&format!("call {i}")), &CallContext::new())
                .await
                .unwrap();
            r.text()
        }));
    }
    let mut got = BTreeSet::new();
    for t in tasks {
        assert!(got.insert(t.await.unwrap()), "scenario served twice");
    }
    let want: BTreeSet<String> = (0..N).map(|i| format!("r{i}")).collect();
    assert_eq!(got, want, "every scenario served exactly once");

    // Selection happens in arrival order: record #k got scenario #k, no skips.
    let invs = mock.invocations();
    assert_eq!(invs.len(), N);
    for (k, inv) in invs.iter().enumerate() {
        assert_eq!(inv.index, k as u64);
        assert!(matches!(
            &inv.scenario,
            ScenarioSelection::Scenario { index, .. } if *index == k
        ));
    }
    mock.assert_all_scenarios_consumed();
    let e = mock
        .complete(req("one too many"), &CallContext::new())
        .await
        .unwrap_err();
    assert!(MockedProvider::is_exhaustion_error(&e));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_calls_over_a_shared_forever_scenario_never_lose_invocations() {
    let mock = MockedProvider::builder()
        .respond_with(MockResponse::text("ok"))
        .build()
        .unwrap();
    let mut tasks = Vec::new();
    for i in 0..64 {
        let mock = mock.clone();
        tasks.push(tokio::spawn(async move {
            mock.complete(req(&format!("{i}")), &CallContext::new())
                .await
                .unwrap();
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    let idx: BTreeSet<u64> = mock.invocations().iter().map(|i| i.index).collect();
    assert_eq!(idx, (0..64).collect::<BTreeSet<u64>>());
}
