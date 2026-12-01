//! Request recording, inspection, assertions, diagnostics privacy and redaction.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use craft_domain::names::ModelId;
use craft_observability::Redactor;
use craft_provider::{
    CallContext, ChatRequest, ContentBlock, Message, Provider, ResponseFormat, RouteHints,
    ToolChoice, ToolDefinition,
};
use craft_provider_testing::provider::{InvocationOutcome, MockedProvider, ScenarioSelection};
use serde_json::json;

fn req(text: &str) -> ChatRequest {
    ChatRequest::new(
        ModelId::new("mock-model").unwrap(),
        vec![Message::user(text)],
    )
}

#[tokio::test]
async fn every_field_of_an_invocation_is_recorded() {
    let mock = MockedProvider::builder()
        .id("rec")
        .default_temperature(0.3)
        .respond_with_text("ok")
        .build()
        .unwrap();
    let mut r = req("first");
    r.system = Some("be brief".into());
    r.messages.push(Message::assistant("sure"));
    r.messages.push(Message::user("second"));
    r.tools = vec![ToolDefinition::new(
        "get_weather",
        "w",
        json!({"type": "object"}),
    )];
    r.tool_choice = ToolChoice::Required;
    r.params.max_tokens = Some(99);
    r.response_format = ResponseFormat::Text;
    r.metadata.insert("session".into(), json!("s-1"));

    let ctx = CallContext::new()
        .with_invocation_id("inv-1")
        .with_correlation_id("corr-1")
        .with_trace_id("trace-1")
        .with_timeout(std::time::Duration::from_secs(60));
    mock.complete(r.clone(), &ctx).await.unwrap();
    let _ = mock
        .stream(req("streamed"), &CallContext::new())
        .await
        .unwrap();

    let invs = mock.invocations();
    assert_eq!(invs.len(), 2);
    let inv = &invs[0];
    assert_eq!(inv.index, 0);
    assert_eq!(inv.provider_id.as_str(), "rec");
    assert_eq!(inv.model.as_str(), "mock-model");
    assert!(!inv.streaming);
    assert_eq!(inv.request, r);
    assert_eq!(inv.request.messages.len(), 3);
    assert_eq!(inv.tool_names(), ["get_weather"]);
    assert_eq!(inv.request.tool_choice, ToolChoice::Required);
    assert_eq!(inv.effective_params.max_tokens, Some(99));
    assert_eq!(inv.effective_params.temperature, Some(0.3));
    assert_eq!(inv.context.invocation_id.as_deref(), Some("inv-1"));
    assert_eq!(inv.context.correlation_id.as_deref(), Some("corr-1"));
    assert_eq!(inv.context.trace_id.as_deref(), Some("trace-1"));
    assert!(inv.context.had_deadline);
    assert_eq!(inv.context.route, RouteHints::default());
    assert_eq!(inv.last_user_text().as_deref(), Some("second"));
    assert!(matches!(inv.outcome, InvocationOutcome::Response(_)));
    assert_eq!(inv.response().unwrap().text(), "ok");
    assert_eq!(inv.scenario, ScenarioSelection::Fallback);
    assert!(invs[1].streaming);
}

#[tokio::test]
async fn inspection_api() {
    let mock = MockedProvider::builder()
        .respond_with_text("ok")
        .build()
        .unwrap();
    assert!(mock.last_invocation().is_none());
    mock.assert_not_called();
    assert!(mock.check_called().is_err());
    for i in 0..3 {
        mock.complete(req(&format!("m{i}")), &CallContext::new())
            .await
            .unwrap();
    }
    assert_eq!(mock.invocation_count(), 3);
    assert_eq!(
        mock.last_invocation().unwrap().last_user_text().as_deref(),
        Some("m2")
    );
    assert_eq!(
        mock.invocation(1).unwrap().last_user_text().as_deref(),
        Some("m1")
    );
    mock.assert_called();
    mock.clear();
    assert_eq!(mock.invocation_count(), 0);
}

#[tokio::test]
async fn clones_share_state() {
    let mock = MockedProvider::builder()
        .respond_with_text("ok")
        .build()
        .unwrap();
    let handed_to_runtime: Arc<dyn Provider> = Arc::new(mock.clone());
    handed_to_runtime
        .complete(req("via clone"), &CallContext::new())
        .await
        .unwrap();
    mock.assert_invocation_count(1);
    mock.clone().clear();
    mock.assert_invocation_count(0);
}

#[tokio::test]
async fn check_methods_return_structured_errors_and_assert_methods_panic() {
    let mock = MockedProvider::builder()
        .scenario()
        .label("unused")
        .respond_with_text("x")
        .build()
        .unwrap();
    mock.complete(req("private words"), &CallContext::new())
        .await
        .unwrap();

    let e = mock.check_invocation_count(5).unwrap_err();
    assert!(e.expectation.contains("expected 5"));
    assert!(e.observed.contains("1 invocations"));

    let e = mock
        .check_invocation(0, "was streaming", |i| i.streaming)
        .unwrap_err();
    assert!(e.expectation.contains("was streaming"));
    let e = mock.check_invocation(9, "exists", |_| true).unwrap_err();
    assert!(e.observed.contains("not recorded"));
    assert!(mock.check_all_scenarios_consumed().is_ok());

    let mock2 = MockedProvider::builder()
        .scenario()
        .label("never used")
        .respond_with_text("x")
        .build()
        .unwrap();
    let e = mock2.check_all_scenarios_consumed().unwrap_err();
    assert!(e.observed.contains("never used"), "{e}");

    // Panicking helpers panic with the structured message, content-free.
    let panic = catch_unwind(AssertUnwindSafe(|| mock.assert_invocation_count(7))).unwrap_err();
    let msg = panic.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(msg.contains("expected 7"), "{msg}");
    assert!(!msg.contains("private words"), "{msg}");
    assert!(catch_unwind(AssertUnwindSafe(|| mock.assert_not_called())).is_err());
}

#[tokio::test]
async fn diagnostics_do_not_print_prompt_content_by_default() {
    let mock = MockedProvider::builder()
        .respond_with_text("assistant reply")
        .build()
        .unwrap();
    let mut r = req("the launch code is swordfish");
    r.system = Some("system secret rules".into());
    r.messages
        .push(Message::tool_results(vec![ContentBlock::tool_result(
            "c1",
            "tool output with hunter2",
        )]));
    mock.complete(r, &CallContext::new()).await.unwrap();

    let inv = mock.last_invocation().unwrap();
    for text in [
        format!("{inv:?}"),
        inv.display().to_string(),
        mock.diagnostics().to_string(),
        format!("{mock:?}"),
    ] {
        for needle in ["swordfish", "system secret", "hunter2", "assistant reply"] {
            assert!(!text.contains(needle), "{needle} leaked in {text}");
        }
        assert!(!text.is_empty());
    }
    // Structure is still useful.
    let d = mock.diagnostics().to_string();
    assert!(d.contains("messages=[user,tool]"), "{d}");
    assert!(d.contains("scenario=fallback"), "{d}");
    assert!(d.contains("response(finish=Stop"), "{d}");

    // Opt-in shows content.
    let d = mock.diagnostics().with_content().to_string();
    assert!(d.contains("swordfish") && d.contains("system secret rules") && d.contains("hunter2"));
}

#[tokio::test]
async fn opt_in_content_is_redacted_and_truncated() {
    let redactor = Arc::new(Redactor::new().unwrap());
    assert!(redactor.register_secret("correct-horse-battery-staple"));
    let mock = MockedProvider::builder()
        .redactor(redactor)
        .respond_with_text("ok")
        .build()
        .unwrap();

    // Built from parts so no secret-shaped literal appears in the source.
    let token = format!(
        "{}{}",
        "sk-ant-api03-", "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789"
    );
    let long = "z".repeat(1000);
    let mut r = req(&format!(
        "password is correct-horse-battery-staple and key {token} {long}"
    ));
    r.messages
        .push(Message::assistant_blocks(vec![ContentBlock::tool_call(
            "c1",
            "login",
            json!({"api_key": "super-secret-value-123", "user": "ann"}),
        )]));
    mock.complete(r, &CallContext::new()).await.unwrap();

    let out = mock.diagnostics().with_content().to_string();
    assert!(!out.contains("correct-horse-battery-staple"), "{out}");
    assert!(!out.contains(&token), "{out}");
    assert!(!out.contains("super-secret-value-123"), "{out}");
    assert!(out.contains("ann"), "non-sensitive data stays: {out}");
    assert!(!out.contains(&long), "long blocks are truncated");
    assert!(out.contains('…'));

    // Same via the single-invocation adapter with the default redactor.
    let one = mock
        .last_invocation()
        .unwrap()
        .display()
        .with_content()
        .to_string();
    assert!(!one.contains("correct-horse-battery-staple") || one.contains("correct-horse"));
    assert!(!one.contains(&token), "{one}");
}

#[tokio::test]
async fn provider_errors_do_not_echo_request_content() {
    let mock = MockedProvider::builder()
        .fail_with(craft_provider_testing::provider::MockError::InvalidRequest)
        .build()
        .unwrap();
    let e = mock
        .complete(req("do not log me"), &CallContext::new())
        .await
        .unwrap_err();
    assert!(!format!("{e} {e:?}").contains("do not log me"));
    let d = mock.diagnostics().to_string();
    assert!(!d.contains("do not log me"));
    assert!(d.contains("error(invalid_request)"), "{d}");
}
