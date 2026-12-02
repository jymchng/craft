//! Router tests: precedence, retry, fallback, circuit breaking, streams, observation.
//!
//! Real adapters run over scripted transports, so these tests also cover the seams
//! between router and adapters. Time is virtual (`start_paused`) and the breaker uses
//! a manual clock, so nothing sleeps.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{ScriptedTransport, Step, fixture};
use craft_config::{CircuitBreakerConfig, JitterMode};
use craft_domain::names::{ModelId, ProviderId};
use craft_observability::{
    CircuitState, ManualClock, MetricsRegistry, RetryPolicy, metric_catalog as catalog,
};
use craft_provider::{
    AnthropicProvider, AttemptOutcome, AttemptRecord, AttemptStart, BindingSource, CallContext,
    ChatRequest, FallbackPolicy, FallbackTarget, FinishReason, InvocationObserver, Message,
    OpenAiCompatibleProvider, Provider, ProviderBinding, ProviderError, ProviderErrorKind,
    ProviderRegistry, ProviderRouter, ProviderRouterBuilder, RouteHints, StreamEvent,
    TransportError, UsageRecord, UsageSink, UsageSource,
};
use futures::StreamExt;

const KEY: &str = "test-key-placeholder-0123456789";

fn pid(s: &str) -> ProviderId {
    ProviderId::new(s).unwrap()
}

fn req() -> ChatRequest {
    ChatRequest::new(
        ModelId::new("gpt-4o").unwrap(),
        vec![Message::user("hello world")],
    )
}

fn ok_body() -> Step {
    Step::json(200, fixture("openai", "chat_basic.json"))
}

fn err500() -> Step {
    Step::json(500, fixture("openai", "error_server.json"))
}

fn openai(id: &str, t: &ScriptedTransport) -> Arc<dyn Provider> {
    Arc::new(
        OpenAiCompatibleProvider::builder()
            .id(id)
            .api_key(KEY)
            .transport(t.arc())
            .build()
            .unwrap(),
    )
}

#[derive(Debug, Default)]
struct Recorder {
    starts: Mutex<Vec<AttemptStart>>,
    records: Mutex<Vec<AttemptRecord>>,
    usage: Mutex<Vec<UsageRecord>>,
}

impl Recorder {
    fn records(&self) -> Vec<AttemptRecord> {
        self.records.lock().unwrap().clone()
    }
    fn usage(&self) -> Vec<UsageRecord> {
        self.usage.lock().unwrap().clone()
    }
}

impl InvocationObserver for Recorder {
    fn attempt_started(&self, s: &AttemptStart) {
        self.starts.lock().unwrap().push(s.clone());
    }
    fn attempt_finished(&self, r: &AttemptRecord) {
        self.records.lock().unwrap().push(r.clone());
    }
}

impl UsageSink for Recorder {
    fn record_usage(&self, r: &UsageRecord) {
        self.usage.lock().unwrap().push(r.clone());
    }
}

struct Fixture {
    registry: Arc<ProviderRegistry>,
    rec: Arc<Recorder>,
}

fn fixture_with(providers: Vec<Arc<dyn Provider>>) -> Fixture {
    let registry = Arc::new(ProviderRegistry::new());
    for p in providers {
        registry.register(p).unwrap();
    }
    Fixture {
        registry,
        rec: Arc::new(Recorder::default()),
    }
}

impl Fixture {
    fn builder(&self) -> ProviderRouterBuilder {
        ProviderRouter::builder(self.registry.clone())
            .observer(self.rec.clone())
            .usage_sink(self.rec.clone())
            .retry_policy(
                RetryPolicy::new(3)
                    .with_backoff(Duration::from_millis(100), Duration::from_secs(10))
                    .with_jitter(JitterMode::None),
            )
    }
}

// --- resolution ---------------------------------------------------------------

#[test]
fn resolution_precedence_agent_session_project_default() {
    let t = ScriptedTransport::new(vec![]);
    let fx = fixture_with(vec![
        openai("a", &t),
        openai("s", &t),
        openai("p", &t),
        openai("d", &t),
    ]);
    let router = fx
        .builder()
        .default_binding(
            ProviderBinding::new(pid("d")).with_model(ModelId::new("default-model").unwrap()),
        )
        .build()
        .unwrap();

    let hints = RouteHints {
        agent: Some(ProviderBinding::new(pid("a"))),
        session: Some(ProviderBinding::new(pid("s"))),
        project: Some(ProviderBinding::new(pid("p"))),
        model_override: None,
    };
    let r = router.resolve(&hints).unwrap();
    assert_eq!((r.provider.as_str(), r.source), ("a", BindingSource::Agent));

    let hints = RouteHints {
        agent: None,
        ..hints
    };
    let r = router.resolve(&hints).unwrap();
    assert_eq!(
        (r.provider.as_str(), r.source),
        ("s", BindingSource::Session)
    );

    let hints = RouteHints {
        session: None,
        ..hints
    };
    let r = router.resolve(&hints).unwrap();
    assert_eq!(
        (r.provider.as_str(), r.source),
        ("p", BindingSource::Project)
    );

    let hints = RouteHints {
        project: None,
        ..hints
    };
    let r = router.resolve(&hints).unwrap();
    assert_eq!(
        (r.provider.as_str(), r.source),
        ("d", BindingSource::Default)
    );
    assert_eq!(r.model.unwrap().as_str(), "default-model");
}

#[test]
fn model_override_beats_binding_model() {
    let t = ScriptedTransport::new(vec![]);
    let fx = fixture_with(vec![openai("a", &t)]);
    let router = fx.builder().build().unwrap();
    let hints = RouteHints {
        agent: Some(ProviderBinding::new(pid("a")).with_model(ModelId::new("bound").unwrap())),
        model_override: Some(ModelId::new("override").unwrap()),
        ..RouteHints::default()
    };
    assert_eq!(
        router.resolve(&hints).unwrap().model.unwrap().as_str(),
        "override"
    );
}

#[test]
fn no_selection_without_default_is_a_configuration_error() {
    let fx = fixture_with(vec![]);
    let router = fx.builder().build().unwrap();
    let e = router.resolve(&RouteHints::default()).unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Configuration));
    // An unregistered default is rejected at build time.
    assert!(
        fx.builder()
            .default_binding(ProviderBinding::new(pid("ghost")))
            .build()
            .is_err()
    );
}

#[tokio::test]
async fn hints_select_provider_and_model_on_the_wire() {
    let ta = ScriptedTransport::new(vec![ok_body()]);
    let td = ScriptedTransport::new(vec![ok_body()]);
    let fx = fixture_with(vec![openai("a", &ta), openai("d", &td)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("d")))
        .build()
        .unwrap();

    let ctx = CallContext::new().with_route(RouteHints {
        agent: Some(ProviderBinding::new(pid("a")).with_model(ModelId::new("gpt-4.1").unwrap())),
        ..RouteHints::default()
    });
    router.complete(req(), &ctx).await.unwrap();
    assert_eq!(ta.request_count(), 1);
    assert_eq!(td.request_count(), 0);
    assert_eq!(ta.last().json()["model"], "gpt-4.1");

    router.complete(req(), &CallContext::new()).await.unwrap();
    assert_eq!(td.request_count(), 1);
    assert_eq!(td.last().json()["model"], "gpt-4o");
}

#[tokio::test]
async fn unregistered_provider_is_unavailable() {
    let fx = fixture_with(vec![]);
    let router = fx.builder().build().unwrap();
    let ctx = CallContext::new().with_route(RouteHints {
        agent: Some(ProviderBinding::new(pid("ghost"))),
        ..RouteHints::default()
    });
    let e = router.complete(req(), &ctx).await.unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Unavailable { .. }));
}

#[test]
fn registry_rejects_duplicates_and_supports_replace_remove() {
    let t = ScriptedTransport::new(vec![]);
    let reg = ProviderRegistry::new();
    reg.register(openai("x", &t)).unwrap();
    assert!(reg.register(openai("x", &t)).is_err());
    assert!(reg.replace(openai("x", &t)).is_some());
    assert_eq!(reg.ids(), vec![pid("x")]);
    assert!(reg.remove(&pid("x")).is_some());
    assert!(reg.is_empty());
    assert!(reg.require(&pid("x")).is_err());
}

// --- success path, usage ---------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn success_reports_one_attempt_and_reported_usage() {
    let t = ScriptedTransport::new(vec![ok_body()]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let ctx = CallContext::new()
        .with_invocation_id("inv-1")
        .with_correlation_id("corr-1");
    let r = router.complete(req(), &ctx).await.unwrap();
    assert_eq!(r.provider_metadata["routed_provider"], "p");
    assert_eq!(r.usage.as_ref().unwrap().source, UsageSource::Reported);

    let recs = fx.rec.records();
    assert_eq!(recs.len(), 1);
    assert_eq!(fx.rec.starts.lock().unwrap().len(), 1);
    let rec = &recs[0];
    assert_eq!(rec.start.invocation_id.as_deref(), Some("inv-1"));
    assert_eq!(rec.start.correlation_id.as_deref(), Some("corr-1"));
    assert_eq!((rec.start.attempt, rec.start.provider_attempt), (1, 1));
    assert_eq!(rec.start.provider.as_str(), "p");
    assert!(!rec.start.streaming);
    assert!(rec.start.retry_reason.is_none() && rec.start.fallback_from.is_none());
    assert!(matches!(
        &rec.outcome,
        AttemptOutcome::Succeeded { finish_reason: FinishReason::Stop, usage: Some(u) } if u.source == UsageSource::Reported
    ));
    let usage = fx.rec.usage();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].usage.total_tokens, 22);
    assert!(!usage[0].partial);
}

#[tokio::test(start_paused = true)]
async fn missing_usage_is_estimated_and_marked() {
    let t = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("openai", "chat_no_usage.json"),
    )]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let r = router.complete(req(), &CallContext::new()).await.unwrap();
    let u = r.usage.unwrap();
    assert_eq!(u.source, UsageSource::Estimated);
    // "hello world" = 11 chars -> 3 tokens; reply is 50 chars -> 13 tokens.
    assert_eq!(u.input_tokens, 3);
    assert_eq!(u.output_tokens, 13);
    assert_eq!(fx.rec.usage()[0].usage.source, UsageSource::Estimated);
    // The observer still sees that the provider reported nothing.
    assert!(matches!(
        &fx.rec.records()[0].outcome,
        AttemptOutcome::Succeeded { usage: None, .. }
    ));
}

// --- retry ----------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn retries_retryable_errors_and_reports_every_attempt() {
    let t = ScriptedTransport::new(vec![err500(), err500(), ok_body()]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let r = router.complete(req(), &CallContext::new()).await.unwrap();
    assert_eq!(r.provider_metadata["routed_attempt"], 3);
    assert_eq!(t.request_count(), 3);
    assert_eq!(t.last().ctx_attempt, 3);

    let recs = fx.rec.records();
    assert_eq!(recs.len(), 3);
    assert!(
        matches!(&recs[0].outcome, AttemptOutcome::Failed { error } if matches!(error.kind(), ProviderErrorKind::Server { status: 500 }))
    );
    assert!(matches!(&recs[1].outcome, AttemptOutcome::Failed { .. }));
    assert!(matches!(&recs[2].outcome, AttemptOutcome::Succeeded { .. }));
    assert_eq!(
        recs.iter()
            .map(|r| (r.start.attempt, r.start.provider_attempt))
            .collect::<Vec<_>>(),
        vec![(1, 1), (2, 2), (3, 3)]
    );
    assert!(recs[0].start.since_previous_attempt.is_none());
    assert_eq!(recs[1].start.retry_reason.as_deref(), Some("server"));
    // Deterministic virtual time: 100 ms then 200 ms of backoff (no jitter).
    assert_eq!(
        recs[1].start.since_previous_attempt,
        Some(Duration::from_millis(100))
    );
    assert_eq!(
        recs[2].start.since_previous_attempt,
        Some(Duration::from_millis(200))
    );
}

#[tokio::test(start_paused = true)]
async fn retry_after_header_sets_the_delay() {
    let t = ScriptedTransport::new(vec![
        Step::json_with(
            429,
            fixture("openai", "error_rate_limit.json"),
            &[("retry-after", "2")],
        ),
        ok_body(),
    ]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    router.complete(req(), &CallContext::new()).await.unwrap();
    let recs = fx.rec.records();
    assert_eq!(
        recs[1].start.since_previous_attempt,
        Some(Duration::from_secs(2))
    );
    assert_eq!(recs[1].start.retry_reason.as_deref(), Some("rate_limited"));
}

#[tokio::test(start_paused = true)]
async fn exhausted_retries_return_the_last_error() {
    let t = ScriptedTransport::new(vec![err500(), err500(), err500(), ok_body()]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let e = router
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Server { .. }));
    assert_eq!(t.request_count(), 3);
    assert_eq!(t.remaining_steps(), 1);
}

#[tokio::test(start_paused = true)]
async fn non_retryable_errors_are_not_retried_or_fallen_back_on() {
    for step in [
        Step::json(401, fixture("openai", "error_auth.json")),
        Step::json(400, fixture("openai", "error_invalid_request.json")),
        Step::json(400, fixture("openai", "error_context_length.json")),
    ] {
        let tp = ScriptedTransport::new(vec![step, ok_body()]);
        let tb = ScriptedTransport::new(vec![ok_body()]);
        let fx = fixture_with(vec![openai("p", &tp), openai("b", &tb)]);
        let router = fx
            .builder()
            .default_binding(ProviderBinding::new(pid("p")))
            .fallback_chain(vec![FallbackTarget::new(pid("b"))])
            .build()
            .unwrap();
        let e = router
            .complete(req(), &CallContext::new())
            .await
            .unwrap_err();
        assert!(!e.is_retryable());
        assert_eq!(tp.request_count(), 1);
        assert_eq!(tb.request_count(), 0, "must not fall back on {e}");
        assert_eq!(fx.rec.records().len(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn cancellation_during_backoff_returns_cancelled() {
    let t = ScriptedTransport::new(vec![err500(), ok_body()]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .retry_policy(
            RetryPolicy::new(3)
                .with_backoff(Duration::from_secs(5), Duration::from_secs(5))
                .with_jitter(JitterMode::None),
        )
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let ctx = CallContext::new();
    let cancel = ctx.cancel.clone();
    let (res, ()) = tokio::join!(router.complete(req(), &ctx), async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
    });
    assert!(res.unwrap_err().is_cancelled());
    assert_eq!(t.request_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn deadline_bounds_retries() {
    let t = ScriptedTransport::new(vec![err500(), err500(), ok_body()]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .retry_policy(
            RetryPolicy::new(5)
                .with_backoff(Duration::from_secs(10), Duration::from_secs(10))
                .with_jitter(JitterMode::None),
        )
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let ctx = CallContext::new().with_timeout(Duration::from_secs(3));
    let e = router.complete(req(), &ctx).await.unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Timeout));
    assert_eq!(t.request_count(), 1);
}

// --- fallback ---------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn falls_back_after_retries_are_exhausted() {
    let tp = ScriptedTransport::new(vec![err500(), err500(), err500()]);
    let tb = ScriptedTransport::new(vec![ok_body()]);
    let fx = fixture_with(vec![openai("p", &tp), openai("b", &tb)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .fallback_chain(vec![FallbackTarget::with_model(
            pid("b"),
            ModelId::new("backup-model").unwrap(),
        )])
        .build()
        .unwrap();
    let r = router.complete(req(), &CallContext::new()).await.unwrap();
    assert_eq!(r.provider_metadata["routed_provider"], "b");
    assert_eq!(tb.last().json()["model"], "backup-model");

    let recs = fx.rec.records();
    assert_eq!(recs.len(), 4);
    let last = &recs[3];
    assert_eq!(last.start.provider.as_str(), "b");
    assert_eq!((last.start.attempt, last.start.provider_attempt), (4, 1));
    assert_eq!(
        last.start.fallback_from.as_ref().map(ProviderId::as_str),
        Some("p")
    );
    assert_eq!(last.start.retry_reason.as_deref(), Some("server"));
    assert_eq!(last.start.model.as_str(), "backup-model");
}

#[tokio::test(start_paused = true)]
async fn per_provider_chain_overrides_the_default_chain_and_skips_self() {
    let tp = ScriptedTransport::new(vec![err500(), err500(), err500()]);
    let t1 = ScriptedTransport::new(vec![]);
    let t2 = ScriptedTransport::new(vec![ok_body()]);
    let fx = fixture_with(vec![
        openai("p", &tp),
        openai("one", &t1),
        openai("two", &t2),
    ]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .fallback_chain(vec![FallbackTarget::new(pid("one"))])
        .fallbacks_for(
            pid("p"),
            vec![
                FallbackTarget::new(pid("p")),
                FallbackTarget::new(pid("two")),
            ],
        )
        .build()
        .unwrap();
    let r = router.complete(req(), &CallContext::new()).await.unwrap();
    assert_eq!(r.provider_metadata["routed_provider"], "two");
    assert_eq!(t1.request_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn fallback_policy_is_configurable() {
    // never(): no fallback even for retryable errors.
    let tp = ScriptedTransport::new(vec![err500(), err500(), err500()]);
    let tb = ScriptedTransport::new(vec![ok_body()]);
    let fx = fixture_with(vec![openai("p", &tp), openai("b", &tb)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .fallback_chain(vec![FallbackTarget::new(pid("b"))])
        .fallback_policy(FallbackPolicy::never())
        .build()
        .unwrap();
    assert!(router.complete(req(), &CallContext::new()).await.is_err());
    assert_eq!(tb.request_count(), 0);

    // also_on("model_not_found"): opt-in for a non-retryable kind.
    let tp = ScriptedTransport::new(vec![Step::json(
        404,
        fixture("openai", "error_model_not_found.json"),
    )]);
    let tb = ScriptedTransport::new(vec![ok_body()]);
    let fx = fixture_with(vec![openai("p", &tp), openai("b", &tb)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .fallback_chain(vec![FallbackTarget::new(pid("b"))])
        .fallback_policy(FallbackPolicy::default().also_on("model_not_found"))
        .build()
        .unwrap();
    router.complete(req(), &CallContext::new()).await.unwrap();
    assert_eq!(tp.request_count(), 1, "model_not_found is not retried");
    assert_eq!(tb.request_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn fallback_across_provider_families() {
    let tp = ScriptedTransport::new(vec![err500(), err500(), err500()]);
    let ta = ScriptedTransport::new(vec![Step::json(
        200,
        fixture("anthropic", "message_basic.json"),
    )]);
    let anth: Arc<dyn Provider> = Arc::new(
        AnthropicProvider::builder()
            .api_key(KEY)
            .transport(ta.arc())
            .build()
            .unwrap(),
    );
    let fx = fixture_with(vec![openai("p", &tp), anth]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .fallback_chain(vec![FallbackTarget::with_model(
            pid("anthropic"),
            ModelId::new("claude-sonnet-4-5").unwrap(),
        )])
        .build()
        .unwrap();
    let r = router.complete(req(), &CallContext::new()).await.unwrap();
    assert_eq!(r.text(), "Hello! How can I help?");
    assert_eq!(ta.last().json()["model"], "claude-sonnet-4-5");
}

// --- circuit breaker ---------------------------------------------------------------------------

fn breaker_cfg() -> CircuitBreakerConfig {
    CircuitBreakerConfig {
        failure_threshold: 2,
        success_threshold: 1,
        open_duration_seconds: 30,
        half_open_max_calls: 1,
    }
}

#[tokio::test(start_paused = true)]
async fn circuit_opens_rejects_without_io_then_half_opens_and_closes() {
    let clock = Arc::new(ManualClock::new());
    let t = ScriptedTransport::new(vec![err500(), err500(), ok_body()]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .retry_policy(RetryPolicy::none())
        .circuit_breaker(breaker_cfg())
        .clock(clock.clone())
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let ctx = CallContext::new();

    assert_eq!(router.circuit_state(&pid("p")), CircuitState::Closed);
    assert!(router.complete(req(), &ctx).await.is_err());
    assert!(router.complete(req(), &ctx).await.is_err());
    assert_eq!(router.circuit_state(&pid("p")), CircuitState::Open);
    assert_eq!(t.request_count(), 2);

    // Open: rejected immediately, no request accumulates against the provider.
    for _ in 0..5 {
        let e = router.complete(req(), &ctx).await.unwrap_err();
        match e.kind() {
            ProviderErrorKind::Unavailable { retry_after } => assert!(retry_after.is_some()),
            other => panic!("expected Unavailable, got {other:?}"),
        }
        assert!(!e.is_retryable());
    }
    assert_eq!(t.request_count(), 2);
    let recs = fx.rec.records();
    assert_eq!(recs.len(), 7);
    assert!(matches!(recs[6].outcome, AttemptOutcome::Rejected { .. }));

    // After the open duration a single probe is allowed; success closes the circuit.
    clock.advance(Duration::from_secs(31));
    assert_eq!(router.circuit_state(&pid("p")), CircuitState::HalfOpen);
    router.complete(req(), &ctx).await.unwrap();
    assert_eq!(router.circuit_state(&pid("p")), CircuitState::Closed);
    assert_eq!(t.request_count(), 3);
}

#[tokio::test(start_paused = true)]
async fn failed_half_open_probe_reopens() {
    let clock = Arc::new(ManualClock::new());
    let t = ScriptedTransport::new(vec![err500(), err500(), err500()]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .retry_policy(RetryPolicy::none())
        .circuit_breaker(breaker_cfg())
        .clock(clock.clone())
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let ctx = CallContext::new();
    for _ in 0..2 {
        let _ = router.complete(req(), &ctx).await;
    }
    clock.advance(Duration::from_secs(31));
    assert!(router.complete(req(), &ctx).await.is_err());
    assert_eq!(router.circuit_state(&pid("p")), CircuitState::Open);
}

#[tokio::test(start_paused = true)]
async fn client_errors_do_not_trip_the_breaker() {
    let clock = Arc::new(ManualClock::new());
    let steps = (0..5)
        .map(|_| Step::json(400, fixture("openai", "error_invalid_request.json")))
        .collect();
    let t = ScriptedTransport::new(steps);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .retry_policy(RetryPolicy::none())
        .circuit_breaker(breaker_cfg())
        .clock(clock)
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    for _ in 0..5 {
        let _ = router.complete(req(), &CallContext::new()).await;
    }
    assert_eq!(router.circuit_state(&pid("p")), CircuitState::Closed);
    assert_eq!(t.request_count(), 5);
}

#[tokio::test(start_paused = true)]
async fn open_circuit_falls_back_to_the_next_provider() {
    let clock = Arc::new(ManualClock::new());
    let tp = ScriptedTransport::new(vec![err500(), err500()]);
    let tb = ScriptedTransport::new(vec![ok_body(), ok_body(), ok_body()]);
    let fx = fixture_with(vec![openai("p", &tp), openai("b", &tb)]);
    let router = fx
        .builder()
        .retry_policy(RetryPolicy::none())
        .circuit_breaker(breaker_cfg())
        .clock(clock)
        .default_binding(ProviderBinding::new(pid("p")))
        .fallback_chain(vec![FallbackTarget::new(pid("b"))])
        .build()
        .unwrap();
    let ctx = CallContext::new();
    // Two failing calls each fall back to b and succeed, tripping p's breaker.
    router.complete(req(), &ctx).await.unwrap();
    router.complete(req(), &ctx).await.unwrap();
    assert_eq!(router.circuit_state(&pid("p")), CircuitState::Open);
    // Third call never touches p.
    let r = router.complete(req(), &ctx).await.unwrap();
    assert_eq!(r.provider_metadata["routed_provider"], "b");
    assert_eq!(tp.request_count(), 2);
}

// --- streams -------------------------------------------------------------------------------------

fn stream_ok() -> Step {
    Step::sse(fixture("openai", "stream_text.sse"), 40)
}

#[tokio::test(start_paused = true)]
async fn stream_success_reports_ttft_and_usage() {
    let t = ScriptedTransport::new(vec![stream_ok()]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let resp = router
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap();
    assert_eq!(resp.text(), "Hello, world");
    let recs = fx.rec.records();
    assert_eq!(recs.len(), 1);
    assert!(recs[0].start.streaming);
    assert!(recs[0].time_to_first_token.is_some());
    assert!(matches!(
        &recs[0].outcome,
        AttemptOutcome::Succeeded {
            finish_reason: FinishReason::Stop,
            usage: Some(_)
        }
    ));
    assert_eq!(fx.rec.usage()[0].usage.total_tokens, 15);
}

#[tokio::test(start_paused = true)]
async fn stream_retries_http_failure_before_first_event() {
    let t = ScriptedTransport::new(vec![err500(), stream_ok()]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let resp = router
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap();
    assert_eq!(resp.text(), "Hello, world");
    assert_eq!(t.request_count(), 2);
    let recs = fx.rec.records();
    assert_eq!(recs.len(), 2);
    assert!(matches!(recs[0].outcome, AttemptOutcome::Failed { .. }));
    assert!(matches!(recs[1].outcome, AttemptOutcome::Succeeded { .. }));
}

#[tokio::test(start_paused = true)]
async fn stream_retries_when_the_first_item_is_an_error() {
    let t = ScriptedTransport::new(vec![
        Step::sse_then_error(Vec::new(), TransportError::Io("reset".into())),
        stream_ok(),
    ]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let resp = router
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap();
    assert_eq!(resp.text(), "Hello, world");
    assert_eq!(t.request_count(), 2);
}

#[tokio::test(start_paused = true)]
async fn no_retry_after_the_first_stream_event() {
    let t = ScriptedTransport::new(vec![
        Step::sse_whole(fixture("openai", "stream_midstream_error.sse")),
        stream_ok(),
    ]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let mut s = router.stream(req(), &CallContext::new()).await.unwrap();
    let mut seen_text = false;
    let err = loop {
        match s.next().await {
            Some(Ok(StreamEvent::TextDelta { .. })) => seen_text = true,
            Some(Ok(_)) => {}
            Some(Err(e)) => break e,
            None => panic!("stream ended without surfacing the error"),
        }
    };
    assert!(seen_text);
    assert!(err.is_retryable());
    assert!(s.next().await.is_none());
    // The second scripted stream was never requested.
    assert_eq!(t.request_count(), 1);
    assert_eq!(t.remaining_steps(), 1);
    let recs = fx.rec.records();
    assert_eq!(recs.len(), 1);
    assert!(
        matches!(&recs[0].outcome, AttemptOutcome::Failed { error } if matches!(error.kind(), ProviderErrorKind::Server { .. }))
    );
    // The partial output was still billed: usage recorded as partial and estimated.
    let usage = fx.rec.usage();
    assert_eq!(usage.len(), 1);
    assert!(usage[0].partial);
    assert_eq!(usage[0].usage.source, UsageSource::Estimated);
}

#[tokio::test(start_paused = true)]
async fn stream_falls_back_before_first_event() {
    let tp = ScriptedTransport::new(vec![err500(), err500(), err500()]);
    let tb = ScriptedTransport::new(vec![stream_ok()]);
    let fx = fixture_with(vec![openai("p", &tp), openai("b", &tb)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .fallback_chain(vec![FallbackTarget::new(pid("b"))])
        .build()
        .unwrap();
    let resp = router
        .stream(req(), &CallContext::new())
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap();
    assert_eq!(resp.text(), "Hello, world");
    assert_eq!(tb.request_count(), 1);
}

fn routing_metadata(r: &craft_provider::ChatResponse) -> (serde_json::Value, serde_json::Value) {
    (
        r.provider_metadata
            .get("routed_provider")
            .cloned()
            .unwrap_or_default(),
        r.provider_metadata
            .get("routed_attempt")
            .cloned()
            .unwrap_or_default(),
    )
}

/// Scripted transport steps for a streamed (`true`) or buffered (`false`) call.
type StepsFor = fn(bool) -> Vec<Step>;

/// A streamed response carries the same routing metadata as a buffered one: the
/// router emits it as a `ProviderMetadata` event just before `Finish`, so the
/// accumulated `ChatResponse` says which provider answered and on which attempt.
#[tokio::test(start_paused = true)]
async fn streamed_responses_carry_the_same_routing_metadata_as_complete() {
    // (primary steps, backup steps) per call; the expected route.
    let cases: [(StepsFor, StepsFor, &str, i64); 3] = [
        (
            |s| vec![if s { stream_ok() } else { ok_body() }],
            |_| vec![],
            "p",
            1,
        ),
        (
            |s| vec![err500(), err500(), if s { stream_ok() } else { ok_body() }],
            |_| vec![],
            "p",
            3,
        ),
        (
            |_| vec![err500(), err500(), err500()],
            |s| vec![if s { stream_ok() } else { ok_body() }],
            "b",
            4,
        ),
    ];
    for (i, (primary, backup, provider, attempt)) in cases.into_iter().enumerate() {
        let mut got = Vec::new();
        for streaming in [false, true] {
            let tp = ScriptedTransport::new(primary(streaming));
            let tb = ScriptedTransport::new(backup(streaming));
            let fx = fixture_with(vec![openai("p", &tp), openai("b", &tb)]);
            let router = fx
                .builder()
                .default_binding(ProviderBinding::new(pid("p")))
                .fallback_chain(vec![FallbackTarget::new(pid("b"))])
                .build()
                .unwrap();
            let resp = if streaming {
                let events: Vec<StreamEvent> = router
                    .stream(req(), &CallContext::new())
                    .await
                    .unwrap()
                    .map(Result::unwrap)
                    .collect()
                    .await;
                let n = events.len();
                assert!(
                    matches!(&events[n - 1], StreamEvent::Finish { .. }),
                    "case {i}: {events:?}"
                );
                assert!(
                    matches!(&events[n - 2], StreamEvent::ProviderMetadata(m) if m.contains_key("routed_provider") && m.contains_key("routed_attempt")),
                    "case {i}: routing metadata must precede Finish: {events:?}"
                );
                let mut acc = craft_provider::StreamAccumulator::new();
                for ev in events {
                    acc.push(ev).unwrap();
                }
                acc.finish().unwrap()
            } else {
                router.complete(req(), &CallContext::new()).await.unwrap()
            };
            got.push(routing_metadata(&resp));
        }
        assert_eq!(got[0], got[1], "case {i}: stream and complete disagree");
        assert_eq!(
            got[0],
            (
                serde_json::Value::from(provider),
                serde_json::Value::from(attempt)
            ),
            "case {i}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn dropping_a_routed_stream_closes_the_connection_and_reports_cancelled() {
    let t = ScriptedTransport::new(vec![Step::sse_then_hang(
        b"data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi there\"}}]}\n\n".to_vec(),
    )]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let mut s = router.stream(req(), &CallContext::new()).await.unwrap();
    assert!(matches!(
        s.next().await,
        Some(Ok(StreamEvent::Start { .. }))
    ));
    assert!(matches!(
        s.next().await,
        Some(Ok(StreamEvent::TextDelta { .. }))
    ));
    assert_eq!(t.open_bodies(), 1);
    assert!(fx.rec.records().is_empty(), "attempt is still in flight");
    drop(s);
    assert_eq!(t.open_bodies(), 0);
    let recs = fx.rec.records();
    assert_eq!(recs.len(), 1);
    assert!(matches!(recs[0].outcome, AttemptOutcome::Cancelled));
    assert!(recs[0].time_to_first_token.is_some());
    assert!(fx.rec.usage()[0].partial);
}

#[tokio::test(start_paused = true)]
async fn context_cancellation_mid_stream_surfaces_cancelled() {
    let t = ScriptedTransport::new(vec![Step::sse_then_hang(
        b"data: {\"id\":\"c\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n"
            .to_vec(),
    )]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let ctx = CallContext::new();
    let mut s = router.stream(req(), &ctx).await.unwrap();
    let _ = s.next().await;
    let _ = s.next().await;
    ctx.cancel.cancel();
    let e = s.next().await.unwrap().unwrap_err();
    assert!(e.is_cancelled());
    drop(s);
    assert_eq!(t.open_bodies(), 0);
    assert!(matches!(
        fx.rec.records()[0].outcome,
        AttemptOutcome::Cancelled
    ));
}

#[tokio::test(start_paused = true)]
async fn mid_stream_failures_count_against_the_breaker() {
    let clock = Arc::new(ManualClock::new());
    let t = ScriptedTransport::new(vec![
        Step::sse_whole(fixture("openai", "stream_midstream_error.sse")),
        Step::sse_whole(fixture("openai", "stream_midstream_error.sse")),
    ]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .retry_policy(RetryPolicy::none())
        .circuit_breaker(breaker_cfg())
        .clock(clock)
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    for _ in 0..2 {
        let s = router.stream(req(), &CallContext::new()).await.unwrap();
        let items: Vec<_> = s.collect().await;
        assert!(items.last().unwrap().is_err());
    }
    assert_eq!(router.circuit_state(&pid("p")), CircuitState::Open);
}

// --- metrics and misc -------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn metrics_use_the_catalog_names() {
    let metrics = MetricsRegistry::with_catalog();
    let t = ScriptedTransport::new(vec![err500(), ok_body()]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .metrics(metrics.clone())
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    router.complete(req(), &CallContext::new()).await.unwrap();
    let get = |def, labels: &[&str]| metrics.counter(def, labels).unwrap().get();
    assert_eq!(
        get(&catalog::PROVIDER_REQUESTS_TOTAL, &["p", "gpt-4o"]),
        2.0
    );
    assert_eq!(get(&catalog::PROVIDER_RETRIES_TOTAL, &["p"]), 1.0);
    assert_eq!(
        get(&catalog::PROVIDER_FAILURES_TOTAL, &["p", "server"]),
        1.0
    );
    assert_eq!(
        get(&catalog::PROVIDER_TOKENS_TOTAL, &["p", "gpt-4o", "input"]),
        13.0
    );
    assert_eq!(
        get(&catalog::PROVIDER_TOKENS_TOTAL, &["p", "gpt-4o", "output"]),
        9.0
    );
    assert_eq!(
        metrics
            .histogram(
                &catalog::PROVIDER_REQUEST_DURATION_SECONDS,
                &["p", "gpt-4o"]
            )
            .unwrap()
            .count(),
        2
    );
}

#[tokio::test(start_paused = true)]
async fn router_capabilities_union_and_model_calls_delegate() {
    let t = ScriptedTransport::new(vec![Step::json(200, fixture("openai", "models.json"))]);
    let local = Arc::new(
        OpenAiCompatibleProvider::local_builder()
            .id("loc")
            .transport(t.arc())
            .build()
            .unwrap(),
    );
    let ta = ScriptedTransport::new(vec![]);
    let anth: Arc<dyn Provider> = Arc::new(
        AnthropicProvider::builder()
            .api_key(KEY)
            .transport(ta.arc())
            .build()
            .unwrap(),
    );
    let fx = fixture_with(vec![local, anth]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("loc")))
        .build()
        .unwrap();
    let caps = router.capabilities();
    assert!(caps.reasoning && caps.tool_calling);
    assert_eq!(router.id().as_str(), "router");
    let models = router.list_models(&CallContext::new()).await.unwrap();
    assert_eq!(models.len(), 3);
    let m = router
        .model_metadata(&ModelId::new("x").unwrap(), &CallContext::new())
        .await
        .unwrap();
    assert_eq!(m.provider_id.as_str(), "loc");
}

#[tokio::test(start_paused = true)]
async fn router_errors_never_contain_the_key() {
    let t = ScriptedTransport::new(vec![Step::json(401, fixture("openai", "error_auth.json"))]);
    let fx = fixture_with(vec![openai("p", &t)]);
    let router = fx
        .builder()
        .default_binding(ProviderBinding::new(pid("p")))
        .build()
        .unwrap();
    let e: ProviderError = router
        .complete(req(), &CallContext::new())
        .await
        .unwrap_err();
    let shown = format!("{e} {e:?} {:?}", fx.rec.records());
    assert!(!shown.contains(KEY));
    assert_eq!(e.provider(), Some("p"));
}
