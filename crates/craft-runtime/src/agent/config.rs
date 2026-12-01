//! Tunables of the agent loop.

use std::time::Duration;

use craft_domain::names::ModelId;
use craft_observability::RetryPolicy;

/// Which checkpoints the loop writes (PRD 01 §7.5). Checkpoints are written at
/// state boundaries, **never per token**. A checkpoint is an optimization for
/// recovery; it is *not* a substitute for the event log: it records the event
/// sequence it reflects, and recovery replays events after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointPolicy {
    /// Before the turn starts executing.
    pub before_turn: bool,
    /// After each model response was persisted.
    pub after_model_response: bool,
    /// Before a batch of tool calls is executed.
    pub before_tools: bool,
    /// After each tool result was persisted.
    pub after_tool: bool,
    /// After an approval was resolved (when the loop resumes a waiting call).
    pub after_permission_resolution: bool,
    /// After the turn completed.
    pub after_turn: bool,
}

impl Default for CheckpointPolicy {
    fn default() -> Self {
        Self::all()
    }
}

impl CheckpointPolicy {
    /// Every boundary.
    #[must_use]
    pub const fn all() -> Self {
        Self {
            before_turn: true,
            after_model_response: true,
            before_tools: true,
            after_tool: true,
            after_permission_resolution: true,
            after_turn: true,
        }
    }

    /// No checkpoints at all.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            before_turn: false,
            after_model_response: false,
            before_tools: false,
            after_tool: false,
            after_permission_resolution: false,
            after_turn: false,
        }
    }

    /// Only the boundaries that matter for crash recovery of side effects:
    /// before tools and after the turn.
    #[must_use]
    pub const fn minimal() -> Self {
        Self {
            before_tools: true,
            after_turn: true,
            ..Self::none()
        }
    }
}

/// How streamed text is batched into `item.delta` events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlushPolicy {
    /// Flush when this many characters are buffered.
    pub max_chars: usize,
    /// Flush when the oldest buffered character is this old.
    pub max_interval: Duration,
}

impl Default for FlushPolicy {
    fn default() -> Self {
        Self {
            max_chars: 256,
            max_interval: Duration::from_millis(100),
        }
    }
}

/// Configuration of an [`AgentRunner`](super::AgentRunner).
#[derive(Debug, Clone)]
pub struct RunnerConfig {
    /// Model used when neither the session nor the agent names one.
    pub default_model: ModelId,
    /// Maximum model round trips in one turn.
    pub max_iterations: u32,
    /// Maximum tool calls accepted from a single model response.
    pub max_tool_calls_per_response: usize,
    /// Tool calls of one response that run concurrently.
    pub max_parallel_tools: usize,
    /// The same batch of tool calls issued this many iterations in a row fails
    /// the turn.
    pub max_identical_tool_call_batches: u32,
    /// Characters of a tool result fed back to the model (the rest is cut).
    pub tool_result_max_chars: usize,
    /// Delta coalescing.
    pub flush: FlushPolicy,
    /// Checkpoint policy.
    pub checkpoint: CheckpointPolicy,
    /// Retry policy of a failed provider attempt. If the provider is a
    /// `ProviderRouter` with its own retry policy, use
    /// [`RetryPolicy::none`] here, otherwise retries multiply.
    pub retry: RetryPolicy,
    /// Name recorded in retry records.
    pub retry_policy_name: String,
    /// Deadline of one provider call (all of a streamed response).
    pub provider_call_timeout: Duration,
    /// After the cancellation token fires, how long a provider call or tool
    /// batch may keep running before the loop drops it (forced termination).
    pub cancel_grace: Duration,
    /// Backstop for one tool batch. Exceeding it cancels the batch and, after
    /// `cancel_grace`, ends the turn needing intervention: the loop cannot
    /// know how far a still-running tool got.
    pub tool_batch_timeout: Duration,
    /// Context window assumed when the provider cannot describe the model.
    pub fallback_context_window: u32,
    /// Runtime version recorded in checkpoints.
    pub runtime_version: String,
}

impl RunnerConfig {
    /// Defaults for `default_model`.
    #[must_use]
    pub fn new(default_model: ModelId) -> Self {
        Self {
            default_model,
            max_iterations: 50,
            max_tool_calls_per_response: 16,
            max_parallel_tools: 4,
            max_identical_tool_call_batches: 3,
            tool_result_max_chars: 64_000,
            flush: FlushPolicy::default(),
            checkpoint: CheckpointPolicy::default(),
            retry: RetryPolicy::new(3),
            retry_policy_name: "runner-default".to_owned(),
            provider_call_timeout: Duration::from_secs(10 * 60),
            cancel_grace: Duration::from_secs(5),
            tool_batch_timeout: Duration::from_secs(15 * 60),
            fallback_context_window: 128_000,
            runtime_version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }
}
