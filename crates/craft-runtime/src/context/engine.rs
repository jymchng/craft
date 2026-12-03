//! [`ContextEngine`]: builds the model input for one request.
//!
//! Order of strategies (cheapest and most reversible first):
//!
//! 1. **Tool-result pruning**: old large results become stable placeholders.
//! 2. **Compaction** (strategy `summarize`, needs a [`Summarizer`]): the
//!    oldest span is summarized into a *new* [`CompactionRecord`]. The caller
//!    persists the record; nothing is deleted.
//! 3. **Truncation**: drop the oldest unpinned groups. Last resort and the
//!    fallback when summarization fails.
//!
//! Compaction starts at `compaction_threshold` of the budget (so the loop does
//! not wait for a hard failure); truncation only when the hard budget is
//! exceeded. The engine is deterministic: the same items, tools and
//! configuration always produce the same request.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use craft_application::ports::ToolSpec;
use craft_domain::entities::{CompactionStrategy, ContextAccounting, Item};
use craft_domain::ids::ItemId;
use craft_domain::names::SkillId;
use craft_provider::{Message, ToolDefinition};
use tokio_util::sync::CancellationToken;

use super::ContextError;
use super::compaction::{
    CompactionRecord, PinnedFacts, Summarizer, SummaryRequest, TRIGGER_AUTOMATIC, TRIGGER_MANUAL,
    count_items,
};
use super::contributors::{
    ContextContributor, ContextSnippet, ContributionContext, DEFAULT_CONTRIBUTION_MAX_BYTES,
    DEFAULT_PROJECT_FILE_MAX_BYTES, SkillProvider, SnippetKind, render_snippets,
};
use super::groups::{
    Group, GroupKind, ToolDirectory, build_groups, groups_to_messages, render_group_for_summary,
};
use super::instructions::InstructionActivator;
use super::strategies::{group_tokens, prune_tool_results, total_tokens, truncate_oldest};
use super::tokens::{EstimatingCounter, TokenCounter};

/// Tunables of the engine.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextConfig {
    /// Fraction of the input budget at which pruning and compaction start.
    pub compaction_threshold: f64,
    /// Fraction of the input budget compaction aims for.
    pub compaction_target: f64,
    /// The newest this-many groups are never summarized.
    pub keep_recent_groups: usize,
    /// The newest this-many groups a **manual** compaction (`session.compact`)
    /// keeps verbatim. Smaller than `keep_recent_groups`: the user asked to
    /// compact, so as much as possible is summarized.
    pub manual_keep_recent_groups: usize,
    /// The newest this-many exchanges keep their full tool results.
    pub prune_keep_recent_exchanges: usize,
    /// Tool results at or below this many tokens are never pruned.
    pub prune_min_result_tokens: u64,
    /// Output cap of one summarization call, in tokens.
    pub summary_max_output_tokens: u32,
    /// Characters kept per tool result when rendering a span for summarization.
    pub summary_result_chars: usize,
    /// Fraction of the window reserved as a safety margin.
    pub safety_margin: f64,
    /// Output reservation when the model reports no maximum.
    pub default_reserve_output_tokens: u32,
    /// Per-snippet byte cap for contributed context.
    pub snippet_max_bytes: usize,
    /// Total byte cap for contributed context.
    pub contribution_max_bytes: usize,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            compaction_threshold: 0.80,
            compaction_target: 0.50,
            keep_recent_groups: 4,
            manual_keep_recent_groups: 2,
            prune_keep_recent_exchanges: 2,
            prune_min_result_tokens: 200,
            summary_max_output_tokens: 1_500,
            summary_result_chars: 2_000,
            safety_margin: 0.02,
            default_reserve_output_tokens: 4_096,
            snippet_max_bytes: DEFAULT_PROJECT_FILE_MAX_BYTES,
            contribution_max_bytes: DEFAULT_CONTRIBUTION_MAX_BYTES,
        }
    }
}

/// The model's window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowLimits {
    /// Context window in tokens.
    pub context_window: u32,
    /// Maximum output tokens, if the model reports one.
    pub max_output_tokens: Option<u32>,
    /// Session-level cap on context tokens.
    pub session_cap: Option<u32>,
}

/// Everything the engine needs for one request.
#[derive(Debug, Clone)]
pub struct ContextInput<'a> {
    /// Transcript items in ordinal order.
    pub items: &'a [Item],
    /// Agent instructions (the system prompt's trusted part).
    pub agent_instructions: &'a str,
    /// Contributed snippets, already gathered.
    pub snippets: &'a [ContextSnippet],
    /// Tools offered to the model.
    pub tools: &'a [ToolSpec],
    /// Window limits.
    pub window: WindowLimits,
    /// What to do when the context grows.
    pub strategy: CompactionStrategy,
}

/// What the engine did to fit the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// This many tool results were replaced by placeholders.
    Pruned {
        /// Number of results.
        results: u32,
    },
    /// A span was summarized.
    Compacted {
        /// Covered ordinal range, inclusive.
        covers: (u64, u64),
    },
    /// This many groups were dropped from the model view.
    Truncated {
        /// Number of groups.
        groups: u32,
    },
}

/// The built model input.
#[derive(Debug, Clone)]
pub struct BuiltContext {
    /// System prompt.
    pub system: String,
    /// Conversation messages.
    pub messages: Vec<Message>,
    /// Tool definitions for the request.
    pub tools: Vec<ToolDefinition>,
    /// Estimated input tokens (system + tools + messages).
    pub input_tokens: u64,
    /// The input budget the estimate was held to.
    pub budget_tokens: u64,
    /// Reductions applied, in order.
    pub applied: Vec<Applied>,
    /// Compactions created by this build. The caller **must persist** them
    /// (as new items plus a `context.compacted` event) before relying on them.
    pub new_compactions: Vec<CompactionRecord>,
    /// Per-category estimate of how the request fills the window, and the
    /// automatic compaction threshold it was held to (recorded on the
    /// provider invocation for `session.context`).
    pub accounting: ContextAccounting,
}

/// Outcome of [`ContextEngine::compact_now`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualCompaction {
    /// The new record, or `None` when there was nothing to summarize.
    pub record: Option<CompactionRecord>,
    /// Estimated conversation tokens (model view) before.
    pub tokens_before: u64,
    /// Estimated conversation tokens (model view) after.
    pub tokens_after: u64,
}

/// Builds model requests from durable history.
#[derive(Debug, Clone)]
pub struct ContextEngine {
    counter: Arc<dyn TokenCounter>,
    config: ContextConfig,
    contributors: Vec<Arc<dyn ContextContributor>>,
    skills: Option<Arc<dyn SkillProvider>>,
    activator: Option<Arc<dyn InstructionActivator>>,
}

impl Default for ContextEngine {
    fn default() -> Self {
        Self::new(Arc::new(EstimatingCounter::default()))
    }
}

impl ContextEngine {
    /// An engine with the default configuration.
    #[must_use]
    pub fn new(counter: Arc<dyn TokenCounter>) -> Self {
        Self {
            counter,
            config: ContextConfig::default(),
            contributors: Vec::new(),
            skills: None,
            activator: None,
        }
    }

    /// Replace the configuration.
    #[must_use]
    pub fn with_config(mut self, config: ContextConfig) -> Self {
        self.config = config;
        self
    }

    /// Add a contributor (relevant-file hook, project instructions).
    #[must_use]
    pub fn with_contributor(mut self, c: Arc<dyn ContextContributor>) -> Self {
        self.contributors.push(c);
        self
    }

    /// Set the skill provider.
    #[must_use]
    pub fn with_skill_provider(mut self, s: Arc<dyn SkillProvider>) -> Self {
        self.skills = Some(s);
        self
    }

    /// Set the on-demand instruction activator (usually the same
    /// [`InstructionContributor`](super::instructions::InstructionContributor)
    /// that is registered as a contributor).
    #[must_use]
    pub fn with_instruction_activator(mut self, a: Arc<dyn InstructionActivator>) -> Self {
        self.activator = Some(a);
        self
    }

    /// New on-demand instruction activations caused by `touched`
    /// (workspace-relative paths); empty without an activator.
    pub async fn activate_instructions(
        &self,
        ctx: &ContributionContext,
        touched: &[String],
    ) -> Vec<craft_instructions::Activation> {
        match &self.activator {
            Some(a) if !touched.is_empty() => a.activate(ctx, touched).await,
            _ => Vec::new(),
        }
    }

    /// The token counter (shared, for calibration and estimates).
    #[must_use]
    pub fn counter(&self) -> &Arc<dyn TokenCounter> {
        &self.counter
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &ContextConfig {
        &self.config
    }

    /// Gather snippets from every contributor and the skill provider.
    pub async fn gather_snippets(
        &self,
        ctx: &ContributionContext,
        skills: &[SkillId],
    ) -> Vec<ContextSnippet> {
        let mut out = Vec::new();
        for c in &self.contributors {
            out.extend(c.contribute(ctx).await);
        }
        if let Some(s) = &self.skills {
            out.extend(s.skill_snippets(ctx, skills).await);
        }
        out
    }

    /// The tool restriction declared by the turn's skills (see
    /// [`SkillProvider::tool_limit`]); `None` without a skill provider.
    pub async fn skill_tool_limit(
        &self,
        ctx: &ContributionContext,
        skills: &[SkillId],
    ) -> Option<std::collections::BTreeSet<craft_domain::names::ToolId>> {
        match &self.skills {
            Some(s) => s.tool_limit(ctx, skills).await,
            None => None,
        }
    }

    /// Build the request input. `summarizer` is only needed for the
    /// `summarize` strategy; without it the engine falls back to truncation.
    ///
    /// # Errors
    ///
    /// [`ContextError::DoesNotFit`] when even the pinned minimum exceeds the
    /// budget, [`ContextError::OverBudget`] under the `none` strategy,
    /// [`ContextError::Cancelled`] when `cancel` fires during summarization.
    pub async fn build(
        &self,
        input: &ContextInput<'_>,
        summarizer: Option<&dyn Summarizer>,
        now: DateTime<Utc>,
        cancel: &CancellationToken,
    ) -> Result<BuiltContext, ContextError> {
        let dir = ToolDirectory::from_specs(input.tools);
        let tools: Vec<ToolDefinition> = input
            .tools
            .iter()
            .map(|t| {
                ToolDefinition::new(
                    t.name.clone(),
                    t.description.clone(),
                    t.input_schema.clone(),
                )
            })
            .collect();
        let system = compose_system(
            input.agent_instructions,
            render_snippets(
                input.snippets.to_vec(),
                self.config.snippet_max_bytes,
                self.config.contribution_max_bytes,
            ),
        );
        let overhead = self
            .counter
            .count_text(&system)
            .saturating_add(self.counter.count_tools(&tools));
        let budget = self.budget(input.window, overhead);
        if budget == 0 {
            return Err(ContextError::DoesNotFit {
                needed: overhead,
                budget: u64::from(input.window.context_window),
            });
        }

        let mut groups = build_groups(input.items, &dir);
        let mut total = total_tokens(self.counter.as_ref(), &groups);
        let soft = fraction(budget, self.config.compaction_threshold);
        let mut applied = Vec::new();
        let mut new_compactions = Vec::new();

        if input.strategy != CompactionStrategy::None && total > soft {
            let n = prune_tool_results(
                &mut groups,
                self.counter.as_ref(),
                self.config.prune_keep_recent_exchanges,
                self.config.prune_min_result_tokens,
                &mut total,
                soft,
            );
            if n > 0 {
                applied.push(Applied::Pruned { results: n });
            }
        }

        if input.strategy == CompactionStrategy::Summarize
            && total > soft
            && let Some(summarizer) = summarizer
        {
            let span = CompactSpan {
                target: fraction(budget, self.config.compaction_target),
                keep_recent: self.config.keep_recent_groups,
                trigger: TRIGGER_AUTOMATIC,
                focus: None,
            };
            match self
                .compact(
                    &mut groups,
                    input.items,
                    summarizer,
                    budget,
                    &span,
                    now,
                    cancel,
                )
                .await
            {
                Ok(Some(rec)) => {
                    applied.push(Applied::Compacted {
                        covers: (rec.covers_from.get(), rec.covers_through.get()),
                    });
                    new_compactions.push(rec);
                    total = total_tokens(self.counter.as_ref(), &groups);
                }
                Ok(None) => {}
                Err(ContextError::Cancelled) => return Err(ContextError::Cancelled),
                Err(e) => {
                    tracing::warn!(error = %e, "context compaction failed; falling back to truncation");
                }
            }
        }

        if total > budget {
            if input.strategy == CompactionStrategy::None {
                return Err(ContextError::OverBudget {
                    needed: total,
                    budget,
                });
            }
            let dropped = truncate_oldest(&mut groups, self.counter.as_ref(), &mut total, budget);
            if dropped > 0 {
                applied.push(Applied::Truncated { groups: dropped });
            }
            if total > budget {
                return Err(ContextError::DoesNotFit {
                    needed: total.saturating_add(overhead),
                    budget: u64::from(input.window.context_window),
                });
            }
        }

        let messages = groups_to_messages(&groups);
        let accounting = self.accounting(input, &system, &tools, &groups, overhead, soft);
        Ok(BuiltContext {
            system,
            messages,
            tools,
            input_tokens: total.saturating_add(overhead),
            budget_tokens: budget,
            applied,
            new_compactions,
            accounting,
        })
    }

    /// Per-category estimate of a built request. The system prompt is split
    /// into skills, project instructions (memory) and the rest; the
    /// conversation into summaries and messages. `soft` is the conversation
    /// threshold of automatic compaction.
    fn accounting(
        &self,
        input: &ContextInput<'_>,
        system: &str,
        tools: &[ToolDefinition],
        groups: &[Group],
        overhead: u64,
        soft: u64,
    ) -> ContextAccounting {
        let counter = self.counter.as_ref();
        let system_total = counter.count_text(system);
        let kind_tokens = |kind: SnippetKind| {
            input
                .snippets
                .iter()
                .filter(|s| s.kind == kind)
                .fold(0u64, |acc, s| {
                    acc.saturating_add(counter.count_text(&s.content))
                })
        };
        // Snippet contents may have been cut by the byte caps: never claim
        // more than the system prompt holds.
        let memory = kind_tokens(SnippetKind::ProjectInstructions).min(system_total);
        let skills = kind_tokens(SnippetKind::Skill).min(system_total - memory);
        let (mut messages, mut summary) = (0u64, 0u64);
        for g in groups {
            let t = group_tokens(counter, g);
            if g.is_summary() {
                summary = summary.saturating_add(t);
            } else {
                messages = messages.saturating_add(t);
            }
        }
        let (w, reserve, margin) = self.window_parts(input.window);
        ContextAccounting {
            context_window: w,
            system_tokens: system_total - memory - skills,
            tools_tokens: counter.count_tools(tools),
            skills_tokens: skills,
            memory_tokens: memory,
            messages_tokens: messages,
            summary_tokens: summary,
            reserved_tokens: reserve.saturating_add(margin),
            auto_compact_at_tokens: (input.strategy == CompactionStrategy::Summarize)
                .then(|| overhead.saturating_add(soft)),
        }
    }

    /// Input tokens (system prompt, tools and conversation) above which a
    /// request with this `window` and fixed `overhead` starts automatic
    /// compaction: the overhead plus `compaction_threshold` of the
    /// conversation budget.
    #[must_use]
    pub fn auto_compact_at(&self, window: WindowLimits, overhead: u64) -> u64 {
        overhead.saturating_add(fraction(
            self.budget(window, overhead),
            self.config.compaction_threshold,
        ))
    }

    /// Effective window, output reservation and safety margin.
    fn window_parts(&self, window: WindowLimits) -> (u64, u64, u64) {
        let w = u64::from(
            window
                .session_cap
                .map_or(window.context_window, |c| c.min(window.context_window)),
        );
        let reserve = u64::from(
            window
                .max_output_tokens
                .unwrap_or(self.config.default_reserve_output_tokens),
        )
        .min(w / 4);
        let margin = fraction(w, self.config.safety_margin);
        (w, reserve, margin)
    }

    /// Input budget in tokens: window minus output reservation, safety margin
    /// and the fixed overhead (system prompt + tool definitions).
    #[must_use]
    pub fn budget(&self, window: WindowLimits, overhead: u64) -> u64 {
        let (w, reserve, margin) = self.window_parts(window);
        w.saturating_sub(reserve)
            .saturating_sub(margin)
            .saturating_sub(overhead)
    }

    /// Summarize now, regardless of the threshold and of the session's
    /// strategy: the span from after the first user message up to the newest
    /// `manual_keep_recent_groups` groups (never past an unresolved tool call)
    /// becomes one new [`CompactionRecord`] with trigger `manual`. `focus` is
    /// the user's guidance for the summary. The caller persists the record.
    ///
    /// # Errors
    ///
    /// [`ContextError::Cancelled`], or [`ContextError::Summarization`] when the
    /// summarizer fails (nothing is persisted then).
    #[allow(clippy::too_many_arguments)]
    pub async fn compact_now(
        &self,
        items: &[Item],
        tools: &[ToolSpec],
        window: WindowLimits,
        summarizer: &dyn Summarizer,
        focus: Option<&str>,
        now: DateTime<Utc>,
        cancel: &CancellationToken,
    ) -> Result<ManualCompaction, ContextError> {
        let dir = ToolDirectory::from_specs(tools);
        let mut groups = build_groups(items, &dir);
        let tokens_before = total_tokens(self.counter.as_ref(), &groups);
        let budget = self.budget(window, 0).max(1);
        let span = CompactSpan {
            target: 0,
            keep_recent: self.config.manual_keep_recent_groups,
            trigger: TRIGGER_MANUAL,
            focus,
        };
        let record = self
            .compact(&mut groups, items, summarizer, budget, &span, now, cancel)
            .await?;
        let tokens_after = total_tokens(self.counter.as_ref(), &groups);
        Ok(ManualCompaction {
            record,
            tokens_before,
            tokens_after,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn compact(
        &self,
        groups: &mut Vec<Group>,
        items: &[Item],
        summarizer: &dyn Summarizer,
        budget: u64,
        span_cfg: &CompactSpan<'_>,
        now: DateTime<Utc>,
        cancel: &CancellationToken,
    ) -> Result<Option<CompactionRecord>, ContextError> {
        let Some(first_user) = groups.iter().position(Group::is_user) else {
            return Ok(None);
        };
        let start = first_user + 1;
        let end_exclusive = groups.len().saturating_sub(span_cfg.keep_recent);
        if start >= end_exclusive {
            return Ok(None);
        }
        // The span must end before the first unresolved exchange.
        let mut limit = end_exclusive;
        for (i, g) in groups.iter().enumerate().take(end_exclusive).skip(start) {
            if let GroupKind::Exchange { calls, .. } = &g.kind
                && calls.iter().any(|c| c.result.is_none())
            {
                limit = i;
                break;
            }
        }
        if start >= limit {
            return Ok(None);
        }

        let counts: Vec<u64> = groups
            .iter()
            .map(|g| group_tokens(self.counter.as_ref(), g))
            .collect();
        let total: u64 = counts.iter().sum();
        let target = span_cfg.target;
        let summary_reserve = u64::from(self.config.summary_max_output_tokens);
        let mut end = start; // exclusive
        let mut covered = 0u64;
        while end < limit {
            covered = covered.saturating_add(counts[end]);
            end += 1;
            if total
                .saturating_sub(covered)
                .saturating_add(summary_reserve)
                <= target
            {
                break;
            }
        }
        let span = &groups[start..end];

        let by_id: BTreeMap<ItemId, &Item> = items.iter().map(|i| (i.id, i)).collect();
        let covered_items: Vec<&Item> = span
            .iter()
            .flat_map(|g| g.item_ids.iter())
            .filter_map(|id| by_id.get(id).copied())
            .collect();
        let mut pinned = PinnedFacts::extract(&covered_items);
        for g in span {
            if let GroupKind::Summary(r) = &g.kind {
                pinned.merge(&r.pinned);
            }
        }

        // Summarize in chunks that fit comfortably into the window.
        let chunk_budget = fraction(budget, 0.6).max(256);
        let mut chunks: Vec<String> = vec![String::new()];
        let mut chunk_tokens = 0u64;
        for g in span {
            let text = render_group_for_summary(g, self.config.summary_result_chars);
            let t = self.counter.count_text(&text);
            if chunk_tokens > 0 && chunk_tokens + t > chunk_budget {
                chunks.push(String::new());
                chunk_tokens = 0;
            }
            if let Some(last) = chunks.last_mut() {
                last.push_str(&text);
                last.push('\n');
            }
            chunk_tokens += t;
        }

        let mut running: Option<String> = None;
        for chunk in &chunks {
            if cancel.is_cancelled() {
                return Err(ContextError::Cancelled);
            }
            let text = summarizer
                .summarize(
                    SummaryRequest {
                        previous_summary: running.as_deref(),
                        transcript: chunk,
                        pinned: &pinned,
                        max_output_tokens: self.config.summary_max_output_tokens,
                        focus: span_cfg.focus,
                    },
                    cancel,
                )
                .await?;
            running = Some(text);
        }
        let Some(body) = running else {
            return Ok(None);
        };
        let rendered = pinned.render();
        let summary = if rendered.is_empty() {
            body
        } else {
            format!("{body}\n\n{rendered}")
        };

        let covers_from = span
            .first()
            .map(|g| g.first)
            .ok_or_else(|| ContextError::Summarization("empty compaction span".to_owned()))?;
        let covers_through = span.iter().map(|g| g.last).max().unwrap_or(covers_from);
        let mut record = CompactionRecord {
            covers_from,
            covers_through,
            covered_items: count_items(
                span.iter()
                    .filter(|g| !g.is_summary())
                    .flat_map(|g| g.item_ids.iter()),
            ),
            summary,
            pinned,
            model: summarizer.model_name(),
            created_at: now,
            trigger: Some(span_cfg.trigger.to_owned()),
            tokens_before: Some(total),
            tokens_after: None,
        };
        let replacement = Group {
            kind: GroupKind::Summary(record.clone()),
            first: covers_from,
            last: covers_through,
            item_ids: Vec::new(),
        };
        groups.splice(start..end, std::iter::once(replacement));
        let after = total_tokens(self.counter.as_ref(), groups);
        record.tokens_after = Some(after);
        if let Some(Group {
            kind: GroupKind::Summary(r),
            ..
        }) = groups.get_mut(start)
        {
            r.tokens_after = Some(after);
        }
        Ok(Some(record))
    }
}

/// How one compaction picks its span.
struct CompactSpan<'a> {
    /// Stop extending the span once the rest fits this many tokens.
    target: u64,
    /// Newest groups never summarized.
    keep_recent: usize,
    /// Recorded trigger.
    trigger: &'static str,
    /// User guidance for the summary.
    focus: Option<&'a str>,
}

fn fraction(value: u64, f: f64) -> u64 {
    let v = (value as f64 * f.clamp(0.0, 1.0)).floor();
    if v.is_finite() && v >= 0.0 {
        // Truncation intended: non-negative finite whole number.
        v as u64
    } else {
        0
    }
}

fn compose_system(agent_instructions: &str, snippets: String) -> String {
    let mut s = agent_instructions.trim_end().to_owned();
    if !snippets.is_empty() {
        if !s.is_empty() {
            s.push_str("\n\n");
        }
        s.push_str(&snippets);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::compaction::SummaryRequest;
    use crate::context::groups::tests_support::Builder;
    use async_trait::async_trait;
    use craft_domain::clock::test_epoch;
    use craft_domain::ids::ToolExecutionId;
    use craft_domain::state::ItemStatus;

    #[derive(Debug, Default)]
    struct FakeSummarizer {
        calls: std::sync::Mutex<Vec<String>>,
        fail: bool,
    }

    #[async_trait]
    impl Summarizer for FakeSummarizer {
        async fn summarize(
            &self,
            request: SummaryRequest<'_>,
            _cancel: &CancellationToken,
        ) -> Result<String, ContextError> {
            if self.fail {
                return Err(ContextError::Summarization("boom".into()));
            }
            if let Ok(mut c) = self.calls.lock() {
                c.push(request.transcript.to_owned());
            }
            Ok("SUMMARY".to_owned())
        }
        fn model_name(&self) -> Option<String> {
            Some("fake".into())
        }
    }

    fn window(w: u32) -> WindowLimits {
        WindowLimits {
            context_window: w,
            max_output_tokens: Some(100),
            session_cap: None,
        }
    }

    fn long_items(n: usize, body: usize) -> Vec<Item> {
        let mut b = Builder::new();
        let mut v = vec![b.user("first task: never touch vendor/")];
        for i in 0..n {
            let t = ToolExecutionId::new();
            v.push(b.call(t, "read"));
            v.push(b.result(t, &format!("{i}{}", "z".repeat(body)), i % 5 == 0));
            v.push(b.assistant(&format!("step {i}"), ItemStatus::Completed));
            if i == 1 {
                v.push(b.user("Remember: never edit generated files."));
            }
        }
        v.push(b.user("latest"));
        v
    }

    /// An engine that never prunes, so compaction/truncation are exercised.
    fn no_prune_engine() -> ContextEngine {
        ContextEngine::default().with_config(ContextConfig {
            prune_keep_recent_exchanges: 10_000,
            ..ContextConfig::default()
        })
    }

    fn input<'a>(
        items: &'a [Item],
        w: WindowLimits,
        strategy: CompactionStrategy,
    ) -> ContextInput<'a> {
        ContextInput {
            items,
            agent_instructions: "be helpful",
            snippets: &[],
            tools: &[],
            window: w,
            strategy,
        }
    }

    fn snippet(kind: SnippetKind, content: &str) -> ContextSnippet {
        ContextSnippet {
            kind,
            source: format!("{kind:?}"),
            title: "t".into(),
            content: content.into(),
            priority: 0,
        }
    }

    #[tokio::test]
    async fn accounting_splits_the_prompt_and_sums_to_the_window() {
        let items = long_items(3, 200);
        let snippets = [
            snippet(SnippetKind::ProjectInstructions, &"memory ".repeat(200)),
            snippet(SnippetKind::Skill, &"skill ".repeat(100)),
        ];
        let eng = ContextEngine::default();
        let w = window(100_000);
        let built = eng
            .build(
                &ContextInput {
                    snippets: &snippets,
                    ..input(&items, w, CompactionStrategy::Summarize)
                },
                None,
                test_epoch(),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        let a = built.accounting;
        assert_eq!(a.context_window, 100_000);
        assert!(
            a.memory_tokens > a.skills_tokens && a.skills_tokens > 0,
            "{a:?}"
        );
        assert!(a.system_tokens > 0, "agent instructions and headers");
        assert_eq!(
            a.system_tokens + a.skills_tokens + a.memory_tokens,
            eng.counter().count_text(&built.system),
            "the system prompt is split, not double counted"
        );
        assert_eq!(a.input_tokens(), built.input_tokens);
        assert_eq!(a.summary_tokens, 0);
        assert_eq!(
            a.input_tokens() + a.reserved_tokens + a.free_tokens(),
            a.context_window
        );
        // `none` never compacts automatically: no threshold.
        let none = eng
            .build(
                &input(&items, w, CompactionStrategy::None),
                None,
                test_epoch(),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(none.accounting.auto_compact_at_tokens, None);
    }

    #[tokio::test]
    async fn auto_compact_at_is_the_engines_own_threshold() {
        let items = long_items(12, 2_000);
        let eng = no_prune_engine();
        let cancel = CancellationToken::new();
        let untouched = eng
            .build(
                &input(&items, window(1_000_000), CompactionStrategy::Summarize),
                None,
                test_epoch(),
                &cancel,
            )
            .await
            .unwrap();
        let a = untouched.accounting;
        let overhead = a.system_tokens + a.skills_tokens + a.memory_tokens + a.tools_tokens;
        let full = untouched.input_tokens;
        let mut compacted = 0;
        let mut kept = 0;
        for w in (6_000..40_000).step_by(1_000) {
            let limits = window(w);
            let threshold = eng.auto_compact_at(limits, overhead);
            let summarizer = FakeSummarizer::default();
            let built = eng
                .build(
                    &input(&items, limits, CompactionStrategy::Summarize),
                    Some(&summarizer),
                    test_epoch(),
                    &cancel,
                )
                .await
                .unwrap();
            assert_eq!(built.accounting.auto_compact_at_tokens, Some(threshold));
            let did = built
                .applied
                .iter()
                .any(|x| matches!(x, Applied::Compacted { .. }));
            assert_eq!(
                did,
                full > threshold,
                "window {w}: input {full}, threshold {threshold}"
            );
            if did {
                compacted += 1;
            } else {
                kept += 1;
            }
        }
        assert!(compacted > 0 && kept > 0, "both sides of the threshold");
    }

    #[tokio::test]
    async fn small_conversation_is_untouched() {
        let items = long_items(1, 10);
        let eng = ContextEngine::default();
        let built = eng
            .build(
                &input(&items, window(100_000), CompactionStrategy::Summarize),
                None,
                test_epoch(),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(built.applied.is_empty());
        assert!(built.new_compactions.is_empty());
        assert!(built.input_tokens <= built.budget_tokens + 1_000);
        assert_eq!(built.system, "be helpful");
    }

    #[tokio::test]
    async fn pruning_then_truncation_without_a_summarizer() {
        let items = long_items(12, 2_000);
        let eng = ContextEngine::default();
        let built = eng
            .build(
                &input(&items, window(1_600), CompactionStrategy::Truncate),
                None,
                test_epoch(),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(built.input_tokens <= 1_600);
        assert!(
            built
                .applied
                .iter()
                .any(|a| matches!(a, Applied::Pruned { .. }))
        );
        assert!(
            built
                .applied
                .iter()
                .any(|a| matches!(a, Applied::Truncated { .. }))
        );
        // First user message survives; pairing holds in what is left.
        assert_eq!(built.messages[0].text(), "first task: never touch vendor/");
        assert_pairing(&built.messages);
    }

    pub(crate) fn assert_pairing(messages: &[Message]) {
        use craft_provider::{ContentBlock, Role};
        let mut open: Vec<String> = Vec::new();
        for m in messages {
            match m.role {
                Role::Assistant => {
                    assert!(open.is_empty(), "calls left without results");
                    for b in &m.content {
                        if let ContentBlock::ToolCall { id, .. } = b {
                            open.push(id.clone());
                        }
                    }
                }
                Role::Tool => {
                    for b in &m.content {
                        if let ContentBlock::ToolResult { id, .. } = b {
                            let pos = open.iter().position(|o| o == id);
                            assert!(pos.is_some(), "orphan tool result {id}");
                            open.remove(pos.unwrap());
                        }
                    }
                    assert!(open.is_empty(), "calls without results");
                }
                _ => assert!(open.is_empty(), "calls left without results"),
            }
        }
        assert!(open.is_empty());
    }

    #[tokio::test]
    async fn compaction_creates_a_record_and_keeps_pinned_facts() {
        let items = long_items(12, 2_000);
        let eng = no_prune_engine();
        let s = FakeSummarizer::default();
        let built = eng
            .build(
                &input(&items, window(6_000), CompactionStrategy::Summarize),
                Some(&s),
                test_epoch(),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(built.new_compactions.len(), 1);
        let rec = &built.new_compactions[0];
        assert!(rec.summary.starts_with("SUMMARY"));
        assert!(rec.summary.contains("never edit generated files"));
        assert!(!rec.pinned.tool_failures.is_empty());
        assert!(built.input_tokens <= 6_000);
        assert_pairing(&built.messages);
        // The first user message is still first and the summary follows it.
        let text = built.messages[0].text();
        assert!(text.contains("first task"));
        assert!(text.contains("Summary of earlier conversation"));
        // Original items are untouched by construction (we only borrowed them).
        assert_eq!(items.len(), 1 + 12 * 3 + 2);
    }

    #[tokio::test]
    async fn persisted_summary_is_used_on_the_next_build() {
        let mut items = long_items(12, 2_000);
        let eng = no_prune_engine();
        let s = FakeSummarizer::default();
        let w = window(6_000);
        let built = eng
            .build(
                &input(&items, w, CompactionStrategy::Summarize),
                Some(&s),
                test_epoch(),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        let rec = built.new_compactions[0].clone();
        // Persist the way the runner does: a new item at the end.
        let session = items[0].session_id;
        let ord = items.last().unwrap().ordinal.next();
        items.push(rec.to_item(session, items[0].turn_id, ord, test_epoch()));
        let again = eng
            .build(
                &input(&items, w, CompactionStrategy::Summarize),
                Some(&s),
                test_epoch(),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        // Same visible conversation without calling the summarizer again.
        assert!(again.new_compactions.is_empty());
        assert_eq!(again.messages, built.messages);
    }

    #[tokio::test]
    async fn failed_summarization_falls_back_to_truncation() {
        let items = long_items(12, 2_000);
        let eng = ContextEngine::default();
        let s = FakeSummarizer {
            fail: true,
            ..FakeSummarizer::default()
        };
        let built = eng
            .build(
                &input(&items, window(3_000), CompactionStrategy::Summarize),
                Some(&s),
                test_epoch(),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(built.new_compactions.is_empty());
        assert!(built.input_tokens <= 3_000);
    }

    #[tokio::test]
    async fn none_strategy_fails_instead_of_dropping() {
        let items = long_items(12, 2_000);
        let eng = ContextEngine::default();
        let err = eng
            .build(
                &input(&items, window(3_000), CompactionStrategy::None),
                None,
                test_epoch(),
                &CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ContextError::OverBudget { .. }));
    }

    #[tokio::test]
    async fn impossible_window_is_reported() {
        let items = long_items(1, 10);
        let eng = ContextEngine::default();
        let err = eng
            .build(
                &input(&items, window(10), CompactionStrategy::Truncate),
                None,
                test_epoch(),
                &CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ContextError::DoesNotFit { .. }));
    }

    #[tokio::test]
    async fn cancelled_compaction_is_reported_as_cancelled() {
        let items = long_items(12, 2_000);
        let eng = no_prune_engine();
        let s = FakeSummarizer::default();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = eng
            .build(
                &input(&items, window(6_000), CompactionStrategy::Summarize),
                Some(&s),
                test_epoch(),
                &cancel,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ContextError::Cancelled));
    }
}
