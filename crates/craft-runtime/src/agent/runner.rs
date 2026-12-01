//! [`AgentRunner`]: the [`TurnRunner`] implementation and its builder.

use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::{
    Clock, IdGenerator, ProviderUsageSink, RandomIdGenerator, SystemClock, ToolHost, WorkerGateway,
};
use craft_observability::{MetricsRegistry, Redactor, metrics::catalog};
use craft_provider::Provider;
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use super::config::RunnerConfig;
use super::hooks::{CostEstimator, PayloadCapture};
use super::profile::AgentRegistry;
use super::turn;
use crate::context::{ContextEngine, ConversationSource};
use crate::seam::{SteerInbox, TurnAssignment, TurnEnd, TurnRunner};

/// A required collaborator was not supplied.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("agent runner builder: missing {0}")]
pub struct BuildError(pub &'static str);

/// Runs agent turns. Provider-agnostic and tool-agnostic: it only sees
/// `dyn Provider`, `dyn ToolHost` and `dyn ConversationSource`.
///
/// One runner serves many sessions concurrently; every call of
/// [`TurnRunner::run`] keeps its state on its own stack. It owns no tasks.
pub struct AgentRunner {
    pub(crate) provider: Arc<dyn Provider>,
    pub(crate) tools: Arc<dyn ToolHost>,
    pub(crate) source: Arc<dyn ConversationSource>,
    pub(crate) context: ContextEngine,
    pub(crate) agents: AgentRegistry,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) ids: Arc<dyn IdGenerator>,
    pub(crate) config: RunnerConfig,
    pub(crate) redactor: Arc<Redactor>,
    pub(crate) usage_sink: Option<Arc<dyn ProviderUsageSink>>,
    pub(crate) cost: Option<Arc<dyn CostEstimator>>,
    pub(crate) capture: Option<Arc<dyn PayloadCapture>>,
    pub(crate) metrics: Option<MetricsRegistry>,
}

impl std::fmt::Debug for AgentRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentRunner")
            .field("provider", &self.provider)
            .field("tools", &self.tools)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl AgentRunner {
    /// Start building a runner.
    #[must_use]
    pub fn builder() -> AgentRunnerBuilder {
        AgentRunnerBuilder::default()
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &RunnerConfig {
        &self.config
    }

    pub(crate) fn count(&self, def: &craft_observability::metrics::MetricDef, labels: &[&str]) {
        if let Some(m) = &self.metrics
            && let Ok(c) = m.counter(def, labels)
        {
            c.inc();
        }
    }

    pub(crate) fn count_by(
        &self,
        def: &craft_observability::metrics::MetricDef,
        labels: &[&str],
        by: f64,
    ) {
        if let Some(m) = &self.metrics
            && let Ok(c) = m.counter(def, labels)
        {
            c.inc_by(by);
        }
    }

    pub(crate) fn observe(
        &self,
        def: &craft_observability::metrics::MetricDef,
        labels: &[&str],
        seconds: f64,
    ) {
        if let Some(m) = &self.metrics
            && let Ok(h) = m.histogram(def, labels)
        {
            h.observe(seconds);
        }
    }
}

/// Builder for [`AgentRunner`].
#[derive(Default)]
pub struct AgentRunnerBuilder {
    provider: Option<Arc<dyn Provider>>,
    tools: Option<Arc<dyn ToolHost>>,
    source: Option<Arc<dyn ConversationSource>>,
    context: Option<ContextEngine>,
    agents: Option<AgentRegistry>,
    clock: Option<Arc<dyn Clock>>,
    ids: Option<Arc<dyn IdGenerator>>,
    config: Option<RunnerConfig>,
    redactor: Option<Arc<Redactor>>,
    usage_sink: Option<Arc<dyn ProviderUsageSink>>,
    cost: Option<Arc<dyn CostEstimator>>,
    capture: Option<Arc<dyn PayloadCapture>>,
    metrics: Option<MetricsRegistry>,
}

impl std::fmt::Debug for AgentRunnerBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentRunnerBuilder").finish_non_exhaustive()
    }
}

impl AgentRunnerBuilder {
    /// The model provider (normally the `ProviderRouter`).
    #[must_use]
    pub fn provider(mut self, p: Arc<dyn Provider>) -> Self {
        self.provider = Some(p);
        self
    }

    /// The tool host.
    #[must_use]
    pub fn tools(mut self, t: Arc<dyn ToolHost>) -> Self {
        self.tools = Some(t);
        self
    }

    /// Read access to the durable conversation.
    #[must_use]
    pub fn conversation_source(mut self, s: Arc<dyn ConversationSource>) -> Self {
        self.source = Some(s);
        self
    }

    /// The context engine (default: `chars / 4` counter, default config).
    #[must_use]
    pub fn context(mut self, c: ContextEngine) -> Self {
        self.context = Some(c);
        self
    }

    /// The agent registry (default: one general-purpose agent).
    #[must_use]
    pub fn agents(mut self, a: AgentRegistry) -> Self {
        self.agents = Some(a);
        self
    }

    /// Time source (default: system clock).
    #[must_use]
    pub fn clock(mut self, c: Arc<dyn Clock>) -> Self {
        self.clock = Some(c);
        self
    }

    /// Id source (default: random).
    #[must_use]
    pub fn id_generator(mut self, g: Arc<dyn IdGenerator>) -> Self {
        self.ids = Some(g);
        self
    }

    /// Loop configuration (required: it names the default model).
    #[must_use]
    pub fn config(mut self, c: RunnerConfig) -> Self {
        self.config = Some(c);
        self
    }

    /// Secret redactor for persisted and logged text.
    #[must_use]
    pub fn redactor(mut self, r: Arc<Redactor>) -> Self {
        self.redactor = Some(r);
        self
    }

    /// Where provider usage is reported.
    #[must_use]
    pub fn usage_sink(mut self, s: Arc<dyn ProviderUsageSink>) -> Self {
        self.usage_sink = Some(s);
        self
    }

    /// Prices usage for the cost budget.
    #[must_use]
    pub fn cost_estimator(mut self, c: Arc<dyn CostEstimator>) -> Self {
        self.cost = Some(c);
        self
    }

    /// Stores provider payloads as artifacts (capture policy permitting).
    #[must_use]
    pub fn payload_capture(mut self, c: Arc<dyn PayloadCapture>) -> Self {
        self.capture = Some(c);
        self
    }

    /// Metrics registry (the craft-observability catalog).
    #[must_use]
    pub fn metrics(mut self, m: MetricsRegistry) -> Self {
        self.metrics = Some(m);
        self
    }

    /// Build the runner.
    ///
    /// # Errors
    ///
    /// [`BuildError`] when the provider, tool host, conversation source or
    /// configuration is missing, or the default agent profile cannot be made.
    pub fn build(self) -> Result<AgentRunner, BuildError> {
        let agents = match self.agents {
            Some(a) => a,
            None => AgentRegistry::new(
                AgentRegistry::builtin_default_profile()
                    .map_err(|_| BuildError("default agent profile"))?,
            ),
        };
        let redactor = match self.redactor {
            Some(r) => r,
            None => Arc::new(Redactor::new().unwrap_or_else(|_| Redactor::disabled())),
        };
        if let Some(m) = &self.metrics {
            for def in [
                &catalog::PROVIDER_REQUESTS_TOTAL,
                &catalog::PROVIDER_REQUEST_DURATION_SECONDS,
                &catalog::PROVIDER_TOKENS_TOTAL,
                &catalog::PROVIDER_FAILURES_TOTAL,
                &catalog::PROVIDER_RETRIES_TOTAL,
                &catalog::TOOL_INVOCATIONS_TOTAL,
                &catalog::TOOL_FAILURES_TOTAL,
            ] {
                // Re-declaring an identical definition is a no-op.
                let _ = m.register(def);
            }
        }
        Ok(AgentRunner {
            provider: self.provider.ok_or(BuildError("provider"))?,
            tools: self.tools.ok_or(BuildError("tool host"))?,
            source: self.source.ok_or(BuildError("conversation source"))?,
            context: self.context.unwrap_or_default(),
            agents,
            clock: self.clock.unwrap_or_else(|| Arc::new(SystemClock)),
            ids: self.ids.unwrap_or_else(|| Arc::new(RandomIdGenerator)),
            config: self.config.ok_or(BuildError("config"))?,
            redactor,
            usage_sink: self.usage_sink,
            cost: self.cost,
            capture: self.capture,
            metrics: self.metrics,
        })
    }
}

#[async_trait]
impl TurnRunner for AgentRunner {
    async fn run(
        &self,
        assignment: TurnAssignment,
        gateway: Arc<dyn WorkerGateway>,
        cancel: CancellationToken,
    ) -> TurnEnd {
        self.run_with_inbox(assignment, gateway, cancel, SteerInbox::closed())
            .await
    }

    /// Runs the turn and honours live steering (see `agent/steer.rs`).
    async fn run_with_inbox(
        &self,
        assignment: TurnAssignment,
        gateway: Arc<dyn WorkerGateway>,
        cancel: CancellationToken,
        inbox: SteerInbox,
    ) -> TurnEnd {
        let span = tracing::info_span!(
            "agent.turn",
            session_id = %assignment.token.session_id,
            turn_id = %assignment.turn_id,
            execution_id = %assignment.execution_id,
            runtime_id = %assignment.token.runtime_id,
            resume = assignment.resume,
        );
        turn::run_turn(self, assignment, gateway, cancel, inbox)
            .instrument(span)
            .await
    }
}
