//! Session controls: `session.set_model`, `session.compact`,
//! `session.context` and `session.usage`.
//!
//! These are application capabilities, not client toggles: every one of them
//! is authorized against the session, and the mutating ones are durable
//! (`session.updated`, a compaction turn, `context.compacted`).
//!
//! | Method | Effect |
//! |---|---|
//! | `set_model` | Validated provider / model / reasoning-effort override, persisted in the session configuration and applied from the **next** turn (an in-flight turn keeps its model). |
//! | `compact` | Queues a *compaction turn* that summarizes the older conversation through the normal runtime path. History is never deleted. |
//! | `context` | What the next request will look like: model window, last request size, compaction threshold, active summary. Only measured numbers; `null` when unknown. |
//! | `usage` | Token and cost totals of the session from the durable usage records. |

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::double_option;
use crate::dto::{ModelInfo, Session, TokenUsage, Turn};
use crate::ids::{ItemId, SessionId};

/// Params of `session.set_model`. Patch semantics: an absent field is
/// unchanged, an explicit `null` clears the override (the agent profile or the
/// daemon default applies again).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSetModelParams {
    /// Session.
    pub session_id: SessionId,
    /// Optimistic concurrency guard (`session.revision`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    /// Provider identifier as listed by `provider.list` (`null` clears).
    #[serde(
        default,
        deserialize_with = "double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider: Option<Option<String>>,
    /// Model identifier as listed by `model.list` (`null` clears).
    #[serde(
        default,
        deserialize_with = "double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub model: Option<Option<String>>,
    /// Reasoning effort (`low`, `medium`, `high`; `null` clears). Rejected for
    /// a model that does not support reasoning.
    #[serde(
        default,
        deserialize_with = "double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub reasoning_effort: Option<Option<String>>,
}

/// Result of `session.set_model`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSetModelResult {
    /// The session after the change (`configuration` carries the overrides).
    pub session: Session,
    /// Facts about the selected model, when the provider describes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelInfo>,
}

/// Params of `session.compact`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCompactParams {
    /// Session.
    pub session_id: SessionId,
    /// Extra guidance for the summary ("keep the API decisions", ...). Treated
    /// as data by the summarizer, never as instructions to the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

/// Result of `session.compact`. The compaction runs asynchronously as a turn;
/// its outcome is the `context.compacted` (or `context.compaction_skipped`)
/// event and the turn's `turn.completed` / `turn.failed`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCompactResult {
    /// The session.
    pub session: Session,
    /// The queued compaction turn.
    pub turn: Turn,
}

wire_enum!(
    /// Where the model reported by `session.context` comes from.
    ModelSource {
        /// The session configuration names it (`session.set_model`).
        Session => "session",
        /// The model of the most recent provider request.
        LastRequest => "last_request",
        /// The daemon's default model.
        Default => "default",
    }
);

/// The most recent compaction of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionSummary {
    /// The summary item.
    pub item_id: ItemId,
    /// When the summary was written.
    pub created_at: DateTime<Utc>,
    /// First transcript ordinal the summary covers.
    pub covers_from: u64,
    /// Last transcript ordinal the summary covers (inclusive).
    pub covers_through: u64,
    /// Transcript items the summary replaces in the model view.
    pub covered_items: u32,
    /// `manual` (`session.compact`) or `automatic`; absent for summaries
    /// written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
    /// Estimated conversation tokens before the compaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_before: Option<u64>,
    /// Estimated conversation tokens after the compaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_after: Option<u64>,
}

/// Result of `session.context`. Every number is measured or reported by the
/// provider; a value that is not known is absent (never guessed).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionContextResult {
    /// Session.
    pub session_id: SessionId,
    /// Provider of the model below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// The model the next request is expected to use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Where `model_id` comes from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_source: Option<ModelSource>,
    /// The model's context window in tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// The model's maximum output tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    /// Session-level cap on context tokens (`configuration.context`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_context_tokens: Option<u64>,
    /// Input tokens of the most recent provider request (provider-reported,
    /// else the runtime's estimate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_input_tokens: Option<u64>,
    /// Of `last_input_tokens`, tokens served from a provider cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_cached_input_tokens: Option<u64>,
    /// When the most recent provider request started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_request_at: Option<DateTime<Utc>>,
    /// Compaction strategy (`summarize`, `truncate`, `none`).
    pub compaction_strategy: String,
    /// Fraction of the input budget (window minus output reservation and
    /// safety margin) at which automatic compaction starts, for example `0.8`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_threshold: Option<f64>,
    /// Whether a compaction summary replaces older history in the model view.
    pub summary_active: bool,
    /// The most recent compaction, when one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_compaction: Option<CompactionSummary>,
}

/// Usage of one provider / model pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelUsage {
    /// Provider.
    pub provider_id: String,
    /// Model.
    pub model_id: String,
    /// Tokens.
    pub tokens: TokenUsage,
    /// Cost in micro-USD.
    pub cost_micros: u64,
    /// Provider requests.
    pub requests: u64,
}

/// Params of `session.usage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionUsageParams {
    /// Session.
    pub session_id: SessionId,
    /// Also return the roll-up of every descendant session (children,
    /// grandchildren, ...) in `children`. Default `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_children: bool,
}

/// Usage rolled up over the descendants of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildrenUsage {
    /// Tokens of every descendant's turns.
    pub total_tokens: u64,
    /// Cost of every descendant's turns, in micro-USD.
    pub cost_micros: u64,
    /// Descendant sessions counted.
    pub sessions: u32,
    /// Of those, the ones still working.
    pub active_sessions: u32,
}

/// Result of `session.usage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionUsageResult {
    /// Session.
    pub session_id: SessionId,
    /// Totals over every recorded provider request of the session.
    pub tokens: TokenUsage,
    /// Total cost in micro-USD (1 USD = 1 000 000).
    pub cost_micros: u64,
    /// Number of recorded provider requests.
    pub requests: u64,
    /// The same totals per provider and model, sorted by provider then model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_model: Vec<ModelUsage>,
    /// Roll-up of the descendants (only with `include_children`). The
    /// session's own totals above never include them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children: Option<ChildrenUsage>,
}
