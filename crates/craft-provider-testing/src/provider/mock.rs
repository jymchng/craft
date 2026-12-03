//! [`MockedProvider`]: the `Provider` implementation.

use std::fmt;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use async_trait::async_trait;
use craft_domain::entities::ModelInfo;
use craft_domain::names::{ModelId, ProviderId};
use craft_observability::Redactor;
use craft_provider::router::{chars_to_tokens, request_chars};
use craft_provider::{
    CallContext, ChatRequest, ChatResponse, ChatStream, EventStream, GenerationParams, Metadata,
    Provider, ProviderCapabilities, ProviderError, ProviderErrorKind, ProviderResult, StreamEvent,
    Usage, check_provider_supported, check_request_supported,
};
use futures::{Stream, StreamExt};
use tokio_util::sync::CancellationToken;

use super::builder::MockedProviderBuilder;
use super::matcher::InvocationView;
use super::record::{
    Invocation, InvocationContext, InvocationOutcome, MockAssertionError, ScenarioSelection,
    Stored, StreamRecord, StreamStatus,
};
use super::response::Defaults;
use super::scenario::{Outcome, Scenario, ScenarioStatus, SlotState};
use super::script::{PlayItem, play, prepare, wait_latency};

/// Prefix of the error message returned when no scenario matches and no fallback is
/// configured. See [`MockedProvider::is_exhaustion_error`].
pub const EXHAUSTED_MARKER: &str = "mock scenarios exhausted";

/// Immutable configuration, fixed at build time.
#[derive(Debug)]
pub(crate) struct Config {
    pub id: ProviderId,
    pub caps: ProviderCapabilities,
    pub models: Vec<ModelInfo>,
    pub strict_models: bool,
    pub enforce_context_window: bool,
    pub default_params: GenerationParams,
    pub default_usage: Option<Usage>,
    pub provider_metadata: Metadata,
    pub scenarios: Vec<Scenario>,
    pub fallback: Option<Arc<Outcome>>,
    pub redactor: Option<Arc<Redactor>>,
}

/// The only mutable state. Every access is a short synchronous critical section; the
/// guard is never held across an `.await` (no function that takes it is `async`).
#[derive(Debug)]
struct State {
    epoch: u64,
    next_index: u64,
    first_index: u64,
    slots: Vec<SlotState>,
    records: Vec<Stored>,
}

#[derive(Debug)]
struct Inner {
    cfg: Config,
    state: Mutex<State>,
}

/// A deterministic, network-free implementation of the production
/// [`Provider`] trait for runtime, orchestration and router tests.
///
/// # When to use it
///
/// `MockedProvider` is the **lowest-cost layer**: it replaces the whole provider, so
/// no HTTP, serialisation or wire format is involved. Use it to test everything
/// *above* the `Provider` trait (agent loop, tool execution, sessions, retry/fallback
/// in the router). Do **not** use it to test an adapter's wire format; use
/// `MockedTransport` for adapters and `MockedProviderServer` for the real HTTP client.
///
/// # Cloning
///
/// `Clone` is cheap and shares all state. Hand a clone (or `Arc::new(mock.clone())`
/// as `Arc<dyn Provider>`) to the code under test and keep the original to inspect
/// invocations.
///
/// # Scenario semantics
///
/// Scenarios are consulted in **definition order**. An invocation takes the first
/// scenario that (a) still has uses left and (b) whose [`InvocationMatcher`](super::InvocationMatcher)
/// accepts it, and consumes one use. A scenario that does not match is skipped and
/// not consumed, so predicates can interleave (`when tools present` / `when last
/// message is a tool result`). If nothing is eligible the **fallback** (the response
/// set with the builder-level `respond_with_*`/`stream_chunks`/`fail_with`) is used
/// without consuming anything; with no fallback the call fails with a
/// `Configuration` error whose message starts with [`EXHAUSTED_MARKER`], and the
/// invocation is recorded as [`ScenarioSelection::Exhausted`]. The mock never panics
/// on exhaustion.
///
/// Requests rejected *before* scenario selection (unsupported capability, invalid
/// request, cancelled/expired context, unknown model with `strict_models`, context
/// window with `enforce_context_window`) consume no scenario and are recorded as
/// [`ScenarioSelection::Rejected`].
///
/// # Concurrency
///
/// Invocation numbering, scenario selection and recording happen in **one short
/// critical section** under a `std::sync::Mutex`, in the order calls *arrive* at the
/// lock. Consequently 64 concurrent calls consume 64 distinct scenario uses with no
/// duplicates and no skips, and `invocations()[i].index == i`. The lock is never held
/// across `.await`. Matcher closures run inside the critical section: keep them
/// quick and never call back into the same provider. What happens *after* selection
/// (latency, streaming) is concurrent and unordered.
///
/// # Streams and cancellation
///
/// `stream()` emits production [`StreamEvent`]s in a [`ChatStream`]. Dropping the
/// stream, calling `ChatStream::cancel`, or cancelling `CallContext::cancel` stops it
/// promptly (even in the middle of a scripted delay) and the invocation is recorded as
/// [`StreamStatus::Cancelled`]. `complete()` and `stream()` of the same scenario
/// accumulate to the same [`ChatResponse`].
///
/// # Example
///
/// ```
/// use craft_domain::names::ModelId;
/// use craft_provider::{CallContext, ChatRequest, FinishReason, Message, Provider};
/// use craft_provider_testing::provider::MockedProvider;
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() {
/// let mock = MockedProvider::builder()
///     .model("mock-model")
///     .respond_with_text("Hello, world!")
///     .build()
///     .unwrap();
///
/// let request = ChatRequest::new(ModelId::new("mock-model").unwrap(), vec![Message::user("hi")]);
/// let response = mock.complete(request, &CallContext::new()).await.unwrap();
/// assert_eq!(response.text(), "Hello, world!");
/// assert_eq!(response.finish_reason, FinishReason::Stop);
///
/// mock.assert_invocation_count(1);
/// # }
/// ```
#[derive(Clone)]
pub struct MockedProvider {
    inner: Arc<Inner>,
}

impl fmt::Debug for MockedProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockedProvider")
            .field("id", &self.inner.cfg.id.as_str())
            .field(
                "models",
                &self
                    .inner
                    .cfg
                    .models
                    .iter()
                    .map(|m| m.id.as_str())
                    .collect::<Vec<_>>(),
            )
            .field("scenarios", &self.inner.cfg.scenarios.len())
            .field("invocations", &self.invocation_count())
            .finish_non_exhaustive()
    }
}

/// Everything `begin` decided, so `complete`/`stream` can run without the lock.
struct Begun {
    index: u64,
    epoch: u64,
    plan: Result<Arc<Outcome>, ProviderError>,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn model_info(&self, model: &str) -> Option<&ModelInfo> {
        self.cfg.models.iter().find(|m| m.id.as_str() == model)
    }

    fn effective_params(&self, p: &GenerationParams) -> GenerationParams {
        let d = &self.cfg.default_params;
        let mut extra = d.extra.clone();
        extra.extend(p.extra.clone());
        GenerationParams {
            temperature: p.temperature.or(d.temperature),
            max_tokens: p.max_tokens.or(d.max_tokens),
            top_p: p.top_p.or(d.top_p),
            stop: if p.stop.is_empty() {
                d.stop.clone()
            } else {
                p.stop.clone()
            },
            reasoning_effort: p.reasoning_effort.or(d.reasoning_effort),
            seed: p.seed.or(d.seed),
            extra,
        }
    }

    /// Checks done before scenario selection, in the order a real adapter does them.
    fn pre_check(
        &self,
        request: &ChatRequest,
        streaming: bool,
        ctx: &CallContext,
    ) -> Option<ProviderError> {
        let id = self.cfg.id.as_str();
        let run = || -> ProviderResult<()> {
            ctx.check()?;
            request.validate()?;
            let info = self.model_info(request.model.as_str());
            if info.is_none() && self.cfg.strict_models {
                return Err(ProviderError::model_not_found(format!(
                    "model {} is not configured on mock provider {id}",
                    request.model
                ))
                .with_status(404));
            }
            check_provider_supported(request, &self.cfg.caps, streaming)?;
            // Unknown models (lenient mode) borrow the first configured model's caps.
            if let Some(info) = info.or_else(|| self.cfg.models.first()) {
                check_request_supported(request, &info.capabilities, streaming)?;
                if self.cfg.enforce_context_window {
                    let needed = chars_to_tokens(request_chars(request));
                    if needed > u64::from(info.capabilities.context_window) {
                        return Err(ProviderError::context_length_exceeded(format!(
                            "estimated {needed} prompt tokens exceed the {}-token context window",
                            info.capabilities.context_window
                        ))
                        .with_status(400));
                    }
                }
            }
            Ok(())
        };
        run().err().map(|e| e.with_provider(id))
    }

    /// Allocates the invocation index, selects a scenario and records the call, all in
    /// one critical section.
    fn begin(&self, request: &ChatRequest, ctx: &CallContext, streaming: bool) -> Begun {
        let rejection = self.pre_check(request, streaming, ctx);
        let mut inv = Invocation {
            index: 0,
            provider_id: self.cfg.id.clone(),
            model: request.model.clone(),
            streaming,
            request: request.clone(),
            effective_params: self.effective_params(&request.params),
            context: InvocationContext::from_ctx(ctx),
            scenario: ScenarioSelection::Rejected,
            outcome: InvocationOutcome::Pending,
        };
        let mut st = self.lock();
        let index = st.next_index;
        st.next_index += 1;
        inv.index = index;
        let plan = match rejection {
            Some(e) => Err(e.with_request_id(format!("mock-req-{index}"))),
            None => match self.select(&mut st, &inv, ctx) {
                Ok((selection, outcome)) => {
                    inv.scenario = selection;
                    Ok(outcome)
                }
                Err(e) => {
                    inv.scenario = ScenarioSelection::Exhausted;
                    Err(e)
                }
            },
        };
        if let Err(e) = &plan {
            inv.outcome = InvocationOutcome::Error(e.clone());
        }
        let epoch = st.epoch;
        st.records.push(Stored {
            inv,
            stream_token: None,
        });
        Begun { index, epoch, plan }
    }

    fn select(
        &self,
        st: &mut State,
        inv: &Invocation,
        ctx: &CallContext,
    ) -> ProviderResult<(ScenarioSelection, Arc<Outcome>)> {
        let view = InvocationView {
            index: inv.index,
            streaming: inv.streaming,
            request: &inv.request,
            context: ctx,
        };
        for (i, (sc, slot)) in self
            .cfg
            .scenarios
            .iter()
            .zip(st.slots.iter_mut())
            .enumerate()
        {
            if sc.available(*slot) && sc.matcher.matches(&view) {
                slot.consumed += 1;
                return Ok((
                    ScenarioSelection::Scenario {
                        index: i,
                        label: sc.label.clone(),
                    },
                    sc.outcome.clone(),
                ));
            }
        }
        if let Some(fb) = &self.cfg.fallback {
            return Ok((ScenarioSelection::Fallback, fb.clone()));
        }
        let remaining = self
            .cfg
            .scenarios
            .iter()
            .zip(st.slots.iter())
            .filter(|(sc, slot)| sc.available(**slot))
            .count();
        Err(ProviderError::configuration(format!(
            "{EXHAUSTED_MARKER}: provider {} invocation #{} (model {}, {}) matched no scenario; \
             {} defined, {remaining} with uses left; no fallback configured",
            self.cfg.id,
            inv.index,
            inv.model,
            if inv.streaming { "stream" } else { "complete" },
            self.cfg.scenarios.len(),
        ))
        .with_provider(self.cfg.id.as_str())
        .with_request_id(format!("mock-req-{}", inv.index)))
    }

    fn with_record(&self, index: u64, epoch: u64, f: impl FnOnce(&mut Stored)) {
        let mut st = self.lock();
        if st.epoch != epoch || index < st.first_index {
            return;
        }
        let Ok(pos) = usize::try_from(index - st.first_index) else {
            return;
        };
        if let Some(s) = st.records.get_mut(pos) {
            f(s);
        }
    }

    fn finish_complete(&self, b: &Begun, result: &ProviderResult<ChatResponse>) {
        self.with_record(b.index, b.epoch, |s| {
            s.inv.outcome = match result {
                Ok(r) => InvocationOutcome::Response(Box::new(r.clone())),
                Err(e) => InvocationOutcome::Error(e.clone()),
            };
        });
    }

    fn finish_error(&self, b: &Begun, e: &ProviderError) {
        self.with_record(b.index, b.epoch, |s| {
            s.inv.outcome = InvocationOutcome::Error(e.clone());
        });
    }

    fn attach_stream(&self, b: &Begun, token: CancellationToken) {
        self.with_record(b.index, b.epoch, |s| {
            s.inv.outcome = InvocationOutcome::Stream(StreamRecord {
                status: StreamStatus::InProgress,
                events: Vec::new(),
            });
            s.stream_token = Some(token);
        });
    }

    fn defaults(&self) -> Defaults<'_> {
        Defaults {
            usage: self.cfg.default_usage.as_ref(),
            metadata: &self.cfg.provider_metadata,
        }
    }

    /// The script for `outcome`, with provider defaults resolved.
    fn script_for(&self, outcome: &Outcome, request: &ChatRequest, index: u64) -> Vec<PlayItem> {
        let to_error = |e: &super::MockError| e.to_provider_error_for(&self.cfg.id, index);
        let start = StreamEvent::Start {
            id: Some(format!("mock-resp-{index}")),
            model: Some(request.model.as_str().to_owned()),
            request_id: Some(format!("mock-req-{index}")),
        };
        match outcome {
            Outcome::Respond(r) => {
                let chunks = r
                    .resolve(&self.defaults(), request.model.as_str(), index)
                    .to_chunks();
                // Derived chunks carry their own Start/Finish, so `prepare` adds nothing.
                prepare(&chunks, start, to_error)
            }
            Outcome::Script(chunks) => prepare(chunks, start, to_error),
            Outcome::Fail(_) => Vec::new(),
        }
    }
}

/// Wraps the played stream to record what the consumer actually received.
struct RecordingStream {
    inner: EventStream,
    owner: Arc<Inner>,
    index: u64,
    epoch: u64,
    token: CancellationToken,
}

impl Stream for RecordingStream {
    type Item = ProviderResult<StreamEvent>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.inner.poll_next_unpin(cx) {
            Poll::Ready(Some(item)) => {
                let ev = StreamEvent::from_item(item.clone());
                this.owner.with_record(this.index, this.epoch, |s| {
                    if let InvocationOutcome::Stream(rec) = &mut s.inv.outcome {
                        if rec.status == StreamStatus::InProgress {
                            match &ev {
                                StreamEvent::Finish { .. } => rec.status = StreamStatus::Finished,
                                StreamEvent::Error(e) => {
                                    rec.status = StreamStatus::Failed(e.clone());
                                }
                                _ => {}
                            }
                        }
                        rec.events.push(ev);
                    }
                });
                Poll::Ready(Some(item))
            }
            Poll::Ready(None) => {
                let cancelled = this.token.is_cancelled();
                this.owner.with_record(this.index, this.epoch, |s| {
                    if let InvocationOutcome::Stream(rec) = &mut s.inv.outcome
                        && rec.status == StreamStatus::InProgress
                    {
                        rec.status = if cancelled {
                            StreamStatus::Cancelled
                        } else {
                            StreamStatus::Truncated
                        };
                    }
                });
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl MockedProvider {
    pub(crate) fn from_config(cfg: Config) -> Self {
        let slots = vec![SlotState::default(); cfg.scenarios.len()];
        Self {
            inner: Arc::new(Inner {
                cfg,
                state: Mutex::new(State {
                    epoch: 0,
                    next_index: 0,
                    first_index: 0,
                    slots,
                    records: Vec::new(),
                }),
            }),
        }
    }

    /// Starts a builder.
    #[must_use]
    pub fn builder() -> MockedProviderBuilder {
        MockedProviderBuilder::new()
    }

    /// The provider id.
    #[must_use]
    pub fn provider_id(&self) -> &ProviderId {
        &self.inner.cfg.id
    }

    /// Whether `error` is the error returned when no scenario matched and no fallback
    /// was configured.
    ///
    /// ```
    /// use craft_provider::{CallContext, ChatRequest, Message, Provider};
    /// use craft_domain::names::ModelId;
    /// use craft_provider_testing::provider::MockedProvider;
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() {
    /// let mock = MockedProvider::builder().scenario().respond_with_text("only once").build().unwrap();
    /// let req = || ChatRequest::new(ModelId::new("mock-model").unwrap(), vec![Message::user("x")]);
    /// mock.complete(req(), &CallContext::new()).await.unwrap();
    /// let err = mock.complete(req(), &CallContext::new()).await.unwrap_err();
    /// assert!(MockedProvider::is_exhaustion_error(&err));
    /// # }
    /// ```
    #[must_use]
    pub fn is_exhaustion_error(error: &ProviderError) -> bool {
        matches!(error.kind(), ProviderErrorKind::Configuration)
            && error.detail().starts_with(EXHAUSTED_MARKER)
    }

    // ---- inspection -----------------------------------------------------------

    /// All recorded invocations in arrival order (snapshots).
    #[must_use]
    pub fn invocations(&self) -> Vec<Invocation> {
        self.inner
            .lock()
            .records
            .iter()
            .map(Stored::snapshot)
            .collect()
    }

    /// Number of recorded invocations (since construction, `clear()` or `reset()`).
    #[must_use]
    pub fn invocation_count(&self) -> usize {
        self.inner.lock().records.len()
    }

    /// The most recent invocation.
    #[must_use]
    pub fn last_invocation(&self) -> Option<Invocation> {
        self.inner.lock().records.last().map(Stored::snapshot)
    }

    /// The invocation with this (0-based, arrival-order) index, if still recorded.
    #[must_use]
    pub fn invocation(&self, index: u64) -> Option<Invocation> {
        let st = self.inner.lock();
        let pos = usize::try_from(index.checked_sub(st.first_index)?).ok()?;
        st.records.get(pos).map(Stored::snapshot)
    }

    /// Forgets recorded invocations. Scenario consumption and the invocation counter
    /// are unaffected (the next invocation keeps counting). Streams still in flight
    /// keep working; their records are gone.
    pub fn clear(&self) {
        let mut st = self.inner.lock();
        st.first_index = st.next_index;
        st.records.clear();
    }

    /// Clears recordings **and** restores every scenario to unconsumed and the
    /// invocation counter to 0, as if freshly built. In-flight streams stop recording.
    pub fn reset(&self) {
        let mut st = self.inner.lock();
        st.epoch += 1;
        st.next_index = 0;
        st.first_index = 0;
        st.records.clear();
        for s in &mut st.slots {
            *s = SlotState::default();
        }
    }

    /// Consumption state of every scenario, in definition order.
    #[must_use]
    pub fn scenario_status(&self) -> Vec<ScenarioStatus> {
        let st = self.inner.lock();
        self.inner
            .cfg
            .scenarios
            .iter()
            .zip(st.slots.iter())
            .enumerate()
            .map(|(index, (sc, slot))| ScenarioStatus {
                index,
                label: sc.label.clone(),
                consumed: slot.consumed,
                times: sc.times,
            })
            .collect()
    }

    /// Structured diagnostics for all invocations; content-free unless
    /// [`Diagnostics::with_content`] is used.
    #[must_use]
    pub fn diagnostics(&self) -> Diagnostics {
        Diagnostics {
            provider: self.inner.cfg.id.clone(),
            invocations: self.invocations(),
            scenarios: self.scenario_status(),
            redactor: self.inner.cfg.redactor.clone(),
            content: false,
        }
    }

    // ---- assertions -----------------------------------------------------------

    fn observed(&self) -> String {
        let n = self.invocation_count();
        let invs = self.invocations();
        let lines: Vec<String> = invs.iter().map(|i| i.display().to_string()).collect();
        if lines.is_empty() {
            format!("{n} invocations")
        } else {
            format!("{n} invocations:\n    {}", lines.join("\n    "))
        }
    }

    /// Checks the number of recorded invocations.
    ///
    /// # Errors
    /// [`MockAssertionError`] describing the recorded invocations (content-free).
    pub fn check_invocation_count(&self, expected: usize) -> Result<(), MockAssertionError> {
        let n = self.invocation_count();
        if n == expected {
            Ok(())
        } else {
            Err(MockAssertionError {
                expectation: format!("expected {expected} invocations"),
                observed: self.observed(),
            })
        }
    }

    /// Panicking form of [`check_invocation_count`](Self::check_invocation_count) for
    /// use in tests.
    ///
    /// # Panics
    /// When the count differs; the message lists invocation summaries (no content).
    #[track_caller]
    pub fn assert_invocation_count(&self, expected: usize) {
        if let Err(e) = self.check_invocation_count(expected) {
            panic!("{e}");
        }
    }

    /// Checks that at least one invocation was recorded.
    ///
    /// # Errors
    /// [`MockAssertionError`] when nothing was recorded.
    pub fn check_called(&self) -> Result<(), MockAssertionError> {
        if self.invocation_count() > 0 {
            Ok(())
        } else {
            Err(MockAssertionError {
                expectation: "expected at least one invocation".to_owned(),
                observed: self.observed(),
            })
        }
    }

    /// Panicking form of [`check_called`](Self::check_called).
    ///
    /// # Panics
    /// When nothing was recorded.
    #[track_caller]
    pub fn assert_called(&self) {
        if let Err(e) = self.check_called() {
            panic!("{e}");
        }
    }

    /// Panicking check that nothing was recorded.
    ///
    /// # Panics
    /// When any invocation was recorded.
    #[track_caller]
    pub fn assert_not_called(&self) {
        if let Err(e) = self.check_invocation_count(0) {
            panic!("{e}");
        }
    }

    /// Checks that every scenario has been consumed (see
    /// [`ScenarioStatus::is_consumed`]).
    ///
    /// # Errors
    /// [`MockAssertionError`] naming the unconsumed scenarios.
    pub fn check_all_scenarios_consumed(&self) -> Result<(), MockAssertionError> {
        let left: Vec<String> = self
            .scenario_status()
            .into_iter()
            .filter(|s| !s.is_consumed())
            .map(|s| {
                format!(
                    "#{}{} used {}/{}",
                    s.index,
                    s.label.map(|l| format!("({l})")).unwrap_or_default(),
                    s.consumed,
                    s.times.map_or("inf".to_owned(), |t| t.to_string())
                )
            })
            .collect();
        if left.is_empty() {
            Ok(())
        } else {
            Err(MockAssertionError {
                expectation: "expected every scenario to be consumed".to_owned(),
                observed: format!("unconsumed: {}", left.join(", ")),
            })
        }
    }

    /// Panicking form of
    /// [`check_all_scenarios_consumed`](Self::check_all_scenarios_consumed).
    ///
    /// # Panics
    /// When a scenario is unconsumed.
    #[track_caller]
    pub fn assert_all_scenarios_consumed(&self) {
        if let Err(e) = self.check_all_scenarios_consumed() {
            panic!("{e}");
        }
    }

    /// Checks a predicate against invocation `index`. `description` names the
    /// expectation in the failure message; the predicate receives the full recorded
    /// invocation (including prompt content), but failure output stays content-free.
    ///
    /// ```
    /// use craft_provider::{CallContext, ChatRequest, Message, Provider};
    /// use craft_domain::names::ModelId;
    /// use craft_provider_testing::provider::MockedProvider;
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() {
    /// let mock = MockedProvider::builder().respond_with_text("ok").build().unwrap();
    /// let req = ChatRequest::new(ModelId::new("mock-model").unwrap(), vec![Message::user("weather in Oslo")]);
    /// mock.complete(req, &CallContext::new()).await.unwrap();
    ///
    /// mock.check_invocation(0, "last user message mentions Oslo", |i| {
    ///     i.last_user_text().is_some_and(|t| t.contains("Oslo"))
    /// })
    /// .unwrap();
    /// assert!(mock.check_invocation(0, "was streaming", |i| i.streaming).is_err());
    /// # }
    /// ```
    ///
    /// # Errors
    /// [`MockAssertionError`] when the invocation is missing or the predicate is false.
    pub fn check_invocation(
        &self,
        index: u64,
        description: &str,
        predicate: impl FnOnce(&Invocation) -> bool,
    ) -> Result<(), MockAssertionError> {
        match self.invocation(index) {
            None => Err(MockAssertionError {
                expectation: format!("invocation #{index}: {description}"),
                observed: format!("invocation #{index} was not recorded; {}", self.observed()),
            }),
            Some(inv) if predicate(&inv) => Ok(()),
            Some(inv) => Err(MockAssertionError {
                expectation: format!("invocation #{index}: {description}"),
                observed: inv.display().to_string(),
            }),
        }
    }

    /// Panicking form of [`check_invocation`](Self::check_invocation).
    ///
    /// # Panics
    /// When the check fails.
    #[track_caller]
    pub fn assert_invocation(
        &self,
        index: u64,
        description: &str,
        predicate: impl FnOnce(&Invocation) -> bool,
    ) {
        if let Err(e) = self.check_invocation(index, description, predicate) {
            panic!("{e}");
        }
    }
}

/// A printable report of a provider's invocations and scenarios. Content-free unless
/// [`with_content`](Self::with_content) is called; content is then redacted with the
/// provider's [`Redactor`].
///
/// ```
/// use craft_provider::{CallContext, ChatRequest, Message, Provider};
/// use craft_domain::names::ModelId;
/// use craft_provider_testing::provider::MockedProvider;
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() {
/// let mock = MockedProvider::builder().respond_with_text("ok").build().unwrap();
/// let req = ChatRequest::new(ModelId::new("mock-model").unwrap(), vec![Message::user("private words")]);
/// mock.complete(req, &CallContext::new()).await.unwrap();
///
/// assert!(!mock.diagnostics().to_string().contains("private words"));
/// assert!(mock.diagnostics().with_content().to_string().contains("private words"));
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct Diagnostics {
    provider: ProviderId,
    invocations: Vec<Invocation>,
    scenarios: Vec<ScenarioStatus>,
    redactor: Option<Arc<Redactor>>,
    content: bool,
}

impl Diagnostics {
    /// Includes (redacted, truncated) message content.
    #[must_use]
    pub fn with_content(mut self) -> Self {
        self.content = true;
        self
    }
}

impl fmt::Display for Diagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "MockedProvider {}: {} invocations, {} scenarios",
            self.provider,
            self.invocations.len(),
            self.scenarios.len()
        )?;
        for s in &self.scenarios {
            writeln!(
                f,
                "  scenario #{}{} used {}/{}",
                s.index,
                s.label
                    .as_ref()
                    .map(|l| format!("({l})"))
                    .unwrap_or_default(),
                s.consumed,
                s.times.map_or("inf".to_owned(), |t| t.to_string())
            )?;
        }
        for inv in &self.invocations {
            let mut d = inv.display();
            if self.content {
                d = d.with_content();
            }
            if let Some(r) = &self.redactor {
                d = d.with_redactor(r);
            }
            writeln!(f, "  {d}")?;
        }
        Ok(())
    }
}

#[async_trait]
impl Provider for MockedProvider {
    fn id(&self) -> &ProviderId {
        &self.inner.cfg.id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.inner.cfg.caps
    }

    async fn list_models(&self, ctx: &CallContext) -> ProviderResult<Vec<ModelInfo>> {
        ctx.check()?;
        Ok(self.inner.cfg.models.clone())
    }

    async fn model_metadata(
        &self,
        model: &ModelId,
        ctx: &CallContext,
    ) -> ProviderResult<ModelInfo> {
        ctx.check()?;
        self.inner
            .model_info(model.as_str())
            .cloned()
            .ok_or_else(|| {
                ProviderError::model_not_found(format!(
                    "model {model} is not configured on mock provider {}",
                    self.inner.cfg.id
                ))
                .with_provider(self.inner.cfg.id.as_str())
            })
    }

    async fn complete(
        &self,
        request: ChatRequest,
        ctx: &CallContext,
    ) -> ProviderResult<ChatResponse> {
        let inner = &self.inner;
        let begun = inner.begin(&request, ctx, false);
        let result: ProviderResult<ChatResponse> = async {
            let outcome = begun.plan.clone()?;
            match &*outcome {
                Outcome::Fail(e) => Err(e.to_provider_error_for(&inner.cfg.id, begun.index)),
                Outcome::Respond(r) => {
                    let resolved =
                        r.resolve(&inner.defaults(), request.model.as_str(), begun.index);
                    if let Some(latency) = resolved.latency {
                        wait_latency(&ctx.cancel, ctx.deadline, latency)
                            .await
                            .map_err(|e| e.with_provider(inner.cfg.id.as_str()))?;
                    }
                    resolved
                        .to_chat_response()
                        .map_err(|e| e.with_provider(inner.cfg.id.as_str()))
                }
                Outcome::Script(_) => {
                    let items = inner.script_for(&outcome, &request, begun.index);
                    let token = ctx.cancel.child_token();
                    let stream = ChatStream::new(play(items, token.clone(), ctx.deadline), token);
                    stream
                        .collect_response()
                        .await
                        .map_err(|e| e.with_provider(inner.cfg.id.as_str()))
                }
            }
        }
        .await;
        // Pre-selection failures were already recorded by `begin`.
        if begun.plan.is_ok() {
            inner.finish_complete(&begun, &result);
        }
        result
    }

    async fn stream(&self, request: ChatRequest, ctx: &CallContext) -> ProviderResult<ChatStream> {
        let inner = &self.inner;
        let begun = inner.begin(&request, ctx, true);
        let outcome = begun.plan.clone()?;
        if let Outcome::Fail(e) = &*outcome {
            let err = e.to_provider_error_for(&inner.cfg.id, begun.index);
            inner.finish_error(&begun, &err);
            return Err(err);
        }
        let items = inner.script_for(&outcome, &request, begun.index);
        let token = ctx.cancel.child_token();
        inner.attach_stream(&begun, token.clone());
        let recording = RecordingStream {
            inner: play(items, token.clone(), ctx.deadline),
            owner: inner.clone(),
            index: begun.index,
            epoch: begun.epoch,
            token: token.clone(),
        };
        Ok(ChatStream::new(recording.boxed(), token))
    }
}
