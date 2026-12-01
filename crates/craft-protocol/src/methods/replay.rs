//! `replay.*` methods (PRD 04 section 11).
//!
//! Replay never overwrites original history: every mode that executes creates a
//! new, independent execution. Creating a replay (`replay.create`), running it
//! (`replay.start`) and reading raw material are three separately authorized
//! operations (`replay.create`, `replay.run` and `raw_payload.read`).

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::dto::{
    ComparisonPolicy, ReplayComparison, ReplayConfig, ReplayManifest, ReplayMode, ReplaySource,
    ReplayTimelineEntry, TimelineFilter,
};
use crate::error::ErrorKind;
use crate::ids::{ExecutionId, ReplayId, SessionId};
use crate::jsonrpc::RpcError;
use crate::pagination::{PageInfo, PageRequest};

use super::is_false;

/// Params of `replay.create`.
///
/// Mode-specific rules checked by [`ReplayCreateParams::validate`]:
///
/// | Mode | Needs | Rejects |
/// |---|---|---|
/// | `inspection`, `deterministic_simulation` | a source | provider and tool overrides |
/// | `provider_reexecution` | a source | tool policy overrides |
/// | `tool_reexecution` | a source | provider and model overrides |
/// | `branch` | `source.checkpoint_id`, or `source.execution_id` with `source.event_sequence` | none |
/// | `comparative` | `source.execution_id` and `config.compare_with_execution_id` | all overrides |
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayCreateParams {
    /// Session of the source history.
    pub session_id: SessionId,
    /// Replay mode.
    pub mode: ReplayMode,
    /// What to replay.
    pub source: ReplaySource,
    /// Overrides and policies.
    #[serde(default)]
    pub config: ReplayConfig,
    /// Free-text label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl ReplayCreateParams {
    /// Checks the mode-specific rules.
    ///
    /// # Errors
    ///
    /// A `validation` [`RpcError`] naming the problem. Silently ignoring an
    /// override would let a user believe a different model or tool policy was
    /// exercised, so inapplicable overrides are rejected instead.
    pub fn validate(&self) -> Result<(), RpcError> {
        let fail = |reason: &str| {
            Err(RpcError::from_kind(ErrorKind::Validation, reason)
                .with_details(json!({"field": "replay", "reason": reason})))
        };
        if self.mode == ReplayMode::Unknown {
            return fail("unknown replay mode");
        }
        if !self.source.is_resolvable() {
            return fail("source needs execution_id or checkpoint_id");
        }
        let c = &self.config;
        let provider_overrides = c.provider.is_some()
            || c.model.is_some()
            || !c.parameters.is_empty()
            || c.system_instructions.is_some();
        let tool_overrides = c.default_tool_policy.is_some()
            || !c.tool_policies.is_empty()
            || !c.approved_tool_invocations.is_empty()
            || c.allow_side_effects;
        if provider_overrides && !self.mode.can_call_providers() {
            return fail(
                "provider, model, parameter and instruction overrides need a mode that calls providers",
            );
        }
        if tool_overrides && !self.mode.can_run_tools() {
            return fail("tool policies and allow_side_effects need a mode that can run tools");
        }
        match self.mode {
            ReplayMode::Branch
                if self.source.checkpoint_id.is_none()
                    && !(self.source.execution_id.is_some()
                        && self.source.event_sequence.is_some()) =>
            {
                return fail(
                    "branch needs source.checkpoint_id, or source.execution_id with source.event_sequence",
                );
            }
            ReplayMode::Comparative
                if self.source.execution_id.is_none() || c.compare_with_execution_id.is_none() =>
            {
                return fail(
                    "comparative needs source.execution_id and config.compare_with_execution_id",
                );
            }
            _ => {}
        }
        if self.mode != ReplayMode::Comparative && c.compare_with_execution_id.is_some() {
            return fail("compare_with_execution_id is only valid in comparative mode");
        }
        Ok(())
    }
}

/// Result of `replay.create`, `replay.get`, `replay.start` and `replay.cancel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayManifestResult {
    /// The manifest in its current state.
    pub replay: ReplayManifest,
}

/// Params of `replay.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayGetParams {
    /// Replay.
    pub replay_id: ReplayId,
}

/// Which side(s) of the replay timeline to return.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayTimelineSide {
    /// Both, aligned row by row.
    #[default]
    Both,
    /// Only the original execution.
    Original,
    /// Only the replayed execution.
    Replayed,
    /// A side introduced by a newer protocol revision (treated as `both`).
    #[serde(other)]
    Unknown,
}

/// Params of `replay.timeline`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayTimelineParams {
    /// Replay.
    pub replay_id: ReplayId,
    /// Which side(s); default both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<ReplayTimelineSide>,
    /// Filters applied to both sides.
    #[serde(default, skip_serializing_if = "TimelineFilter::is_empty")]
    pub filter: TimelineFilter,
    /// Only rows with a divergence.
    #[serde(default, skip_serializing_if = "is_false")]
    pub only_divergent: bool,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `replay.timeline`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayTimelineResult {
    /// Aligned rows.
    pub entries: Vec<ReplayTimelineEntry>,
    /// Total divergences of the replay (not only on this page).
    #[serde(default)]
    pub total_divergences: u32,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `replay.start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayStartParams {
    /// Replay.
    pub replay_id: ReplayId,
    /// Must be true when the manifest says `side_effects_possible`: starting such
    /// a replay is an explicit acknowledgement that tools may change external
    /// state. See [`ReplayStartParams::check_confirmation`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub confirm_side_effects: bool,
}

impl ReplayStartParams {
    /// Whether the start request may proceed for `manifest`.
    ///
    /// # Errors
    ///
    /// `replay_not_allowed` (`-32028`) when the replay may cause side effects
    /// and `confirm_side_effects` is not set.
    pub fn check_confirmation(&self, manifest: &ReplayManifest) -> Result<(), RpcError> {
        if manifest.side_effects_possible && !self.confirm_side_effects {
            return Err(RpcError::from_kind(
                ErrorKind::ReplayNotAllowed,
                "this replay may execute tools with external side effects; resend with confirm_side_effects",
            )
            .with_details(json!({
                "replay_id": manifest.id,
                "reason": "side_effects_not_confirmed",
                "mode": manifest.mode,
            })));
        }
        Ok(())
    }
}

/// Params of `replay.cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayCancelParams {
    /// Replay.
    pub replay_id: ReplayId,
    /// Optional reason recorded with the cancellation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Params of `replay.compare`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayCompareParams {
    /// Replay whose execution is compared.
    pub replay_id: ReplayId,
    /// Baseline; defaults to the replay's source execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_execution_id: Option<ExecutionId>,
    /// Policy; defaults to the manifest's `config.comparison`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<ComparisonPolicy>,
    /// Most divergences to inline (the server clamps); the rest are reachable
    /// through `replay.timeline` with `only_divergent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_divergences: Option<u32>,
}

/// Result of `replay.compare`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayCompareResult {
    /// The comparison.
    pub comparison: ReplayComparison,
}
