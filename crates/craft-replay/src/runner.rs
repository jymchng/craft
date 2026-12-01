//! [`ReplayTurnRunner`]: the replay-aware [`TurnRunner`] decorator.
//!
//! The worker host calls it for every assigned turn. For a turn whose
//! execution is not a replay execution it delegates to the normal runner
//! unchanged. For a replay execution it asks the control plane for the
//! [`ReplayPlan`] and runs the **same agent loop** (`AgentRunner`) with the
//! collaborators the mode prescribes, through the same fenced gateway and
//! cancellation token the worker host passed in:
//!
//! | Mode | Provider | Tools |
//! |---|---|---|
//! | `deterministic_simulation` | [`RecordedProvider`] (no network, no credentials) | [`RecordedToolHost`] (recorded results only) |
//! | `provider_reexecution` | the live provider (model/provider overrides come from the replay session's config) | [`RecordedToolHost`] (recorded results only) |
//! | `tool_reexecution` | [`RecordedProvider`] | [`RecordedToolHost`] with the live host for policy-allowed re-execution |
//! | `branch` | the live provider | the live tool host (normal permissions and approvals) |
//!
//! The conversation is the source prefix plus the replay session
//! ([`ReplayConversationSource`]). Live steering is not delivered to replay
//! turns (the inbox is ignored).

use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::{
    Clock, IdGenerator, ReplayPlan, ReplayRecords, ReplayRuntime, ToolHost, WorkerGateway,
};
use craft_domain::entities::ReplayMode;
use craft_domain::names::ProviderId;
use craft_observability::{MetricsRegistry, Redactor};
use craft_provider::Provider;
use craft_runtime::agent::{AgentRegistry, AgentRunner, RunnerConfig};
use craft_runtime::context::{ContextEngine, ConversationSource};
use craft_runtime::seam::{SteerInbox, TurnAssignment, TurnEnd, TurnRunner};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use crate::provider::RecordedProvider;
use crate::script::build_script;
use crate::source::ReplayConversationSource;
use crate::tools::{RecordedToolHost, RecordedToolHostParts, definitions_for};

/// Everything the replay runner shares with the normal one.
#[derive(Clone)]
pub struct ReplayRunnerParts {
    /// The live provider (router).
    pub provider: Arc<dyn Provider>,
    /// The live tool host.
    pub tools: Arc<dyn ToolHost>,
    /// The durable conversation source.
    pub source: Arc<dyn ConversationSource>,
    /// Context engine.
    pub context: ContextEngine,
    /// Agent profiles.
    pub agents: AgentRegistry,
    /// Clock.
    pub clock: Arc<dyn Clock>,
    /// Id source.
    pub ids: Arc<dyn IdGenerator>,
    /// Loop configuration.
    pub config: RunnerConfig,
    /// Secret redactor.
    pub redactor: Arc<Redactor>,
    /// Control-plane reads.
    pub records: Arc<dyn ReplayRecords>,
    /// Metrics.
    pub metrics: Option<MetricsRegistry>,
}

impl std::fmt::Debug for ReplayRunnerParts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplayRunnerParts").finish_non_exhaustive()
    }
}

/// The replay capability this crate provides to the control plane.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReplayCapability;

impl ReplayRuntime for ReplayCapability {
    fn supports(&self, mode: ReplayMode) -> bool {
        matches!(
            mode,
            ReplayMode::DeterministicSimulation
                | ReplayMode::ProviderReexecution
                | ReplayMode::ToolReexecution
                | ReplayMode::Branch
        )
    }
}

/// Routes replay executions to a replay-configured agent loop.
#[derive(Debug)]
pub struct ReplayTurnRunner {
    inner: Arc<dyn TurnRunner>,
    parts: ReplayRunnerParts,
}

impl ReplayTurnRunner {
    /// Wrap the normal runner.
    #[must_use]
    pub fn new(inner: Arc<dyn TurnRunner>, parts: ReplayRunnerParts) -> Self {
        Self { inner, parts }
    }

    /// Build the agent runner for one replay turn.
    ///
    /// # Errors
    ///
    /// A [`TurnEnd::Failed`] when the runner cannot be assembled.
    pub fn runner_for(
        &self,
        plan: &ReplayPlan,
        assignment: &TurnAssignment,
        gateway: &Arc<dyn WorkerGateway>,
    ) -> Result<AgentRunner, TurnEnd> {
        let p = &self.parts;
        let m = &plan.manifest;
        let live_tools = matches!(m.mode, ReplayMode::ToolReexecution | ReplayMode::Branch)
            .then(|| Arc::clone(&p.tools));
        // Names the model used for each tool: the live host's definitions
        // (or the recorded ids).
        let preliminary = build_script(plan, &Default::default());
        let names = definitions_for(Some(&p.tools), &preliminary.tools)
            .into_iter()
            .map(|s| (s.id, s.name))
            .collect();
        let script = build_script(plan, &names);
        let provider: Arc<dyn Provider> = match m.mode {
            ReplayMode::DeterministicSimulation | ReplayMode::ToolReexecution => {
                let id = m
                    .inputs
                    .original_provider
                    .clone()
                    .or_else(|| ProviderId::new("recorded").ok())
                    .ok_or_else(|| failed("replay.invalid_plan", "no provider id"))?;
                Arc::new(RecordedProvider::new(id, script.responses))
            }
            _ => Arc::clone(&p.provider),
        };
        let tools: Arc<dyn ToolHost> = match m.mode {
            ReplayMode::Branch => Arc::clone(&p.tools),
            _ => Arc::new(RecordedToolHost::new(RecordedToolHostParts {
                mode: m.mode,
                config: m.configuration.clone(),
                recorded: script.tools,
                inner: live_tools,
                catalog: Some(Arc::clone(&p.tools)),
                gateway: Arc::clone(gateway),
                token: assignment.token,
                records: Arc::clone(&p.records),
                clock: Arc::clone(&p.clock),
            })),
        };
        let source: Arc<dyn ConversationSource> = Arc::new(ReplayConversationSource::new(
            Arc::clone(&p.source),
            assignment.token.session_id,
            plan.prefix.clone(),
        ));
        let mut agents = p.agents.clone();
        let mut config = p.config.clone();
        if let Some(model) = &m.configuration.model_override {
            config.default_model = model.clone();
        }
        if let Some(text) = &m.configuration.system_instructions {
            let mut profile = agents.default_profile().clone();
            profile.instructions.clone_from(text);
            agents.insert(profile);
        }
        let mut b = AgentRunner::builder()
            .provider(provider)
            .tools(tools)
            .conversation_source(source)
            .context(p.context.clone())
            .agents(agents)
            .clock(Arc::clone(&p.clock))
            .id_generator(Arc::clone(&p.ids))
            .config(config)
            .redactor(Arc::clone(&p.redactor));
        if let Some(metrics) = &p.metrics {
            b = b.metrics(metrics.clone());
        }
        b.build()
            .map_err(|e| failed("replay.runner_unavailable", &e.to_string()))
    }

    async fn run_replay(
        &self,
        plan: ReplayPlan,
        assignment: TurnAssignment,
        gateway: Arc<dyn WorkerGateway>,
        cancel: CancellationToken,
    ) -> TurnEnd {
        let span = tracing::info_span!(
            "replay.turn",
            replay_id = %plan.manifest.id,
            mode = ?plan.manifest.mode,
            execution_id = %assignment.execution_id,
        );
        match self.runner_for(&plan, &assignment, &gateway) {
            Ok(runner) => {
                runner
                    .run(assignment, gateway, cancel)
                    .instrument(span)
                    .await
            }
            Err(end) => end,
        }
    }
}

fn failed(code: &str, message: &str) -> TurnEnd {
    TurnEnd::Failed {
        code: code.to_owned(),
        message: message.to_owned(),
        retryable: false,
    }
}

#[async_trait]
impl TurnRunner for ReplayTurnRunner {
    async fn run(
        &self,
        assignment: TurnAssignment,
        gateway: Arc<dyn WorkerGateway>,
        cancel: CancellationToken,
    ) -> TurnEnd {
        match self
            .parts
            .records
            .plan_for_execution(&assignment.execution_id)
            .await
        {
            Ok(None) => self.inner.run(assignment, gateway, cancel).await,
            Ok(Some(plan)) => self.run_replay(plan, assignment, gateway, cancel).await,
            Err(e) => TurnEnd::Failed {
                code: "replay.plan_unavailable".to_owned(),
                message: format!("could not determine whether the turn is a replay: {e}"),
                retryable: true,
            },
        }
    }

    async fn run_with_inbox(
        &self,
        assignment: TurnAssignment,
        gateway: Arc<dyn WorkerGateway>,
        cancel: CancellationToken,
        inbox: SteerInbox,
    ) -> TurnEnd {
        match self
            .parts
            .records
            .plan_for_execution(&assignment.execution_id)
            .await
        {
            Ok(None) => {
                self.inner
                    .run_with_inbox(assignment, gateway, cancel, inbox)
                    .await
            }
            Ok(Some(plan)) => self.run_replay(plan, assignment, gateway, cancel).await,
            Err(e) => TurnEnd::Failed {
                code: "replay.plan_unavailable".to_owned(),
                message: format!("could not determine whether the turn is a replay: {e}"),
                retryable: true,
            },
        }
    }
}
