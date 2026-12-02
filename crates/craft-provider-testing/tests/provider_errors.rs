//! Error simulation and integration with the real `ProviderRegistry` / `ProviderRouter`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use craft_config::{CircuitBreakerConfig, JitterMode};
use craft_domain::names::{ModelId, ProviderId};
use craft_observability::{CircuitState, ManualClock, RetryPolicy};
use craft_provider::{
    CallContext, ChatRequest, FallbackTarget, FinishReason, Message, Provider, ProviderBinding,
    ProviderError, ProviderErrorKind, ProviderRegistry, ProviderRouter, ProviderRouterBuilder,
    StreamEvent, TransportError,
};
use craft_provider_testing::provider::{MockError, MockStreamChunk, MockedProvider};
use futures::StreamExt;

fn req() -> ChatRequest {
    ChatRequest::new(
        ModelId::new("mock-model").unwrap(),
        vec![Message::user("hello")],
    )
}

fn pid(s: &str) -> ProviderId {
    ProviderId::new(s).unwrap()
}

struct Case {
    error: MockError,
    label: &'static str,
    status: Option<u16>,
    retryable: bool,
}

fn cases() -> Vec<Case> {
    let c = |error, label, status, retryable| Case {
        error,
        label,
        status,
        retryable,
    };
    vec![
        c(
            MockError::Authentication,
            "authentication",
            Some(401),
            false,
        ),
        c(MockError::Authorization, "authorization", Some(403), false),
        c(
            MockError::InvalidRequest,
            "invalid_request",
            Some(400),
            false,
        ),
        c(
            MockError::RateLimited {
                retry_after: Some(Duration::from_secs(7)),
            },
            "rate_limited",
            Some(429),
            true,
        ),
        c(
            MockError::ContextLengthExceeded,
            "context_length_exceeded",
            Some(400),
            false,
        ),
        c(
            MockError::ModelNotFound,
            "model_not_found",
            Some(404),
            false,
        ),
        c(MockError::Server { status: 503 }, "server", Some(503), true),
        c(MockError::Network, "network", None, true),
        c(MockError::Timeout, "timeout", None, true),
        c(MockError::ResponseParse, "response_parse", None, false),
        c(
            MockError::StreamInterrupted,
            "stream_interrupted",
            None,
            true,
        ),
        c(MockError::Cancelled, "cancelled", None, false),
        c(
            MockError::Unsupported {
                capability: "tool_calling".into(),
            },
            "unsupported",
            None,
            false,
        ),
    ]
}

#[tokio::test]
async fn every_error_kind_maps_to_the_production_error() {
    for case in cases() {
        let mock = MockedProvider::builder()
            .id("err")
            .fail_with(case.error.clone())
            .build()
            .unwrap();
        for streaming in [false, true] {
            let e = if streaming {
                mock.stream(req(), &CallContext::new()).await.unwrap_err()
            } else {
                mock.complete(req(), &CallContext::new()).await.unwrap_err()
            };
            assert_eq!(e.kind().label(), case.label, "{:?}", case.error);
            assert_eq!(e.status(), case.status, "{:?}", case.error);
            assert_eq!(e.is_retryable(), case.retryable, "{:?}", case.error);
            assert_eq!(e.provider(), Some("err"));
            // Never leaks request content.
            assert!(!e.to_string().contains("hello"));
        }
    }
}

#[tokio::test]
async fn rate_limit_carries_retry_after_and_server_status() {
    let mock = MockedProvider::builder()
        .fail_with(MockError::RateLimited {
            retry_after: Some(Duration::from_secs(7)),
        })
        .build()
        .unwrap();
    let e = mock.complete(req(), &CallContext::new()).await.unwrap_err();
    assert_eq!(e.retry_after(), Some(Duration::from_secs(7)));
}

#[tokio::test]
async fn custom_and_transport_errors_are_used_verbatim() {
    let custom = ProviderError::server(529, "overloaded").with_request_id("req-9");
    let mock = MockedProvider::builder()
        .fail_with(MockError::custom(custom.clone()))
        .build()
        .unwrap();
    let e = mock.complete(req(), &CallContext::new()).await.unwrap_err();
    assert_eq!(e.kind(), custom.kind());
    assert_eq!(e.request_id(), Some("req-9"));
    assert_eq!(e.provider(), Some("mock"));

    let mock = MockedProvider::builder()
        .fail_with(MockError::from_transport(TransportError::Timeout(
            craft_provider::TimeoutPhase::Connect,
        )))
        .build()
        .unwrap();
    let e = mock.complete(req(), &CallContext::new()).await.unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::Timeout);
}

#[tokio::test]
async fn failures_are_recorded_with_their_kind() {
    let mock = MockedProvider::builder()
        .scenario()
        .fail_with(MockError::Authentication)
        .scenario()
        .fail_with(MockError::Network)
        .build()
        .unwrap();
    let _ = mock.complete(req(), &CallContext::new()).await;
    let _ = mock.complete(req(), &CallContext::new()).await;
    let kinds: Vec<_> = mock
        .invocations()
        .iter()
        .map(|i| i.error().unwrap().kind().label())
        .collect();
    assert_eq!(kinds, ["authentication", "network"]);
}

// --- registry and router integration ------------------------------------------------------------

fn router_over(
    mocks: &[&MockedProvider],
    retry: RetryPolicy,
    configure: impl FnOnce(ProviderRouterBuilder) -> ProviderRouterBuilder,
) -> ProviderRouter {
    let registry = Arc::new(ProviderRegistry::new());
    for m in mocks {
        registry.register(Arc::new((*m).clone())).unwrap();
    }
    configure(ProviderRouter::builder(registry).retry_policy(retry))
        .build()
        .unwrap()
}

fn retry3() -> RetryPolicy {
    RetryPolicy::new(3)
        .with_backoff(Duration::from_millis(100), Duration::from_secs(10))
        .with_jitter(JitterMode::None)
}

#[tokio::test]
async fn usable_as_arc_dyn_provider_in_the_registry() {
    let mock = MockedProvider::builder()
        .id("reg")
        .respond_with_text("via registry")
        .build()
        .unwrap();
    let registry = ProviderRegistry::new();
    registry.register(Arc::new(mock.clone())).unwrap();
    let p: Arc<dyn Provider> = registry.require(&pid("reg")).unwrap();
    let r = p.complete(req(), &CallContext::new()).await.unwrap();
    assert_eq!(r.text(), "via registry");
    // The clone handed to the registry shares state with the original.
    mock.assert_invocation_count(1);
}

#[tokio::test(start_paused = true)]
async fn router_retries_a_mocked_rate_limit_then_succeeds() {
    let p = MockedProvider::builder()
        .id("p")
        .scenario()
        .fail_with(MockError::RateLimited {
            retry_after: Some(Duration::from_millis(250)),
        })
        .scenario()
        .respond_with_text("recovered")
        .build()
        .unwrap();
    let router = router_over(&[&p], retry3(), |b| {
        b.default_binding(ProviderBinding::new(pid("p")))
    });
    let start = tokio::time::Instant::now();
    let r = router.complete(req(), &CallContext::new()).await.unwrap();
    assert_eq!(r.text(), "recovered");
    assert_eq!(r.provider_metadata["routed_attempt"], 2);
    assert!(
        start.elapsed() >= Duration::from_millis(250),
        "honours retry-after"
    );
    p.assert_invocation_count(2);
    let attempts: Vec<u32> = p.invocations().iter().map(|i| i.context.attempt).collect();
    assert_eq!(attempts, [1, 2], "the router stamps the attempt number");
    // Router fills in nothing the mock already reported.
    assert_eq!(
        r.usage.unwrap().source,
        craft_provider::UsageSource::Reported
    );
}

#[tokio::test(start_paused = true)]
async fn router_does_not_retry_client_errors() {
    let p = MockedProvider::builder()
        .id("p")
        .fail_with(MockError::Authentication)
        .build()
        .unwrap();
    let b = MockedProvider::builder()
        .id("b")
        .respond_with_text("unused")
        .build()
        .unwrap();
    let router = router_over(&[&p, &b], retry3(), |r| {
        r.default_binding(ProviderBinding::new(pid("p")))
            .fallback_chain(vec![FallbackTarget::new(pid("b"))])
    });
    let e = router
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::Authentication);
    p.assert_invocation_count(1);
    b.assert_not_called();
}

#[tokio::test(start_paused = true)]
async fn router_falls_back_from_a_failing_mock_to_a_second_mock() {
    let p = MockedProvider::builder()
        .id("p")
        .fail_with(MockError::Server { status: 503 })
        .build()
        .unwrap();
    let b = MockedProvider::builder()
        .id("b")
        .respond_with_text("from backup")
        .build()
        .unwrap();
    let router = router_over(&[&p, &b], retry3(), |r| {
        r.default_binding(ProviderBinding::new(pid("p")))
            .fallback_chain(vec![FallbackTarget::new(pid("b"))])
    });
    let r = router.complete(req(), &CallContext::new()).await.unwrap();
    assert_eq!(r.text(), "from backup");
    assert_eq!(r.provider_metadata["routed_provider"], "b");
    p.assert_invocation_count(3); // all retries used before falling back
    b.assert_invocation_count(1);
}

#[tokio::test(start_paused = true)]
async fn router_circuit_breaker_trips_on_a_failing_mock() {
    let clock = Arc::new(ManualClock::new());
    let p = MockedProvider::builder()
        .id("p")
        .fail_with(MockError::Server { status: 500 })
        .build()
        .unwrap();
    let b = MockedProvider::builder()
        .id("b")
        .respond_with_text("backup")
        .build()
        .unwrap();
    let router = router_over(&[&p, &b], RetryPolicy::none(), |r| {
        r.default_binding(ProviderBinding::new(pid("p")))
            .fallback_chain(vec![FallbackTarget::new(pid("b"))])
            .circuit_breaker(CircuitBreakerConfig {
                failure_threshold: 2,
                success_threshold: 1,
                open_duration_seconds: 30,
                half_open_max_calls: 1,
            })
            .clock(clock.clone())
    });
    let ctx = CallContext::new();
    router.complete(req(), &ctx).await.unwrap();
    router.complete(req(), &ctx).await.unwrap();
    assert_eq!(router.circuit_state(&pid("p")), CircuitState::Open);
    p.assert_invocation_count(2);

    // Open circuit: the failing mock is not touched at all.
    let r = router.complete(req(), &ctx).await.unwrap();
    assert_eq!(r.provider_metadata["routed_provider"], "b");
    p.assert_invocation_count(2);
    b.assert_invocation_count(3);

    // After the open duration a probe goes through to the (still failing) mock.
    clock.advance(Duration::from_secs(31));
    router.complete(req(), &ctx).await.unwrap();
    p.assert_invocation_count(3);
    assert_eq!(router.circuit_state(&pid("p")), CircuitState::Open);
}

#[tokio::test(start_paused = true)]
async fn router_stream_retries_before_the_first_event_but_not_after() {
    // Fails on the first item, then works.
    let p = MockedProvider::builder()
        .id("p")
        .scenario()
        .stream_chunks([MockStreamChunk::error(MockError::Network)])
        .scenario()
        .respond_with_text("streamed")
        .build()
        .unwrap();
    let router = router_over(&[&p], retry3(), |r| {
        r.default_binding(ProviderBinding::new(pid("p")))
    });
    let resp = router
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap();
    assert_eq!(resp.text(), "streamed");
    assert_eq!(resp.finish_reason, FinishReason::Stop);
    p.assert_invocation_count(2);

    // A failure after output has begun is surfaced, never restarted.
    let q = MockedProvider::builder()
        .id("q")
        .scenario()
        .stream_chunks([
            MockStreamChunk::text("partial"),
            MockStreamChunk::error(MockError::StreamInterrupted),
        ])
        .scenario()
        .respond_with_text("must not be used")
        .build()
        .unwrap();
    let router = router_over(&[&q], retry3(), |r| {
        r.default_binding(ProviderBinding::new(pid("q")))
    });
    let mut s = router.stream(req(), &CallContext::new()).await.unwrap();
    let mut last = None;
    while let Some(item) = s.next().await {
        last = Some(item);
    }
    assert_eq!(
        last.unwrap().unwrap_err().kind(),
        &ProviderErrorKind::StreamInterrupted
    );
    q.assert_invocation_count(1);
    assert!(matches!(
        q.last_invocation().unwrap().stream_record().unwrap().events[1],
        StreamEvent::TextDelta { .. }
    ));
}

#[tokio::test(start_paused = true)]
async fn router_exposes_the_mocks_capabilities_and_models() {
    let p = MockedProvider::builder()
        .id("p")
        .model("m1")
        .streaming(false)
        .respond_with_text("x")
        .build()
        .unwrap();
    let router = router_over(&[&p], retry3(), |r| {
        r.default_binding(ProviderBinding::new(pid("p")))
    });
    assert!(!router.capabilities().streaming);
    let models = router.list_models(&CallContext::new()).await.unwrap();
    assert_eq!(models[0].id.as_str(), "m1");
}
