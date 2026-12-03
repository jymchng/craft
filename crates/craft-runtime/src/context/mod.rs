//! The context engine (PRD 01 §11.5): turns durable history into a model
//! request without ever destroying that history.
//!
//! | Module | Role |
//! |---|---|
//! | [`source`] | [`ConversationSource`]: read-only access to the durable session |
//! | [`tokens`] | [`TokenCounter`], the `chars / 4` estimator and calibration |
//! | [`groups`] | the model-visible view: atomic groups that keep tool call/result pairs together |
//! | [`strategies`] | tool-result pruning and truncation (deterministic, no provider) |
//! | [`compaction`] | summarization into a *new* record, pinned facts, [`Summarizer`] |
//! | [`contributors`] | project instructions, relevant files, skills hooks |
//! | [`instructions`] | the `CLAUDE.md`-family bundle and on-demand activation |
//! | [`engine`] | [`ContextEngine`] tying them together |
//!
//! See `docs/architecture/agent-runtime.md` for the full design.

use craft_application::ports::PortError;
use thiserror::Error;

pub mod compaction;
pub mod contributors;
pub mod engine;
pub mod envelope;
pub mod groups;
pub mod scratch;
pub mod instructions;
pub mod source;
pub mod strategies;
pub mod tokens;

pub use compaction::{
    COMPACTION_MARKER, CompactionRecord, PinnedFacts, ProviderSummarizer, Summarizer,
    SummaryRequest, TRIGGER_AUTOMATIC, TRIGGER_MANUAL,
};
pub use contributors::{
    ContextContributor, ContextSnippet, ContributionContext, ProjectInstructions, SkillProvider,
    SnippetKind, render_snippets,
};
pub use scratch::{SCRATCH_SECTION_TITLE, ScratchWorkspace};
pub use engine::{
    Applied, BuiltContext, ContextConfig, ContextEngine, ContextInput, ManualCompaction,
    WindowLimits,
};
pub use groups::{
    Group, GroupKind, ToolDirectory, build_groups, call_id_for, groups_to_messages,
    render_file_reference, sanitize_tool_name, user_message_text,
};
pub use instructions::{
    InstructionActivator, InstructionContributor, InstructionFiles, StaticInstructionFiles,
};
pub use source::{ConversationSource, InMemoryConversationSource, SessionInfo};
pub use tokens::{CalibratedCounter, EstimatingCounter, TokenCounter};

/// Why a context could not be built.
#[derive(Debug, Clone, PartialEq, Error)]
#[non_exhaustive]
pub enum ContextError {
    /// Even the pinned minimum (system prompt, tools, first user message,
    /// summaries) exceeds the window.
    #[error(
        "the conversation cannot fit the context window: needs {needed} tokens, window {budget}"
    )]
    DoesNotFit {
        /// Tokens required.
        needed: u64,
        /// Window (or remaining budget) available.
        budget: u64,
    },
    /// The session's compaction strategy is `none` and the input is too large.
    #[error(
        "the conversation exceeds the input budget ({needed} > {budget}) and compaction is disabled"
    )]
    OverBudget {
        /// Tokens required.
        needed: u64,
        /// Budget.
        budget: u64,
    },
    /// Summarization failed (the engine falls back to truncation).
    #[error("summarization failed: {0}")]
    Summarization(String),
    /// Cancelled while summarizing.
    #[error("context building was cancelled")]
    Cancelled,
    /// Reading the durable session failed.
    #[error("conversation source: {0}")]
    Source(#[from] PortError),
}
