//! The complete example from `docs/development/provider-testing.md`
//! ("MockedTransport + common building blocks"). Keep both in sync: this file is what
//! guarantees the documented example compiles and passes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use craft_domain::names::ModelId;
use craft_provider::{
    CallContext, ChatRequest, Message, OpenAiCompatibleProvider, Provider, ProviderErrorKind,
};
use craft_provider_testing::common::{RequestMatcher, ResponseSequence, ResponseSpec};
use craft_provider_testing::transport::MockedTransport;
use serde_json::json;

const DUMMY_KEY: &str = "dummy-api-key-for-tests";

fn completion(text: &str) -> serde_json::Value {
    json!({
        "id": "chatcmpl-1", "model": "mock-model",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": text},
                     "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}
    })
}

#[tokio::test(start_paused = true)] // virtual time: the 2 s delay below costs nothing
async fn adapter_retries_scenario_with_a_mocked_transport() {
    // 1. Describe the provider's side of the conversation.
    let transport = MockedTransport::builder()
        .redact_secret(DUMMY_KEY) // scrub the key from any diagnostic
        .expect_request()
        .method("POST")
        .path("/v1/chat/completions")
        .header("authorization", format!("Bearer {DUMMY_KEY}"))
        .json_body_contains(json!({"model": "mock-model", "messages": [{"role": "user"}]}))
        .respond_with_sequence(ResponseSequence::new([
            // first attempt is throttled ...
            ResponseSpec::json(429, json!({"error": {"message": "slow down"}}))
                .with_header("retry-after", "1"),
            // ... the second succeeds, after a (virtual) delay.
            ResponseSpec::json(200, completion("Hello!")).delayed(Duration::from_secs(2)),
        ]))
        .expect_request()
        .method("GET")
        .path("/v1/models")
        .at_most(1)
        .respond_with_json(200, json!({"data": []}))
        .build();

    // 2. Hand a clone to the production adapter; keep one for inspection.
    let provider = OpenAiCompatibleProvider::builder()
        .api_key(DUMMY_KEY)
        .transport(Arc::new(transport.clone()))
        .build()
        .unwrap();
    let request = || {
        ChatRequest::new(
            ModelId::new("mock-model").unwrap(),
            vec![Message::user("hi")],
        )
    };

    // 3. Exercise it.
    let first = provider
        .complete(request(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(
        first.kind(),
        ProviderErrorKind::RateLimited { .. }
    ));
    assert_eq!(first.retry_after(), Some(Duration::from_secs(1)));
    let second = provider
        .complete(request(), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(second.text(), "Hello!");

    // 4. Assert what the adapter actually sent.
    transport.assert_request_count(2);
    transport.assert_all_expectations_matched(); // `/v1/models` had `at_most(1)`
    transport.assert_no_mock_errors();
    transport.assert_request_matches(
        1,
        &RequestMatcher::new()
            .header_present("authorization")
            .json_pointer("/messages/0/content", json!("hi")),
    );
    // The key is available explicitly, and never in Debug/diagnostics.
    let sent = transport.last_request().unwrap();
    assert_eq!(
        sent.header("authorization").unwrap().expose(),
        format!("Bearer {DUMMY_KEY}")
    );
    assert!(!format!("{sent:?}").contains(DUMMY_KEY));
}
