//! The loop itself (PRD 01 §11.1):
//!
//! ```text
//! load context -> build request -> invoke provider -> process response
//!        ^                                                  |
//!        |         text only ----------------------------> done
//!        |         tool calls -> persist calls -> execute -> persist results
//!        +------------------------------------------------------+
//! ```
//!
//! [`TurnRun`] holds the state of one `run` call on its own stack: nothing is
//! shared between turns, nothing is spawned. The submodules add `impl TurnRun`
//! blocks for one concern each (`model`, `assistant`, `tools`, `resume`,
//! `checkpoint`).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use craft_application::ports::{ToolScope, ToolSpec, WorkerGateway};
use craft_domain::entities::{
    Budgets, CompactionStrategy, Item, ItemPayload, ProviderInvocation, TokenUsage, UsageTotals,
};
use craft_domain::names::{ModelId, ProviderId, ToolId};
use craft_domain::sequence::Ordinal;
use craft_provider::{CallContext, ProviderBinding, RouteHints};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use super::io::TurnIo;
use super::profile::AgentProfile;
use super::runner::AgentRunner;
use super::stop::{Flow, Stop};
use crate::context::{
    BuiltContext, CompactionRecord, ContextError, ContextInput, ContributionContext,
    ProviderSummarizer, SessionInfo, Summarizer, WindowLimits,
};
use crate::seam::{SteerInbox, TurnAssignment, TurnEnd};

/// State of one turn execution.
pub(crate) struct TurnRun<'a> {
    pub(crate) r: &'a AgentRunner,
    pub(crate) io: TurnIo,
    pub(crate) cancel: CancellationToken,
    /// Live steering hints (see `steer.rs`).
    pub(crate) inbox: SteerInbox,
    pub(crate) assignment: TurnAssignment,
    pub(crate) session: SessionInfo,
    pub(crate) profile: AgentProfile,
    pub(crate) model: ModelId,
    pub(crate) provider_id: ProviderId,
    pub(crate) route: RouteHints,
    pub(crate) window: WindowLimits,
    pub(crate) streaming: bool,
    pub(crate) supports_tools: bool,
    pub(crate) supports_reasoning: bool,
    /// Local mirror of the session transcript. This worker is the single
    /// writer while it holds the lease, so the mirror stays exact.
    pub(crate) items: Vec<Item>,
    pub(crate) usage: TokenUsage,
    pub(crate) cost_micro_usd: u64,
    pub(crate) baseline: UsageTotals,
    pub(crate) budgets: Budgets,
    pub(crate) started_at: DateTime<Utc>,
    pub(crate) iteration: u32,
    pub(crate) last_batch: Option<String>,
    pub(crate) batch_streak: u32,
    /// An attempt found in flight on resume, already recorded as failed; the
    /// next model call continues its retry chain.
    pub(crate) interrupted_attempt: Option<ProviderInvocation>,
    /// Tools declared by the turn's activated skills (`allowed-tools`). Only
    /// ever narrows [`Self::tool_specs`]; fixed for the whole turn.
    pub(crate) skill_tool_limit: Option<BTreeSet<ToolId>>,
    /// Files the last tool batch touched, waiting for on-demand instruction
    /// activation (see `instructions.rs`).
    pub(crate) touched: Vec<super::instructions::Touched>,
}

pub(crate) async fn run_turn(
    r: &AgentRunner,
    assignment: TurnAssignment,
    gateway: Arc<dyn WorkerGateway>,
    cancel: CancellationToken,
    inbox: SteerInbox,
) -> TurnEnd {
    let mut run = match TurnRun::setup(r, assignment, gateway, cancel, inbox).await {
        Ok(run) => run,
        Err(stop) => return stop.into_end(),
    };
    let result = run.drive().await;
    let end = match result {
        Ok(()) => TurnEnd::Completed,
        Err(stop) => stop.into_end(),
    };
    tracing::info!(end = ?end, iterations = run.iteration, "turn ended");
    end
}

impl<'a> TurnRun<'a> {
    async fn setup(
        r: &'a AgentRunner,
        assignment: TurnAssignment,
        gateway: Arc<dyn WorkerGateway>,
        cancel: CancellationToken,
        inbox: SteerInbox,
    ) -> Flow<Self> {
        let session_id = assignment.token.session_id;
        let session = r.source.session_info(&session_id).await.map_err(|e| {
            Stop::failed(
                "session_unavailable",
                format!("reading session: {e}"),
                e.is_transient(),
            )
        })?;
        // A delegated child runs the definition snapshotted at spawn (custom
        // `.claude/agents` definitions included); everything else resolves
        // its profile from the runner's registry.
        let profile = match session.config.agent_definition.as_deref() {
            Some(definition) => AgentProfile::from(definition),
            None => r
                .agents
                .resolve(session.config.agent_profile.as_ref())
                .clone(),
        };
        let model = session
            .config
            .model
            .clone()
            .or_else(|| profile.model.clone())
            .unwrap_or_else(|| r.config.default_model.clone());
        let route = RouteHints {
            agent: profile.provider.clone().map(ProviderBinding::new),
            session: session.config.provider.clone().map(ProviderBinding::new),
            project: None,
            model_override: session.config.model.clone(),
        };
        let provider_id = session
            .config
            .provider
            .clone()
            .or_else(|| profile.provider.clone())
            .unwrap_or_else(|| r.provider.id().clone());

        // Model facts: the provider describes the model; fall back to config.
        let probe = CallContext::with_cancel(cancel.child_token()).with_route(route.clone());
        let info = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(Stop::Interrupted),
            i = r.provider.model_metadata(&model, &probe) => i,
        };
        let (context_window, max_output, model_streaming, supports_tools, supports_reasoning) =
            match &info {
                Ok(i) => (
                    i.capabilities.context_window,
                    i.capabilities.max_output_tokens,
                    i.capabilities.streaming,
                    i.capabilities.tool_calling,
                    i.capabilities.reasoning,
                ),
                Err(e) => {
                    tracing::warn!(error = %e, model = %model, "model metadata unavailable; using fallback window");
                    (r.config.fallback_context_window, None, true, true, false)
                }
            };
        let streaming = model_streaming && r.provider.capabilities().streaming;
        let window = WindowLimits {
            context_window,
            max_output_tokens: max_output,
            session_cap: session.config.context.max_context_tokens,
        };

        let items = r.source.items(&session_id).await.map_err(|e| {
            Stop::failed(
                "session_unavailable",
                format!("reading transcript: {e}"),
                e.is_transient(),
            )
        })?;
        let next_ordinal = items
            .iter()
            .map(|i| i.ordinal)
            .max()
            .map_or(Ordinal::FIRST, Ordinal::next);

        let head = if assignment.resume {
            gateway
                .load_resume_context(&assignment.token)
                .await
                .map_err(|e| Stop::from_port(&e, "load resume context"))?
                .head
        } else {
            r.source.head_sequence(&session_id).await.map_err(|e| {
                Stop::failed(
                    "session_unavailable",
                    format!("reading event head: {e}"),
                    e.is_transient(),
                )
            })?
        };

        let baseline = match &r.usage_sink {
            Some(sink) => sink.session_totals(&session_id).await.unwrap_or_default(),
            None => UsageTotals::default(),
        };
        let budgets = profile.budgets.clamp_to(&session.config.budgets);
        let io = TurnIo::new(
            gateway,
            assignment.token,
            Arc::clone(&r.ids),
            Arc::clone(&r.clock),
            assignment.turn_id,
            assignment.execution_id,
            head,
            next_ordinal,
        );
        let started_at = r.clock.now();
        let skill_tool_limit = r
            .context
            .skill_tool_limit(
                &ContributionContext {
                    session_id,
                    workspace: assignment.workspace.clone(),
                    agent_id: profile.id.clone(),
                    latest_user_text: String::new(),
                    requested_skills: assignment.activated_skills.clone(),
                },
                &profile.skills,
            )
            .await;
        Ok(Self {
            r,
            io,
            cancel,
            inbox,
            assignment,
            session,
            profile,
            model,
            provider_id,
            route,
            window,
            streaming,
            supports_tools,
            supports_reasoning,
            items,
            usage: TokenUsage::default(),
            cost_micro_usd: 0,
            baseline,
            budgets,
            started_at,
            iteration: 0,
            last_batch: None,
            batch_streak: 0,
            interrupted_attempt: None,
            skill_tool_limit,
            touched: Vec::new(),
        })
    }

    pub(crate) fn check_cancelled(&self) -> Flow<()> {
        if self.cancel.is_cancelled() {
            Err(Stop::Interrupted)
        } else {
            Ok(())
        }
    }

    /// The call context for a provider call, with correlation for tracing.
    pub(crate) fn call_context(
        &self,
        cancel: CancellationToken,
        invocation_id: &str,
    ) -> CallContext {
        CallContext::with_cancel(cancel)
            .with_route(self.route.clone())
            .with_invocation_id(invocation_id)
            .with_correlation_id(self.io.correlation_id.to_string())
            .with_trace_id(self.io.trace_id.to_string())
    }

    async fn drive(&mut self) -> Flow<()> {
        self.check_cancelled()?;
        // A compaction turn (`session.compact`) runs the summarization only.
        if let Some(request) = self.compaction_request() {
            return self.run_compaction(request).await;
        }
        if self.assignment.resume {
            if let Some(()) = self.recover().await? {
                return Ok(());
            }
        } else {
            self.checkpoint_before_turn().await?;
        }

        loop {
            self.check_cancelled()?;
            self.check_limits()?;
            // Safe boundary: no tool exchange is open here.
            self.absorb_steering().await?;
            self.iteration += 1;
            let span = tracing::info_span!(
                "agent.iteration",
                iteration = self.iteration,
                correlation_id = %self.io.correlation_id,
                trace_id = %self.io.trace_id,
            );

            let (built, specs) = self.build_context().await?;
            self.acknowledge_messages().await?;
            let output = self
                .call_model(&built, &specs)
                .instrument(span.clone())
                .await?;
            self.checkpoint_after_model_response().await?;

            if output.calls.is_empty() {
                if !output.has_text {
                    return Err(Stop::failed(
                        "empty_response",
                        "the model returned neither text nor tool calls",
                        true,
                    ));
                }
                // Steering input that arrived while the model answered is
                // consumed in this turn: one more model round trip.
                if self.merge_steering().await? > 0 {
                    continue;
                }
                self.checkpoint_after_turn().await?;
                return Ok(());
            }

            let pending = self.persist_calls(output.calls, &specs).await?;
            self.guard_repeated_batch(&pending)?;
            self.checkpoint_before_tools(&pending).await?;
            self.run_tool_batch(pending, &specs)
                .instrument(span)
                .await?;
            self.activate_instructions().await?;
        }
    }

    /// Iteration, budget and duration guards.
    fn check_limits(&self) -> Flow<()> {
        let max_iterations = self
            .profile
            .max_iterations
            .map_or(self.r.config.max_iterations, |m| {
                m.min(self.r.config.max_iterations)
            });
        if self.iteration >= max_iterations {
            return Err(Stop::failed(
                "iteration_limit_exceeded",
                format!("the turn reached the limit of {max_iterations} model round trips"),
                false,
            ));
        }
        let tokens = self
            .baseline
            .tokens
            .total()
            .saturating_add(self.usage.total());
        if self.budgets.max_tokens.is_some_and(|m| tokens > m) {
            return Err(Stop::failed(
                "budget_exceeded.tokens",
                format!("the session's token budget is exhausted ({tokens} used)"),
                false,
            ));
        }
        let cost = self
            .baseline
            .cost_micro_usd
            .saturating_add(self.cost_micro_usd);
        if self.budgets.max_cost_micro_usd.is_some_and(|m| cost > m) {
            return Err(Stop::failed(
                "budget_exceeded.cost",
                "the session's cost budget is exhausted",
                false,
            ));
        }
        let elapsed = (self.r.clock.now() - self.started_at).num_seconds().max(0);
        let elapsed = u64::try_from(elapsed).unwrap_or(0);
        if self.budgets.max_duration_secs.is_some_and(|m| elapsed > m) {
            return Err(Stop::failed(
                "budget_exceeded.duration",
                "the turn exceeded its duration budget",
                false,
            ));
        }
        Ok(())
    }

    /// Tool specs the model may use this turn: host definitions intersected
    /// with the agent's allow-list and filtered by the session's lists.
    pub(crate) fn tool_specs(&self) -> Vec<ToolSpec> {
        let scope = ToolScope {
            agent_id: Some(self.profile.id.clone()),
            session_id: Some(self.io.session_id),
            allowed: self.profile.tool_allow_list.clone(),
        };
        let perms = &self.session.config.tool_permissions;
        let allow: Option<&BTreeSet<_>> = self.profile.tool_allow_list.as_ref();
        let deny = &self.profile.tool_deny_list;
        let mut specs = self.r.tools.definitions(&scope);
        specs.retain(|s| {
            perms.permits(&s.id) && allow.is_none_or(|a| a.contains(&s.id)) && !deny.contains(&s.id)
        });
        // Skills may only narrow: intersect with their declared tools, unless
        // the declaration names none of the allowed tools (a skill written
        // for another harness), in which case it is ignored.
        if let Some(limit) = &self.skill_tool_limit
            && specs.iter().any(|s| limit.contains(&s.id))
        {
            specs.retain(|s| limit.contains(&s.id));
        }
        specs.sort_by(|a, b| a.name.cmp(&b.name));
        specs
    }

    /// What contributors and the instruction activator see for this turn.
    pub(crate) fn contribution_context(&self) -> ContributionContext {
        ContributionContext {
            session_id: self.io.session_id,
            workspace: self.assignment.workspace.clone(),
            agent_id: self.profile.id.clone(),
            latest_user_text: self.latest_user_text(),
            requested_skills: self.assignment.activated_skills.clone(),
        }
    }

    fn latest_user_text(&self) -> String {
        self.items
            .iter()
            .rev()
            .find_map(|i| match &i.payload {
                ItemPayload::UserMessage(m) => Some(m.text.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Build the request input and persist any compaction it created.
    async fn build_context(&mut self) -> Flow<(BuiltContext, Vec<ToolSpec>)> {
        let specs = self.tool_specs();
        let snippets = self
            .r
            .context
            .gather_snippets(&self.contribution_context(), &self.profile.skills)
            .await;
        let strategy = self.session.config.context.compaction;
        let summarizer = ProviderSummarizer::new(
            Arc::clone(&self.r.provider),
            self.model.clone(),
            self.route.clone(),
            Arc::clone(&self.r.redactor),
        );
        let input = ContextInput {
            items: &self.items,
            agent_instructions: &self.profile.instructions,
            snippets: &snippets,
            tools: &specs,
            window: self.window,
            strategy,
        };
        let summ: Option<&dyn Summarizer> = if strategy == CompactionStrategy::Summarize {
            Some(&summarizer)
        } else {
            None
        };
        let built = self
            .r
            .context
            .build(&input, summ, self.r.clock.now(), &self.cancel)
            .await
            .map_err(|e| match e {
                ContextError::Cancelled => Stop::Interrupted,
                ContextError::Source(p) => Stop::from_port(&p, "context source"),
                other => Stop::failed("context_overflow", other.to_string(), false),
            })?;
        for rec in &built.new_compactions {
            self.persist_compaction(rec).await?;
        }
        Ok((built, specs))
    }

    /// Persist a compaction as a NEW item plus a `context.compacted` event.
    /// The covered items are not touched.
    pub(crate) async fn persist_compaction(&mut self, rec: &CompactionRecord) -> Flow<()> {
        let now = self.io.now();
        let item = rec.to_item(
            self.io.session_id,
            self.io.turn_id,
            self.io.next_ordinal,
            now,
        );
        let item = self.io.insert_item(item).await?;
        self.items.push(item.clone());
        let body = serde_json::json!({
            "item_id": item.id,
            "covers_from": rec.covers_from,
            "covers_through": rec.covers_through,
            "covered_items": rec.covered_items,
            "model": rec.model,
            "trigger": rec.trigger,
            "tokens_before": rec.tokens_before,
            "tokens_after": rec.tokens_after,
        });
        let ev = self.io.custom_event("context.compacted", body)?;
        match self.io.publish_events(vec![ev]).await {
            Err(Stop::Fenced) => Err(Stop::Fenced),
            // The summary item is the durable record; a store that does not
            // accept the extension event must not fail the turn.
            Err(e) => {
                tracing::warn!(error = ?e, "context.compacted event not published");
                Ok(())
            }
            Ok(_) => Ok(()),
        }
    }

    /// Fail the turn if the same batch of calls was issued
    /// `max_identical_tool_call_batches` iterations in a row.
    fn guard_repeated_batch(&mut self, pending: &[super::tools::PendingCall]) -> Flow<()> {
        let signature = pending
            .iter()
            .map(|p| format!("{}\u{1f}{}", p.name, p.arguments))
            .collect::<Vec<_>>()
            .join("\u{1e}");
        if self.last_batch.as_deref() == Some(signature.as_str()) {
            self.batch_streak += 1;
        } else {
            self.batch_streak = 1;
            self.last_batch = Some(signature);
        }
        if self.batch_streak >= self.r.config.max_identical_tool_call_batches {
            return Err(Stop::failed(
                "repeated_tool_call",
                format!(
                    "the model issued the same tool calls {} times in a row",
                    self.batch_streak
                ),
                false,
            ));
        }
        Ok(())
    }
}

/// Wait until cancellation fired and `grace` elapsed: the point at which a
/// non-cooperative operation is dropped (forced termination).
pub(crate) async fn forced_deadline(cancel: &CancellationToken, grace: Duration) {
    cancel.cancelled().await;
    tokio::time::sleep(grace).await;
}

/// Run `fut`; if cancellation fires and `fut` has not finished within `grace`,
/// drop it and return `None`.
pub(crate) async fn forced<T>(
    cancel: &CancellationToken,
    grace: Duration,
    fut: impl std::future::Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        r = fut => Some(r),
        () = forced_deadline(cancel, grace) => None,
    }
}
