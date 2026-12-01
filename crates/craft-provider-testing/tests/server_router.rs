//! The real `ProviderRouter` (retry, fallback) driving real adapters over real sockets
//! against `MockedProviderServer`s (PRD 03 §8.6: production HTTP transport end to end).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod server_support;

use std::sync::Arc;
use std::time::Duration;

use craft_config::JitterMode;
use craft_domain::names::ProviderId;
use craft_observability::RetryPolicy;
use craft_provider::{
    AnthropicProvider, CallContext, FallbackTarget, FinishReason, OpenAiCompatibleProvider,
    Provider, ProviderBinding, ProviderErrorKind, ProviderRegistry, ProviderRouter, StreamEvent,
};
use craft_provider_testing::server::emulation::{ApiError, Reply, StreamOptions};
use craft_provider_testing::server::{MockedProviderServer, MockedProviderServerBuilder};
use futures::StreamExt;
use server_support::{KEY, chat_request, transport, within};

fn pid(s: &str) -> ProviderId {
    ProviderId::new(s).unwrap()
}

fn fast_retry(attempts: u32) -> RetryPolicy {
    RetryPolicy::new(attempts)
        .with_backoff(Duration::from_millis(10), Duration::from_millis(40))
        .with_jitter(JitterMode::None)
}

fn openai_server() -> MockedProviderServerBuilder {
    MockedProviderServer::builder()
        .openai()
        .require_api_key(KEY)
}

fn anthropic_server() -> MockedProviderServerBuilder {
    MockedProviderServer::builder()
        .anthropic()
        .require_api_key(KEY)
}

fn openai(id: &str, server: &MockedProviderServer, key: &str) -> Arc<OpenAiCompatibleProvider> {
    Arc::new(
        OpenAiCompatibleProvider::builder()
            .id(id)
            .api_key(key)
            .base_url(server.openai_base_url())
            .transport(transport())
            .build()
            .unwrap(),
    )
}

fn anthropic(id: &str, server: &MockedProviderServer) -> Arc<AnthropicProvider> {
    Arc::new(
        AnthropicProvider::builder()
            .id(id)
            .api_key(KEY)
            .base_url(server.anthropic_base_url())
            .transport(transport())
            .build()
            .unwrap(),
    )
}

fn router(
    providers: Vec<Arc<dyn craft_provider::Provider>>,
    primary: &str,
    fallbacks: &[&str],
    attempts: u32,
) -> ProviderRouter {
    router_with(providers, primary, fallbacks, fast_retry(attempts))
}

fn router_with(
    providers: Vec<Arc<dyn craft_provider::Provider>>,
    primary: &str,
    fallbacks: &[&str],
    retry: RetryPolicy,
) -> ProviderRouter {
    let registry = Arc::new(ProviderRegistry::new());
    for p in providers {
        registry.register(p).unwrap();
    }
    ProviderRouter::builder(registry)
        .retry_policy(retry)
        .default_binding(ProviderBinding::new(pid(primary)))
        .fallback_chain(
            fallbacks
                .iter()
                .map(|f| FallbackTarget::new(pid(f)))
                .collect(),
        )
        .build()
        .unwrap()
}

#[tokio::test]
async fn router_retries_a_429_from_the_server_then_succeeds() {
    let server = openai_server()
        .respond_with_error(ApiError::rate_limited())
        .respond_with_text("recovered")
        .build()
        .await
        .unwrap();
    let router = router(
        vec![openai("openai-mock", &server, KEY)],
        "openai-mock",
        &[],
        3,
    );

    let r = within(router.complete(chat_request("hi"), &CallContext::new()))
        .await
        .unwrap();
    assert_eq!(r.text(), "recovered");
    assert_eq!(r.provider_metadata["routed_attempt"], 2);
    server.assert_request_count(2);
    server.assert_all_expectations_matched();
    // The router stamped nothing on the wire that the server did not see: both attempts
    // were the same logical request.
    let first = server.request(0).request().unwrap().json_body().unwrap();
    let second = server.request(1).request().unwrap().json_body().unwrap();
    assert_eq!(first, second);
    server.shutdown().await;
}

#[tokio::test]
async fn router_honours_retry_after_from_the_wire() {
    let server = openai_server()
        .respond_with_error(ApiError::rate_limited().retry_after(Duration::from_secs(1)))
        .respond_with_text("after the wait")
        .build()
        .await
        .unwrap();
    // Backoff may grow to 5 s, so the server's 1 s `retry-after` is not capped away.
    let policy = RetryPolicy::new(3)
        .with_backoff(Duration::from_millis(10), Duration::from_secs(5))
        .with_jitter(JitterMode::None);
    let router = router_with(
        vec![openai("openai-mock", &server, KEY)],
        "openai-mock",
        &[],
        policy,
    );
    let started = std::time::Instant::now();
    let r = within(router.complete(chat_request("hi"), &CallContext::new()))
        .await
        .unwrap();
    assert_eq!(r.text(), "after the wait");
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "waited for retry-after"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn router_falls_back_from_an_openai_server_to_an_anthropic_server() {
    let primary = openai_server()
        .respond_with_error(ApiError::server(503))
        .repeat_last_answer()
        .build()
        .await
        .unwrap();
    let backup = anthropic_server()
        .respond_with_text("from the backup provider")
        .build()
        .await
        .unwrap();
    let router = router(
        vec![
            openai("openai-mock", &primary, KEY),
            anthropic("anthropic-mock", &backup),
        ],
        "openai-mock",
        &["anthropic-mock"],
        2,
    );
    let r = within(router.complete(chat_request("hi"), &CallContext::new()))
        .await
        .unwrap();
    assert_eq!(r.text(), "from the backup provider");
    assert_eq!(r.provider_metadata["routed_provider"], "anthropic-mock");
    primary.assert_request_count(2); // all retries used first
    backup.assert_request_count(1);
    backup
        .request(0)
        .assert_path("/v1/messages")
        .assert_api_key("x-api-key", KEY);
    primary.shutdown().await;
    backup.shutdown().await;
}

#[tokio::test]
async fn authentication_failures_are_neither_retried_nor_fallen_back() {
    let primary = openai_server()
        .respond_with_text("unused")
        .build()
        .await
        .unwrap();
    let backup = anthropic_server()
        .respond_with_text("unused")
        .build()
        .await
        .unwrap();
    let router = router(
        vec![
            openai("openai-mock", &primary, "wrong-key"),
            anthropic("anthropic-mock", &backup),
        ],
        "openai-mock",
        &["anthropic-mock"],
        3,
    );
    let e = within(router.complete(chat_request("hi"), &CallContext::new()))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::Authentication);
    primary.assert_request_count(1);
    backup.assert_request_count(0);
    primary.shutdown().await;
    backup.shutdown().await;
}

#[tokio::test]
async fn router_retries_a_stream_that_fails_before_its_first_event() {
    let server = openai_server()
        .respond_with_error(ApiError::server(503))
        .stream_reply_with(
            Reply::text("streamed after retry"),
            StreamOptions::new().chunk_size(6),
        )
        .build()
        .await
        .unwrap();
    let router = router(
        vec![openai("openai-mock", &server, KEY)],
        "openai-mock",
        &[],
        3,
    );
    let stream = within(router.stream(chat_request("hi"), &CallContext::new()))
        .await
        .unwrap();
    let r = within(stream.collect_response()).await.unwrap();
    assert_eq!(r.text(), "streamed after retry");
    server.assert_request_count(2);
    server.shutdown().await;
}

#[tokio::test]
async fn a_failure_after_the_first_event_is_surfaced_not_retried() {
    let server = anthropic_server()
        .stream_reply_with(
            Reply::text("one two three"),
            StreamOptions::new().chunk_size(3).abort_after(5),
        )
        .respond_with_text("never reached")
        .build()
        .await
        .unwrap();
    let router = router(
        vec![anthropic("anthropic-mock", &server)],
        "anthropic-mock",
        &[],
        3,
    );
    let mut stream = within(router.stream(chat_request("hi"), &CallContext::new()))
        .await
        .unwrap();
    let mut saw_event = false;
    let err = loop {
        match within(stream.next()).await {
            Some(Ok(StreamEvent::TextDelta { .. })) => saw_event = true,
            Some(Ok(_)) => {}
            Some(Err(e)) => break e,
            None => panic!("expected an error item"),
        }
    };
    assert!(saw_event);
    assert!(err.is_retryable(), "{err:?}");
    server.assert_request_count(1);
    server.shutdown().await;
}

#[tokio::test]
async fn the_router_works_against_a_tool_calling_conversation() {
    use craft_provider::{ContentBlock, Message};
    use craft_provider_testing::server::emulation::ToolCall;
    let server = openai_server()
        .respond_with_tool_calls([ToolCall::new("call_1", "get_weather")
            .arguments(serde_json::json!({"city": "Singapore"}))])
        .respond_with_text("It is 31 degrees.")
        .build()
        .await
        .unwrap();
    let router = router(
        vec![openai("openai-mock", &server, KEY)],
        "openai-mock",
        &[],
        2,
    );
    let first = within(router.complete(chat_request("weather?"), &CallContext::new()))
        .await
        .unwrap();
    assert_eq!(first.finish_reason, FinishReason::ToolCalls);

    let mut turn2 = chat_request("weather?");
    turn2
        .messages
        .push(Message::assistant_blocks(first.content.clone()));
    turn2
        .messages
        .push(Message::tool_results(vec![ContentBlock::tool_result(
            "call_1",
            "31C, humid",
        )]));
    let second = within(router.complete(turn2, &CallContext::new()))
        .await
        .unwrap();
    assert_eq!(second.text(), "It is 31 degrees.");
    server
        .request(1)
        .assert_messages_contain("tool", "31C, humid");
    server.shutdown().await;
}
