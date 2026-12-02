//! Provider routing: selection, retries, circuit breaking, fallback and
//! observation.
//!
//! [`ProviderRouter`] implements [`Provider`] itself, so the agent loop holds an
//! `Arc<dyn Provider>` and neither knows nor cares whether a router sits behind it.
//!
//! # Selection
//!
//! The provider is chosen from the call's [`RouteHints`] in order
//! **agent > session > project > router default**. The model is
//! `hints.model_override` if set, otherwise the model of the selecting binding if it
//! has one, otherwise the request's own model.
//!
//! # Fallback
//!
//! After the selected provider's retries are exhausted (or its circuit is open) the
//! router moves down the fallback chain, but only for errors the
//! [`FallbackPolicy`] allows: by default retryable errors (rate limit, 5xx, network,
//! timeout, interrupted stream) and `Unavailable`. `InvalidRequest`,
//! `Authentication`, `Authorization`, `Unsupported` and `Cancelled` are never
//! retried or fallen back on unless explicitly configured.
//!
//! # Retries and circuit breaking
//!
//! Each attempt first obtains a permit from the provider's
//! [`CircuitBreaker`](craft_observability::CircuitBreaker); an open circuit rejects
//! immediately (`Unavailable`), so a failing provider cannot accumulate requests.
//! Rate limits, 5xx, network failures, timeouts and interrupted streams count as
//! failures; client errors do not. Retries use
//! [`retry_async`](craft_observability::retry_async) and honour the server's
//! `retry-after`.
//!
//! # Streams
//!
//! A stream is retried (and may fall back) **only until its first event is
//! received**. After that, a failure is surfaced to the consumer as an `Err` item;
//! the router never silently restarts a stream that has already shown output.
//! Dropping the stream cancels it and closes the connection.
//!
//! # Observation
//!
//! Every attempt is reported to the [`InvocationObserver`]; usage goes to the
//! [`UsageSink`] (estimated, and marked so, when the provider reports none);
//! counters and histograms use the `craft_observability` metrics catalog.
//!
//! ```
//! use std::sync::Arc;
//! use craft_domain::names::ProviderId;
//! use craft_provider::{OpenAiCompatibleProvider, ProviderBinding, ProviderRegistry, ProviderRouter};
//!
//! # fn main() -> Result<(), craft_provider::ProviderError> {
//! let local = OpenAiCompatibleProvider::local_builder().build()?;
//! let registry = Arc::new(ProviderRegistry::new());
//! registry.register(Arc::new(local))?;
//!
//! let router = ProviderRouter::builder(registry)
//!     .default_binding(ProviderBinding::new(ProviderId::new("local").unwrap()))
//!     .build()?;
//! # let _ = router;
//! # Ok(()) }
//! ```

mod attempt;
mod estimate;
mod observer;
mod registry;
mod routed_stream;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use craft_config::CircuitBreakerConfig;
use craft_domain::entities::ModelInfo;
use craft_domain::names::{ModelId, ProviderId};
use craft_observability::{
    CircuitBreaker, CircuitState, Clock, Idempotency, MetricsRegistry, RetryDecision, RetryError,
    RetryPolicy, SystemClock, retry_async,
};
use futures::StreamExt;

pub use estimate::{chars_to_tokens, content_chars, estimate_usage, request_chars};
pub use observer::{
    AttemptOutcome, AttemptRecord, AttemptStart, InvocationObserver, UsageRecord, UsageSink,
};
pub use registry::ProviderRegistry;

use attempt::{AttemptReporter, CallState, Hooks};
use routed_stream::RoutedStream;

use crate::context::{CallContext, ProviderBinding, RouteHints};
use crate::error::{ProviderError, ProviderErrorKind, ProviderResult};
use crate::provider::{Provider, ProviderCapabilities};
use crate::stream::{ChatStream, normalize_item};
use crate::types::{ChatRequest, ChatResponse, Metadata};

/// Failures that say something about the provider's health (they count toward the
/// circuit breaker and are retryable). Client errors (4xx other than 429) do not.
pub(crate) fn is_health_failure(e: &ProviderError) -> bool {
    matches!(
        e.kind(),
        ProviderErrorKind::RateLimited { .. }
            | ProviderErrorKind::Server { .. }
            | ProviderErrorKind::Network
            | ProviderErrorKind::Timeout
            | ProviderErrorKind::StreamInterrupted
    )
}

fn classify_retry(e: &ProviderError) -> RetryDecision {
    if !e.is_retryable() {
        return RetryDecision::Stop;
    }
    match e.retry_after() {
        Some(d) => RetryDecision::RetryAfter(d),
        None => RetryDecision::Retry,
    }
}

fn unwrap_retry(e: RetryError<ProviderError>) -> ProviderError {
    match e {
        RetryError::NonRetryable { error, .. }
        | RetryError::Exhausted { error, .. }
        | RetryError::BudgetExhausted { error, .. } => error,
        RetryError::Cancelled { .. } => ProviderError::cancelled(),
    }
}

/// Which level selected the provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingSource {
    /// Per-agent binding.
    Agent,
    /// Per-session binding.
    Session,
    /// Per-project binding.
    Project,
    /// The router's default.
    Default,
}

/// The outcome of resolving [`RouteHints`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    /// Selected provider.
    pub provider: ProviderId,
    /// Model override, if any level supplied one.
    pub model: Option<ModelId>,
    /// Which level selected the provider.
    pub source: BindingSource,
}

/// A fallback provider and the model to use on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackTarget {
    /// Provider.
    pub provider: ProviderId,
    /// Model on that provider; `None` keeps the model of the failed attempt.
    pub model: Option<ModelId>,
}

impl FallbackTarget {
    /// A target keeping the request's model.
    #[must_use]
    pub fn new(provider: ProviderId) -> Self {
        Self {
            provider,
            model: None,
        }
    }

    /// A target with its own model.
    #[must_use]
    pub fn with_model(provider: ProviderId, model: ModelId) -> Self {
        Self {
            provider,
            model: Some(model),
        }
    }
}

/// Which errors trigger a fallback to the next provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackPolicy {
    retryable_or_unavailable: bool,
    kinds: BTreeSet<&'static str>,
}

impl Default for FallbackPolicy {
    /// Retryable errors and `Unavailable`.
    fn default() -> Self {
        Self {
            retryable_or_unavailable: true,
            kinds: BTreeSet::new(),
        }
    }
}

impl FallbackPolicy {
    /// Never fall back.
    #[must_use]
    pub fn never() -> Self {
        Self {
            retryable_or_unavailable: false,
            kinds: BTreeSet::new(),
        }
    }

    /// Additionally fall back on errors with this
    /// [`ProviderErrorKind::label`], for example `"model_not_found"` or
    /// `"context_length_exceeded"` (a larger-context fallback). Opting in to
    /// `"authentication"` or `"invalid_request"` is allowed but rarely wise.
    #[must_use]
    pub fn also_on(mut self, label: &'static str) -> Self {
        self.kinds.insert(label);
        self
    }

    /// Whether `e` triggers a fallback. Cancellation never does.
    #[must_use]
    pub fn allows(&self, e: &ProviderError) -> bool {
        if e.is_cancelled() {
            return false;
        }
        if self.kinds.contains(e.kind().label()) {
            return true;
        }
        self.retryable_or_unavailable
            && (e.is_retryable() || matches!(e.kind(), ProviderErrorKind::Unavailable { .. }))
    }
}

#[derive(Debug, Clone)]
struct Target {
    id: ProviderId,
    provider: Arc<dyn Provider>,
    model: ModelId,
}

/// Everything one attempt needs; handed to the operation closure.
struct AttemptEnv {
    provider: Arc<dyn Provider>,
    request: ChatRequest,
    ctx: CallContext,
    reporter: AttemptReporter,
    breaker: Arc<CircuitBreaker>,
}

/// Builder for [`ProviderRouter`].
#[derive(Debug)]
pub struct ProviderRouterBuilder {
    id: Option<ProviderId>,
    registry: Arc<ProviderRegistry>,
    default: Option<ProviderBinding>,
    default_fallbacks: Vec<FallbackTarget>,
    fallbacks: BTreeMap<ProviderId, Vec<FallbackTarget>>,
    fallback_policy: FallbackPolicy,
    retry: RetryPolicy,
    breaker_cfg: CircuitBreakerConfig,
    clock: Arc<dyn Clock>,
    hooks: Hooks,
}

impl ProviderRouterBuilder {
    /// The router's own provider id (default `router`).
    #[must_use]
    pub fn id(mut self, id: ProviderId) -> Self {
        self.id = Some(id);
        self
    }

    /// The provider used when no hint selects one.
    #[must_use]
    pub fn default_binding(mut self, binding: ProviderBinding) -> Self {
        self.default = Some(binding);
        self
    }

    /// Fallback chain used for every provider that has no chain of its own.
    #[must_use]
    pub fn fallback_chain(mut self, chain: Vec<FallbackTarget>) -> Self {
        self.default_fallbacks = chain;
        self
    }

    /// Fallback chain for one primary provider.
    #[must_use]
    pub fn fallbacks_for(mut self, primary: ProviderId, chain: Vec<FallbackTarget>) -> Self {
        self.fallbacks.insert(primary, chain);
        self
    }

    /// Which errors trigger fallback.
    #[must_use]
    pub fn fallback_policy(mut self, policy: FallbackPolicy) -> Self {
        self.fallback_policy = policy;
        self
    }

    /// Retry policy applied per provider (default: 3 attempts, 500 ms to 30 s backoff).
    #[must_use]
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// Circuit breaker settings applied to every provider.
    #[must_use]
    pub fn circuit_breaker(mut self, cfg: CircuitBreakerConfig) -> Self {
        self.breaker_cfg = cfg;
        self
    }

    /// Clock for circuit breakers (inject a manual clock in tests).
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Receives every attempt.
    #[must_use]
    pub fn observer(mut self, observer: Arc<dyn InvocationObserver>) -> Self {
        self.hooks.observer = Some(observer);
        self
    }

    /// Receives token usage.
    #[must_use]
    pub fn usage_sink(mut self, sink: Arc<dyn UsageSink>) -> Self {
        self.hooks.usage_sink = Some(sink);
        self
    }

    /// Records provider metrics (the `craft_provider_*` catalog entries).
    #[must_use]
    pub fn metrics(mut self, metrics: MetricsRegistry) -> Self {
        self.hooks.metrics = Some(metrics);
        self
    }

    /// Builds the router.
    ///
    /// # Errors
    /// `Configuration` when the default binding names an unregistered provider.
    pub fn build(self) -> ProviderResult<ProviderRouter> {
        if let Some(d) = &self.default
            && self.registry.get(&d.provider).is_none()
        {
            return Err(ProviderError::configuration(format!(
                "default provider {} is not registered",
                d.provider
            )));
        }
        let id = match self.id {
            Some(id) => id,
            None => ProviderId::new("router")
                .map_err(|_| ProviderError::configuration("invalid router id"))?,
        };
        Ok(ProviderRouter {
            id,
            registry: self.registry,
            default: self.default,
            default_fallbacks: self.default_fallbacks,
            fallbacks: self.fallbacks,
            fallback_policy: self.fallback_policy,
            retry: self.retry,
            breaker_cfg: self.breaker_cfg,
            clock: self.clock,
            breakers: Mutex::new(HashMap::new()),
            hooks: Arc::new(self.hooks),
        })
    }
}

/// Routes calls across registered providers. See the [module docs](self).
#[derive(Debug)]
pub struct ProviderRouter {
    id: ProviderId,
    registry: Arc<ProviderRegistry>,
    default: Option<ProviderBinding>,
    default_fallbacks: Vec<FallbackTarget>,
    fallbacks: BTreeMap<ProviderId, Vec<FallbackTarget>>,
    fallback_policy: FallbackPolicy,
    retry: RetryPolicy,
    breaker_cfg: CircuitBreakerConfig,
    clock: Arc<dyn Clock>,
    breakers: Mutex<HashMap<ProviderId, Arc<CircuitBreaker>>>,
    hooks: Arc<Hooks>,
}

impl ProviderRouter {
    /// Starts a builder over `registry`.
    #[must_use]
    pub fn builder(registry: Arc<ProviderRegistry>) -> ProviderRouterBuilder {
        ProviderRouterBuilder {
            id: None,
            registry,
            default: None,
            default_fallbacks: Vec::new(),
            fallbacks: BTreeMap::new(),
            fallback_policy: FallbackPolicy::default(),
            retry: RetryPolicy::new(3)
                .with_backoff(Duration::from_millis(500), Duration::from_secs(30)),
            breaker_cfg: CircuitBreakerConfig::default(),
            clock: Arc::new(SystemClock::new()),
            hooks: Hooks::default(),
        }
    }

    /// The registry the router resolves against.
    #[must_use]
    pub fn registry(&self) -> &Arc<ProviderRegistry> {
        &self.registry
    }

    /// Resolves hints to a provider and model override
    /// (agent > session > project > default).
    ///
    /// # Errors
    /// `Configuration` when nothing selects a provider and there is no default.
    pub fn resolve(&self, hints: &RouteHints) -> ProviderResult<Resolution> {
        let levels = [
            (&hints.agent, BindingSource::Agent),
            (&hints.session, BindingSource::Session),
            (&hints.project, BindingSource::Project),
            (&self.default, BindingSource::Default),
        ];
        for (binding, source) in levels {
            if let Some(b) = binding {
                return Ok(Resolution {
                    provider: b.provider.clone(),
                    model: hints.model_override.clone().or_else(|| b.model.clone()),
                    source,
                });
            }
        }
        Err(ProviderError::configuration(
            "no provider selected and the router has no default",
        ))
    }

    /// Current circuit state for a provider (`Closed` if it has not been used).
    #[must_use]
    pub fn circuit_state(&self, provider: &ProviderId) -> CircuitState {
        self.breakers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(provider)
            .map_or(CircuitState::Closed, |b| b.state())
    }

    fn breaker_for(&self, id: &ProviderId) -> Arc<CircuitBreaker> {
        let mut map = self.breakers.lock().unwrap_or_else(PoisonError::into_inner);
        map.entry(id.clone())
            .or_insert_with(|| {
                Arc::new(CircuitBreaker::new(
                    id.as_str(),
                    &self.breaker_cfg,
                    self.clock.clone(),
                ))
            })
            .clone()
    }

    fn plan(&self, request: &ChatRequest, hints: &RouteHints) -> ProviderResult<Vec<Target>> {
        let res = self.resolve(hints)?;
        let model = res.model.unwrap_or_else(|| request.model.clone());
        let primary = self.registry.require(&res.provider)?;
        let mut targets = vec![Target {
            id: res.provider.clone(),
            provider: primary,
            model: model.clone(),
        }];
        let chain = self
            .fallbacks
            .get(&res.provider)
            .unwrap_or(&self.default_fallbacks);
        for f in chain {
            if targets.iter().any(|t| t.id == f.provider) {
                continue;
            }
            match self.registry.get(&f.provider) {
                Some(p) => targets.push(Target {
                    id: f.provider.clone(),
                    provider: p,
                    model: f.model.clone().unwrap_or_else(|| model.clone()),
                }),
                None => {
                    tracing::warn!(provider = %f.provider, "fallback provider is not registered; skipping")
                }
            }
        }
        Ok(targets)
    }

    async fn execute<T, F, Fut>(
        &self,
        request: &ChatRequest,
        ctx: &CallContext,
        streaming: bool,
        op: F,
    ) -> ProviderResult<T>
    where
        F: Fn(AttemptEnv) -> Fut,
        Fut: Future<Output = ProviderResult<T>>,
    {
        ctx.check()?;
        let targets = self.plan(request, &ctx.route)?;
        let state = Arc::new(CallState::default());
        let input_chars = request_chars(request);
        let run = async {
            let mut last: Option<ProviderError> = None;
            for (i, target) in targets.iter().enumerate() {
                let breaker = self.breaker_for(&target.id);
                let mut req = request.clone();
                req.model = target.model.clone();
                let (req_r, breaker_r, op_r, state_r) = (&req, &breaker, &op, &state);
                let hooks = &self.hooks;
                let result = retry_async(
                    &self.retry,
                    Idempotency::Idempotent,
                    &ctx.cancel,
                    classify_retry,
                    move |provider_attempt| async move {
                        let attempt_no = state_r.next_attempt();
                        let mut reporter = AttemptReporter::begin(
                            hooks.clone(),
                            state_r.clone(),
                            ctx,
                            attempt_no,
                            provider_attempt,
                            target.id.clone(),
                            target.model.clone(),
                            streaming,
                            input_chars,
                        );
                        let permit = match breaker_r.try_acquire() {
                            Ok(p) => p,
                            Err(open) => {
                                let e = ProviderError::unavailable(
                                    Some(open.retry_after),
                                    format!(
                                        "circuit breaker for provider {} is {:?}",
                                        target.id, open.state
                                    ),
                                )
                                .with_provider(target.id.as_str());
                                reporter.finish_rejected(&e);
                                return Err(e);
                            }
                        };
                        let mut actx = ctx.clone();
                        actx.attempt = attempt_no;
                        let env = AttemptEnv {
                            provider: target.provider.clone(),
                            request: req_r.clone(),
                            ctx: actx,
                            reporter,
                            breaker: breaker_r.clone(),
                        };
                        match op_r(env).await {
                            Ok(v) => {
                                if streaming {
                                    // The verdict for a stream is given when it ends
                                    // (see `RoutedStream`); dropping is neutral.
                                    drop(permit);
                                } else {
                                    permit.record_success();
                                }
                                Ok(v)
                            }
                            Err(e) => {
                                if is_health_failure(&e) {
                                    permit.record_failure();
                                } else if e.is_cancelled() {
                                    drop(permit);
                                } else {
                                    permit.record_success();
                                }
                                Err(e)
                            }
                        }
                    },
                )
                .await;
                match result {
                    Ok(v) => return Ok(v),
                    Err(re) => {
                        let e = unwrap_retry(re);
                        let has_next = i + 1 < targets.len();
                        if has_next && self.fallback_policy.allows(&e) {
                            tracing::warn!(
                                provider = %target.id,
                                error_kind = e.kind().label(),
                                "provider failed; falling back"
                            );
                            state.set_fallback_from(target.id.clone());
                            last = Some(e);
                            continue;
                        }
                        return Err(e);
                    }
                }
            }
            Err(last.unwrap_or_else(|| ProviderError::unavailable(None, "no provider available")))
        };
        match ctx.deadline {
            Some(d) => match tokio::time::timeout_at(d, run).await {
                Ok(r) => r,
                Err(_) => Err(ProviderError::timeout("call deadline exceeded")),
            },
            None => run.await,
        }
    }
}

/// What the router adds to a response's `provider_metadata`: the provider that
/// answered and the call-wide attempt number. Streams carry it as a
/// `ProviderMetadata` event just before `Finish`.
fn route_metadata(provider: &ProviderId, attempt: u32) -> Metadata {
    let mut m = Metadata::new();
    m.insert("routed_provider".into(), provider.as_str().into());
    m.insert("routed_attempt".into(), attempt.into());
    m
}

#[async_trait]
impl Provider for ProviderRouter {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.registry
            .all()
            .iter()
            .fold(ProviderCapabilities::NONE, |acc, p| {
                acc.union(p.capabilities())
            })
    }

    async fn list_models(&self, ctx: &CallContext) -> ProviderResult<Vec<ModelInfo>> {
        let res = self.resolve(&ctx.route)?;
        self.registry.require(&res.provider)?.list_models(ctx).await
    }

    async fn model_metadata(
        &self,
        model: &ModelId,
        ctx: &CallContext,
    ) -> ProviderResult<ModelInfo> {
        let res = self.resolve(&ctx.route)?;
        let model = res.model.unwrap_or_else(|| model.clone());
        self.registry
            .require(&res.provider)?
            .model_metadata(&model, ctx)
            .await
    }

    async fn complete(
        &self,
        request: ChatRequest,
        ctx: &CallContext,
    ) -> ProviderResult<ChatResponse> {
        request.validate()?;
        self.execute(&request, ctx, false, |env| async move {
            let AttemptEnv {
                provider,
                request,
                ctx,
                mut reporter,
                ..
            } = env;
            let attempt = ctx.attempt;
            match provider.complete(request, &ctx).await {
                Ok(mut resp) => {
                    reporter.set_output_chars(content_chars(&resp.content));
                    let usage = reporter.finish_success(resp.finish_reason, resp.usage.clone());
                    resp.usage = Some(usage);
                    resp.provider_metadata
                        .extend(route_metadata(provider.id(), attempt));
                    Ok(resp)
                }
                Err(e) => {
                    reporter.finish_failed(&e);
                    Err(e)
                }
            }
        })
        .await
    }

    async fn stream(&self, request: ChatRequest, ctx: &CallContext) -> ProviderResult<ChatStream> {
        request.validate()?;
        self.execute(&request, ctx, true, |env| async move {
            let AttemptEnv {
                provider,
                request,
                ctx,
                mut reporter,
                breaker,
            } = env;
            let route = route_metadata(provider.id(), ctx.attempt);
            let mut stream = match provider.stream(request, &ctx).await {
                Ok(s) => s,
                Err(e) => {
                    reporter.finish_failed(&e);
                    return Err(e);
                }
            };
            let first = tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => Some(Err(ProviderError::cancelled())),
                item = stream.next() => item,
            };
            let failure = match first {
                None => ProviderError::stream_interrupted("stream ended before its first event"),
                Some(item) => match normalize_item(item) {
                    Ok(ev) => {
                        let token = stream.cancel_token().clone();
                        let routed = RoutedStream::new(ev, stream, reporter, breaker, route);
                        return Ok(ChatStream::new(routed.boxed(), token));
                    }
                    Err(e) => e,
                },
            };
            reporter.finish_failed(&failure);
            Err(failure)
        })
        .await
    }
}
