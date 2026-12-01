//! MockedProvider completions: text, empty, tool calls, structured output, metadata,
//! usage, finish reasons, model metadata and capability handling.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_domain::entities::{ModelCapabilities, ModelInfo, ReasoningEffort};
use craft_domain::names::{ModelId, ProviderId};
use craft_provider::{
    CallContext, ChatRequest, ContentBlock, FinishReason, GenerationParams, ImageSource, Message,
    Provider, ProviderErrorKind, ResponseFormat, ToolDefinition, Usage, UsageSource,
};
use craft_provider_testing::provider::{
    MockError, MockResponse, MockToolCall, MockedProvider, ScenarioSelection,
};
use serde_json::json;

fn model() -> ModelId {
    ModelId::new("mock-model").unwrap()
}

fn req(text: &str) -> ChatRequest {
    ChatRequest::new(model(), vec![Message::user(text)])
}

fn ctx() -> CallContext {
    CallContext::new()
}

#[tokio::test]
async fn basic_text_completion() {
    let mock = MockedProvider::builder()
        .respond_with_text("Hello, world!")
        .build()
        .unwrap();
    let r = mock.complete(req("hi"), &ctx()).await.unwrap();
    assert_eq!(r.text(), "Hello, world!");
    assert_eq!(r.finish_reason, FinishReason::Stop);
    assert_eq!(r.raw_finish_reason.as_deref(), Some("stop"));
    assert_eq!(r.model, "mock-model");
    assert_eq!(r.id.as_deref(), Some("mock-resp-0"));
    assert_eq!(r.request_id.as_deref(), Some("mock-req-0"));
    // The fallback is reusable.
    let r2 = mock.complete(req("again"), &ctx()).await.unwrap();
    assert_eq!(r2.id.as_deref(), Some("mock-resp-1"));
    assert_eq!(r2.text(), "Hello, world!");
}

#[tokio::test]
async fn empty_completion_has_no_blocks() {
    for mock in [
        MockedProvider::builder()
            .respond_with_empty()
            .build()
            .unwrap(),
        MockedProvider::builder()
            .respond_with_text("")
            .build()
            .unwrap(),
    ] {
        let r = mock.complete(req("hi"), &ctx()).await.unwrap();
        assert!(r.content.is_empty());
        assert_eq!(r.text(), "");
        assert_eq!(r.finish_reason, FinishReason::Stop);
    }
}

#[tokio::test]
async fn multiple_content_blocks_keep_order() {
    let mock = MockedProvider::builder()
        .respond_with(
            MockResponse::empty()
                .with_reasoning("thinking...")
                .with_text("Let me check. ")
                .with_tool_call(MockToolCall::new("c1", "a"))
                .with_text("Done."),
        )
        .build()
        .unwrap();
    let r = mock.complete(req("x"), &ctx()).await.unwrap();
    assert_eq!(r.content.len(), 4);
    assert!(matches!(&r.content[0], ContentBlock::Reasoning { text, .. } if text == "thinking..."));
    assert!(matches!(&r.content[1], ContentBlock::Text { text } if text == "Let me check. "));
    assert!(matches!(&r.content[2], ContentBlock::ToolCall { name, .. } if name == "a"));
    assert!(matches!(&r.content[3], ContentBlock::Text { text } if text == "Done."));
}

#[tokio::test]
async fn single_and_multiple_tool_calls_with_stable_ids() {
    let mock = MockedProvider::builder()
        .scenario()
        .respond_with_tool_calls([
            MockToolCall::new("call-1", "get_weather").arguments(json!({"city": "Singapore"}))
        ])
        .scenario()
        .respond_with_tool_calls([
            MockToolCall::new("call-a", "read_file").arguments(json!({"path": "a.txt"})),
            MockToolCall::new("call-b", "read_file").arguments(json!({"path": "b.txt"})),
            MockToolCall::new("call-c", "list_dir"),
        ])
        .build()
        .unwrap();

    let one = mock.complete(req("x"), &ctx()).await.unwrap();
    assert_eq!(one.finish_reason, FinishReason::ToolCalls);
    assert_eq!(one.raw_finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!(
        one.tool_calls(),
        vec![("call-1", "get_weather", &json!({"city": "Singapore"}))]
    );

    let many = mock.complete(req("x"), &ctx()).await.unwrap();
    let calls = many.tool_calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].0, "call-a");
    assert_eq!(calls[1].2, &json!({"path": "b.txt"}));
    assert_eq!(calls[2], ("call-c", "list_dir", &json!({})));
}

#[tokio::test]
async fn mixed_text_and_tool_calls() {
    let mock = MockedProvider::builder()
        .respond_with(
            MockResponse::text("I'll look that up.")
                .with_tool_call(MockToolCall::new("c1", "search").arguments(json!({"q": "rust"}))),
        )
        .build()
        .unwrap();
    let r = mock.complete(req("x"), &ctx()).await.unwrap();
    assert_eq!(r.text(), "I'll look that up.");
    assert_eq!(r.tool_calls().len(), 1);
    assert_eq!(r.finish_reason, FinishReason::ToolCalls);
}

#[tokio::test]
async fn invalid_tool_arguments_fail_like_a_real_adapter() {
    let mock = MockedProvider::builder()
        .respond_with_tool_calls([MockToolCall::new("c1", "t").raw_arguments("{\"city\": ")])
        .build()
        .unwrap();
    let e = mock.complete(req("x"), &ctx()).await.unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::ResponseParse);
    assert_eq!(e.provider(), Some("mock"));
    // The failure is recorded as the invocation's outcome.
    assert!(mock.last_invocation().unwrap().error().is_some());

    // Blank raw arguments behave like the accumulator: an empty object.
    let blank = MockedProvider::builder()
        .respond_with_tool_calls([MockToolCall::new("c1", "t").raw_arguments("  ")])
        .build()
        .unwrap();
    let r = blank.complete(req("x"), &ctx()).await.unwrap();
    assert_eq!(r.tool_calls()[0].2, &json!({}));
}

#[tokio::test]
async fn structured_output_is_json_text() {
    let mock = MockedProvider::builder()
        .respond_with_json(json!({"answer": 42, "tags": ["a", "b"]}))
        .build()
        .unwrap();
    let mut request = req("x");
    request.response_format = ResponseFormat::JsonSchema {
        name: "answer".into(),
        schema: json!({"type": "object"}),
        strict: true,
    };
    let r = mock.complete(request, &ctx()).await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&r.text()).unwrap();
    assert_eq!(parsed, json!({"answer": 42, "tags": ["a", "b"]}));
}

#[tokio::test]
async fn provider_and_response_metadata_merge() {
    let mock = MockedProvider::builder()
        .provider_metadata("region", json!("eu"))
        .provider_metadata("tier", json!("free"))
        .respond_with(
            MockResponse::text("x")
                .metadata("tier", json!("pro"))
                .metadata("extra", json!({"k": 1}))
                .response_id("resp-fixed")
                .request_id("req-fixed")
                .served_model("mock-model-2025"),
        )
        .build()
        .unwrap();
    let r = mock.complete(req("x"), &ctx()).await.unwrap();
    assert_eq!(r.provider_metadata["region"], "eu");
    assert_eq!(
        r.provider_metadata["tier"], "pro",
        "response overrides default"
    );
    assert_eq!(r.provider_metadata["extra"], json!({"k": 1}));
    assert_eq!(r.id.as_deref(), Some("resp-fixed"));
    assert_eq!(r.request_id.as_deref(), Some("req-fixed"));
    assert_eq!(r.model, "mock-model-2025");
}

#[tokio::test]
async fn usage_reported_default_and_absent() {
    let mock = MockedProvider::builder()
        .scenario()
        .respond_with_text("default usage")
        .scenario()
        .respond_with(MockResponse::text("custom").usage(Usage {
            cache_read_tokens: Some(3),
            ..Usage::reported(100, 20)
        }))
        .scenario()
        .respond_with(MockResponse::text("none").no_usage())
        .build()
        .unwrap();
    let a = mock.complete(req("x"), &ctx()).await.unwrap();
    assert_eq!(a.usage, Some(Usage::reported(10, 5)));
    let b = mock.complete(req("x"), &ctx()).await.unwrap();
    let u = b.usage.unwrap();
    assert_eq!(
        (u.input_tokens, u.output_tokens, u.total_tokens),
        (100, 20, 120)
    );
    assert_eq!(u.cache_read_tokens, Some(3));
    assert_eq!(u.source, UsageSource::Reported);
    let c = mock.complete(req("x"), &ctx()).await.unwrap();
    assert_eq!(c.usage, None);

    let none_by_default = MockedProvider::builder()
        .without_default_usage()
        .respond_with_text("x")
        .build()
        .unwrap();
    assert_eq!(
        none_by_default
            .complete(req("x"), &ctx())
            .await
            .unwrap()
            .usage,
        None
    );
}

#[tokio::test]
async fn every_finish_reason_is_expressible() {
    for reason in [
        FinishReason::Stop,
        FinishReason::Length,
        FinishReason::ToolCalls,
        FinishReason::ContentFilter,
        FinishReason::Refusal,
        FinishReason::Other,
    ] {
        let mock = MockedProvider::builder()
            .respond_with(MockResponse::text("x").finish_reason(reason))
            .build()
            .unwrap();
        let r = mock.complete(req("x"), &ctx()).await.unwrap();
        assert_eq!(r.finish_reason, reason);
    }
    let mock = MockedProvider::builder()
        .respond_with(
            MockResponse::text("x")
                .finish_reason(FinishReason::Other)
                .raw_finish_reason("pause_turn"),
        )
        .build()
        .unwrap();
    let r = mock.complete(req("x"), &ctx()).await.unwrap();
    assert_eq!(r.raw_finish_reason.as_deref(), Some("pause_turn"));
}

#[tokio::test]
async fn model_metadata_and_listing_come_from_config() {
    let custom = ModelInfo {
        id: ModelId::new("big").unwrap(),
        provider_id: ProviderId::new("p1").unwrap(),
        display_name: "The Big One".into(),
        capabilities: ModelCapabilities {
            context_window: 1_000_000,
            max_output_tokens: Some(64_000),
            tool_calling: true,
            streaming: true,
            image_input: true,
            reasoning: true,
            structured_output: true,
            provider_specific: Default::default(),
        },
    };
    let mock = MockedProvider::builder()
        .id("p1")
        .model("small")
        .context_window(8_000)
        .max_output_tokens(2_000)
        .model_info(custom.clone())
        .respond_with_text("x")
        .build()
        .unwrap();
    assert_eq!(mock.id().as_str(), "p1");
    let models = mock.list_models(&ctx()).await.unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id.as_str(), "small");
    assert_eq!(models[0].provider_id.as_str(), "p1");
    assert_eq!(models[0].capabilities.context_window, 8_000);
    assert_eq!(models[0].capabilities.max_output_tokens, Some(2_000));
    assert_eq!(
        mock.model_metadata(&custom.id, &ctx()).await.unwrap(),
        custom
    );
    let e = mock
        .model_metadata(&ModelId::new("nope").unwrap(), &ctx())
        .await
        .unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::ModelNotFound);
}

#[test]
fn build_reports_misconfiguration_without_panicking() {
    let e = MockedProvider::builder().id("bad id!").build().unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::Configuration);

    let e = MockedProvider::builder().scenario().build().unwrap_err();
    assert!(e.to_string().contains("no response"), "{e}");

    let e = MockedProvider::builder()
        .scenario()
        .times(0)
        .respond_with_text("x")
        .build()
        .unwrap_err();
    assert!(e.to_string().contains("times(0)"), "{e}");

    let e = MockedProvider::builder()
        .model("m")
        .model("m")
        .build()
        .unwrap_err();
    assert!(e.to_string().contains("twice"), "{e}");

    let mismatched = ModelInfo {
        id: ModelId::new("m").unwrap(),
        provider_id: ProviderId::new("other").unwrap(),
        display_name: "m".into(),
        capabilities: ModelCapabilities {
            context_window: 10,
            max_output_tokens: None,
            tool_calling: false,
            streaming: false,
            image_input: false,
            reasoning: false,
            structured_output: false,
            provider_specific: Default::default(),
        },
    };
    let e = MockedProvider::builder()
        .model_info(mismatched)
        .build()
        .unwrap_err();
    assert!(e.to_string().contains("provider_id"), "{e}");
}

fn tool() -> ToolDefinition {
    ToolDefinition::new("t", "a tool", json!({"type": "object"}))
}

#[tokio::test]
async fn unsupported_capabilities_behave_like_a_real_provider() {
    let mock = MockedProvider::builder()
        .tool_calling(false)
        .structured_output(false)
        .image_input(false)
        .reasoning(false)
        .streaming(false)
        .scenario()
        .repeat_forever()
        .respond_with_text("ok")
        .build()
        .unwrap();

    let capability_of = |e: craft_provider::ProviderError| match e.kind() {
        ProviderErrorKind::Unsupported { capability } => capability.clone(),
        other => panic!("expected Unsupported, got {other:?}"),
    };

    let mut r = req("x");
    r.tools = vec![tool()];
    assert_eq!(
        capability_of(mock.complete(r, &ctx()).await.unwrap_err()),
        "tool_calling"
    );

    let mut r = req("x");
    r.response_format = ResponseFormat::JsonSchema {
        name: "s".into(),
        schema: json!({}),
        strict: false,
    };
    assert_eq!(
        capability_of(mock.complete(r, &ctx()).await.unwrap_err()),
        "structured_output"
    );

    let mut r = req("x");
    r.messages.push(Message {
        role: craft_provider::Role::User,
        content: vec![ContentBlock::Image {
            source: ImageSource::Reference {
                uri: "https://example.invalid/x.png".into(),
            },
        }],
    });
    assert_eq!(
        capability_of(mock.complete(r, &ctx()).await.unwrap_err()),
        "image_input"
    );

    let mut r = req("x");
    r.params.reasoning_effort = Some(ReasoningEffort::High);
    assert_eq!(
        capability_of(mock.complete(r, &ctx()).await.unwrap_err()),
        "reasoning"
    );

    assert_eq!(
        capability_of(mock.stream(req("x"), &ctx()).await.unwrap_err()),
        "streaming"
    );

    // Rejected calls are recorded and consume no scenario.
    let invs = mock.invocations();
    assert_eq!(invs.len(), 5);
    assert!(
        invs.iter()
            .all(|i| i.scenario == ScenarioSelection::Rejected)
    );
    assert!(mock.scenario_status()[0].consumed == 0);

    // A plain request still works.
    assert_eq!(mock.complete(req("x"), &ctx()).await.unwrap().text(), "ok");
    assert!(!mock.capabilities().tool_calling);
}

#[tokio::test]
async fn invalid_requests_are_rejected_like_adapters_do() {
    let mock = MockedProvider::builder()
        .respond_with_text("ok")
        .build()
        .unwrap();
    let empty = ChatRequest::new(model(), vec![]);
    let e = mock.complete(empty, &ctx()).await.unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::InvalidRequest);
    assert_eq!(mock.invocation_count(), 1);
}

#[tokio::test]
async fn strict_models_and_lenient_default() {
    let lenient = MockedProvider::builder()
        .respond_with_text("ok")
        .build()
        .unwrap();
    let other = ChatRequest::new(ModelId::new("anything").unwrap(), vec![Message::user("x")]);
    assert!(lenient.complete(other.clone(), &ctx()).await.is_ok());

    let strict = MockedProvider::builder()
        .strict_models()
        .respond_with_text("ok")
        .build()
        .unwrap();
    let e = strict.complete(other, &ctx()).await.unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::ModelNotFound);
    assert!(strict.complete(req("x"), &ctx()).await.is_ok());
}

#[tokio::test]
async fn context_window_enforcement_is_opt_in() {
    let big = "x".repeat(4_000); // ~1000 tokens
    let off = MockedProvider::builder()
        .context_window(100)
        .respond_with_text("ok")
        .build()
        .unwrap();
    assert!(off.complete(req(&big), &ctx()).await.is_ok());

    let on = MockedProvider::builder()
        .context_window(100)
        .enforce_context_window()
        .respond_with_text("ok")
        .build()
        .unwrap();
    let e = on.complete(req(&big), &ctx()).await.unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::ContextLengthExceeded);
    assert!(!e.is_retryable());
    assert!(on.complete(req("short"), &ctx()).await.is_ok());
}

#[tokio::test]
async fn generation_defaults_are_recorded_as_effective_params() {
    let mock = MockedProvider::builder()
        .default_temperature(0.2)
        .default_params(GenerationParams {
            temperature: Some(0.2),
            max_tokens: Some(512),
            ..GenerationParams::default()
        })
        .respond_with_text("ok")
        .build()
        .unwrap();
    let mut r = req("x");
    r.params.temperature = Some(0.9);
    mock.complete(r, &ctx()).await.unwrap();
    let inv = mock.last_invocation().unwrap();
    assert_eq!(inv.request.params.temperature, Some(0.9));
    assert_eq!(inv.effective_params.temperature, Some(0.9));
    assert_eq!(inv.effective_params.max_tokens, Some(512));
}

#[tokio::test(start_paused = true)]
async fn latency_is_virtual_and_interruptible() {
    let mock = MockedProvider::builder()
        .respond_with(MockResponse::text("slow").latency(std::time::Duration::from_secs(30)))
        .build()
        .unwrap();
    let start = tokio::time::Instant::now();
    let r = mock.complete(req("x"), &ctx()).await.unwrap();
    assert_eq!(r.text(), "slow");
    assert!(start.elapsed() >= std::time::Duration::from_secs(30));

    // Cancellation interrupts latency promptly and is recorded.
    let c = ctx();
    let token = c.cancel.clone();
    let m2 = mock.clone();
    let call = tokio::spawn(async move { m2.complete(req("x"), &c).await });
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    token.cancel();
    let e = call.await.unwrap().unwrap_err();
    assert!(e.is_cancelled());
    assert!(
        mock.last_invocation()
            .unwrap()
            .error()
            .unwrap()
            .is_cancelled()
    );

    // A deadline shorter than the latency yields Timeout.
    let c = ctx().with_timeout(std::time::Duration::from_secs(5));
    let e = mock.complete(req("x"), &c).await.unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::Timeout);
}

#[tokio::test]
async fn pre_cancelled_context_is_recorded_without_consuming_a_scenario() {
    let mock = MockedProvider::builder()
        .scenario()
        .respond_with_text("never delivered")
        .build()
        .unwrap();
    let c = ctx();
    c.cancel.cancel();
    let e = mock.complete(req("x"), &c).await.unwrap_err();
    assert!(e.is_cancelled());
    assert_eq!(mock.invocation_count(), 1);
    assert_eq!(mock.scenario_status()[0].consumed, 0);
    assert!(
        mock.complete(req("x"), &ctx()).await.is_ok(),
        "scenario survives the cancelled call"
    );
}

#[tokio::test]
async fn fail_with_is_a_failure_before_any_response() {
    let mock = MockedProvider::builder()
        .fail_with(MockError::Authentication)
        .build()
        .unwrap();
    let e = mock.complete(req("x"), &ctx()).await.unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::Authentication);
    let e = mock.stream(req("x"), &ctx()).await.unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::Authentication);
}
