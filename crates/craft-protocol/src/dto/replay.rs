use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    ArtifactRef, CaptureLevel, EntityRef, ErrorSummary, ExecutionStatus, JsonObject, ReplayPolicy,
    Severity, TimelineEntry, default_schema_version, is_empty_object,
};
use crate::ids::{CheckpointId, ExecutionId, ReplayId, SessionId, ToolInvocationId, UserId};

wire_enum!(
    /// Replay mode (PRD 04 section 11.1). Every mode states whether it can cause
    /// external calls or side effects: see [`ReplayMode::can_call_providers`] and
    /// [`ReplayMode::can_run_tools`].
    ReplayMode {
        /// Reconstruct the historical timeline without executing anything.
        Inspection => "inspection",
        /// Replay recorded provider responses and tool results; no external
        /// calls. Needs no credentials or network access.
        DeterministicSimulation => "deterministic_simulation",
        /// Re-run provider calls against the same or another provider/model.
        /// Calls providers (cost, network); tools use recorded results.
        ProviderReexecution => "provider_reexecution",
        /// Selectively re-run eligible tools according to their replay policy.
        /// Provider responses are the recorded ones.
        ToolReexecution => "tool_reexecution",
        /// Start a new, independent execution from an earlier checkpoint or turn.
        /// A live run: calls providers and may run tools.
        Branch => "branch",
        /// Compare a replayed execution with the original; executes nothing.
        Comparative => "comparative",
    }
);

impl ReplayMode {
    /// Whether the mode may call model providers. `Unknown` is treated as
    /// possible (fail closed).
    #[must_use]
    pub const fn can_call_providers(self) -> bool {
        matches!(
            self,
            Self::ProviderReexecution | Self::Branch | Self::Unknown
        )
    }

    /// Whether the mode may execute tools, and therefore cause external side
    /// effects. `Unknown` is treated as possible (fail closed).
    #[must_use]
    pub const fn can_run_tools(self) -> bool {
        matches!(self, Self::ToolReexecution | Self::Branch | Self::Unknown)
    }

    /// Whether the mode creates a new execution.
    #[must_use]
    pub const fn creates_execution(self) -> bool {
        matches!(
            self,
            Self::DeterministicSimulation
                | Self::ProviderReexecution
                | Self::ToolReexecution
                | Self::Branch
        )
    }
}

wire_enum!(
    /// State of a replay.
    ReplayStatus {
        /// Manifest exists; not started (`replay.start` not called yet).
        Created => "created",
        /// Running.
        Running => "running",
        /// Cancellation requested; stopping.
        Cancelling => "cancelling",
        /// Finished. Divergences, if any, are reported separately: a diverged
        /// replay still completes.
        Completed => "completed",
        /// Failed.
        Failed => "failed",
        /// Cancelled.
        Cancelled => "cancelled",
    }
);

impl ReplayStatus {
    /// Whether the status is terminal.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// What a replay starts from. At least `execution_id` or `checkpoint_id` is
/// required.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplaySource {
    /// Source execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Source checkpoint; the replay starts from its state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_id: Option<CheckpointId>,
    /// Replay history up to and including this event sequence (default: the
    /// end of the source).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_sequence: Option<u64>,
}

impl ReplaySource {
    /// Whether the source names an execution or a checkpoint.
    #[must_use]
    pub fn is_resolvable(&self) -> bool {
        self.execution_id.is_some() || self.checkpoint_id.is_some()
    }
}

wire_enum!(
    /// How assistant text is compared.
    TextComparisonMode {
        /// Byte-for-byte equality.
        Exact => "exact",
        /// Equality after normalizing whitespace and trailing newlines.
        NormalizedWhitespace => "normalized_whitespace",
        /// Do not compare text; compare structure (tool calls, finish reasons,
        /// statuses) only.
        Ignore => "ignore",
    }
);

/// Configurable comparison policy (PRD 04 section 11.7). Comparison is
/// structural (tool-call sequence, arguments, finish reasons, statuses, child
/// agents, final result), not only textual.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComparisonPolicy {
    /// Assistant text comparison.
    pub text: TextComparisonMode,
    /// Compare tool-call sequence and arguments.
    pub tool_calls: bool,
    /// Compare provider finish reasons.
    pub finish_reasons: bool,
    /// Compare execution and child-agent statuses.
    pub statuses: bool,
    /// Compare token usage.
    pub token_usage: bool,
    /// Report latency differences above this relative tolerance (percent);
    /// absent means latency is not compared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_tolerance_percent: Option<u32>,
    /// JSON pointer-like field names ignored in structural comparison, for
    /// example volatile ids or timestamps.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ignore_fields: Vec<String>,
    /// With `text: normalized_whitespace`: accept assistant texts whose word
    /// overlap (Jaccard similarity of whitespace-separated words, percent) is
    /// at least this value instead of requiring equality. Absent means
    /// equality. Additive in protocol version 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_similarity_threshold_percent: Option<u32>,
}

impl Default for ComparisonPolicy {
    fn default() -> Self {
        Self {
            text: TextComparisonMode::NormalizedWhitespace,
            tool_calls: true,
            finish_reasons: true,
            statuses: true,
            token_usage: false,
            latency_tolerance_percent: None,
            ignore_fields: Vec::new(),
            text_similarity_threshold_percent: None,
        }
    }
}

/// Replay configuration and overrides (PRD 04 sections 11.3 and 11.5).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReplayConfig {
    /// Provider override for provider re-execution and branches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Model override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Generation parameter overrides (temperature, max tokens, ...).
    #[serde(default, skip_serializing_if = "is_empty_object")]
    pub parameters: JsonObject,
    /// Replacement system instructions; only honored when explicitly provided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_instructions: Option<String>,
    /// Policy for tools without an entry in `tool_policies`. Absent means each
    /// tool's own policy; tools with unknown side effects replay their recorded
    /// result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tool_policy: Option<ReplayPolicy>,
    /// Per-tool policy overrides keyed by tool name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tool_policies: BTreeMap<String, ReplayPolicy>,
    /// Invocations whose re-execution is explicitly approved
    /// (`reexecute_with_approval`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_tool_invocations: Vec<ToolInvocationId>,
    /// Acknowledge that the replay may cause external side effects. Without it,
    /// side-effecting tools are never re-executed.
    #[serde(default)]
    pub allow_side_effects: bool,
    /// Preserve the recorded relative timing of events during simulation.
    #[serde(default)]
    pub preserve_timing: bool,
    /// Capture level of the replay's own records (never above the caller's
    /// grants).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_level: Option<CaptureLevel>,
    /// `comparative` mode only: the execution compared against
    /// `source.execution_id` (the baseline).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_with_execution_id: Option<ExecutionId>,
    /// Comparison policy used by `replay.compare` unless overridden.
    #[serde(default)]
    pub comparison: ComparisonPolicy,
}

/// Durable manifest of a replay: makes it reproducible and inspectable (PRD 04
/// section 11.2). The replay never overwrites original history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayManifest {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Replay id (`rpl_...`).
    pub id: ReplayId,
    /// Source session.
    pub session_id: SessionId,
    /// Mode.
    pub mode: ReplayMode,
    /// State.
    pub status: ReplayStatus,
    /// Resolved source.
    pub source: ReplaySource,
    /// Resolved configuration and overrides.
    pub config: ReplayConfig,
    /// True when the replay may call model providers; computed by the server
    /// from the mode, stated explicitly so clients can warn.
    pub provider_calls_possible: bool,
    /// True when the replay may run tools, and so cause external side effects.
    pub side_effects_possible: bool,
    /// The new execution created by the replay (independent of the original).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_execution_id: Option<ExecutionId>,
    /// Runtime software version that created the manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_version: Option<String>,
    /// Input and configuration artifacts needed to reproduce the replay; retention
    /// never removes them while the manifest exists.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ArtifactRef>,
    /// Inputs that could not be captured, so exact reproduction is impossible
    /// (for example a deleted file or an expired raw payload).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_dependencies: Vec<String>,
    /// Divergences detected so far.
    #[serde(default)]
    pub divergence_count: u32,
    /// Failure details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorSummary>,
    /// Free-text label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Creator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<UserId>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Start time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    /// Completion time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
}

wire_enum!(
    /// What differed between the original and the replay.
    DivergenceKind {
        /// Different assistant output.
        AssistantOutput => "assistant_output",
        /// Different tool-call sequence.
        ToolCallSequence => "tool_call_sequence",
        /// Different tool arguments.
        ToolArguments => "tool_arguments",
        /// Different provider finish reason.
        FinishReason => "finish_reason",
        /// Different execution status.
        ExecutionStatus => "execution_status",
        /// Different child-agent behavior.
        ChildAgent => "child_agent",
        /// Different final result.
        FinalResult => "final_result",
        /// Different token usage.
        TokenUsage => "token_usage",
        /// Different latency beyond tolerance.
        Latency => "latency",
        /// A different error.
        Error => "error",
        /// Anything else.
        Other => "other",
    }
);

/// One side of a divergence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DivergenceSide {
    /// Sanitized one-line description of what happened on this side.
    pub summary: String,
    /// Event sequence on this side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_sequence: Option<u64>,
    /// The record involved; follow it to the exact request, response,
    /// transcript entry or span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity: Option<EntityRef>,
    /// Small sanitized value used in the comparison.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

/// A detected difference between the original and the replayed execution
/// (event `replay.diverged`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Divergence {
    /// Position among the replay's divergences (0-based, stable).
    pub index: u32,
    /// What differed.
    pub kind: DivergenceKind,
    /// Importance.
    pub severity: Severity,
    /// Sanitized explanation.
    pub description: String,
    /// The original side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<DivergenceSide>,
    /// The replayed side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replayed: Option<DivergenceSide>,
    /// Further navigation targets (request, response, transcript entry, span).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<EntityRef>,
}

wire_enum!(
    /// Overall result of a comparison.
    ComparisonOutcome {
        /// No difference at all.
        Identical => "identical",
        /// Differences exist only within the comparison policy's tolerance.
        Equivalent => "equivalent",
        /// At least one divergence.
        Diverged => "diverged",
        /// The replay has not finished or lacks data; the comparison is partial.
        Incomplete => "incomplete",
    }
);

/// Counters and deltas of a comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonSummary {
    /// Turns compared.
    #[serde(default)]
    pub turns_compared: u32,
    /// Provider invocations compared.
    #[serde(default)]
    pub provider_invocations_compared: u32,
    /// Tool invocations compared.
    #[serde(default)]
    pub tool_invocations_compared: u32,
    /// Compared items that matched.
    #[serde(default)]
    pub matched: u32,
    /// Compared items that diverged.
    #[serde(default)]
    pub diverged: u32,
    /// Status of the original execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_status: Option<ExecutionStatus>,
    /// Status of the replayed execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_status: Option<ExecutionStatus>,
    /// Whether the final output matched under the policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_output_matches: Option<bool>,
    /// Replay minus original total tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_delta: Option<i64>,
    /// Replay minus original total provider latency in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_delta_ms: Option<i64>,
    /// Replay minus original error count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_delta: Option<i32>,
}

/// Result of `replay.compare`. Divergences are bounded: `total_divergences` may
/// exceed `divergences.len()`; page through `replay.timeline` for the rest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayComparison {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Replay.
    pub replay_id: ReplayId,
    /// The baseline (original) execution.
    pub original_execution_id: ExecutionId,
    /// The replayed execution, when the mode created one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_execution_id: Option<ExecutionId>,
    /// Policy applied.
    pub policy: ComparisonPolicy,
    /// Overall result.
    pub outcome: ComparisonOutcome,
    /// Counters and deltas.
    #[serde(default)]
    pub summary: ComparisonSummary,
    /// First divergences, in original order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub divergences: Vec<Divergence>,
    /// Total number of divergences found.
    #[serde(default)]
    pub total_divergences: u32,
    /// True when `divergences` is shorter than `total_divergences`.
    #[serde(default)]
    pub truncated: bool,
    /// Generation time.
    pub generated_at: DateTime<Utc>,
}

/// One aligned row of the replay timeline: the original side next to the
/// replayed side (PRD 04 section 11.8). Either side may be absent when one
/// execution has an entry the other lacks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayTimelineEntry {
    /// Row position (0-based, stable for a given replay).
    pub index: u32,
    /// Original entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<TimelineEntry>,
    /// Replayed entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replayed: Option<TimelineEntry>,
    /// Divergence at this row, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divergence: Option<Divergence>,
    /// Replayed minus original duration in milliseconds, for timed rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing_delta_ms: Option<i64>,
}
