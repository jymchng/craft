//! Input capture for replay manifests (PRD 04 §11.2-11.3): which recorded
//! records a replay depends on, which artifacts it references, and an honest
//! list of what cannot be reproduced.

use std::collections::BTreeSet;

use craft_domain::entities::{ArtifactRef, ItemPayload, ReplayInputs, ReplayMode};
use craft_domain::state::{ItemStatus, ProviderInvocationStatus, ToolExecutionStatus};

use super::records::ExecutionRecord;

/// Captured inputs plus the human-readable gaps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapturedInputs {
    /// Record references.
    pub inputs: ReplayInputs,
    /// Artifacts the replay depends on (recorded payloads).
    pub artifacts: Vec<ArtifactRef>,
    /// What cannot be reproduced exactly.
    pub missing: Vec<String>,
}

fn push_artifact(out: &mut Vec<ArtifactRef>, seen: &mut BTreeSet<String>, a: Option<&ArtifactRef>) {
    if let Some(a) = a
        && seen.insert(a.artifact_id.to_string())
    {
        out.push(a.clone());
    }
}

/// Capture the inputs of replaying `record` in `mode`; `current_runtime`
/// is the version of the craft build that will run the replay.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn capture(
    record: &ExecutionRecord,
    mode: ReplayMode,
    current_runtime: &str,
) -> CapturedInputs {
    let mut out = CapturedInputs::default();
    let mut seen = BTreeSet::new();
    let ex = &record.execution;
    let inputs = &mut out.inputs;
    inputs.trigger_turn_id = record.turn_ids.first().copied();
    inputs.user_input_item_ids = record
        .items
        .iter()
        .filter(|i| matches!(i.payload, ItemPayload::UserMessage(_)))
        .map(|i| i.id)
        .collect();
    inputs.prefix_before_ordinal = record.items.first().map(|i| i.ordinal.get());
    inputs.provider_invocation_ids = record.invocations.iter().map(|i| i.id).collect();
    inputs.tool_execution_ids = record.tools.iter().map(|t| t.id).collect();
    let mut approvals: Vec<_> = record.tools.iter().filter_map(|t| t.approval_id).collect();
    approvals.dedup();
    inputs.approval_ids = approvals;
    if let Some(first) = record.invocations.first() {
        inputs.original_provider = Some(first.provider_id.clone());
        inputs.original_model = Some(first.model_id.clone());
    }
    inputs.source_runtime_version = Some(ex.runtime_version.clone());
    inputs
        .configuration_snapshot
        .clone_from(&ex.configuration_snapshot);
    push_artifact(
        &mut out.artifacts,
        &mut seen,
        ex.configuration_snapshot.as_ref(),
    );

    let missing = &mut out.missing;
    if record.truncated {
        missing.push(
            "the source execution exceeds the replay record bound; only its first records are replayed"
                .to_owned(),
        );
    }
    if !ex.status.is_terminal() {
        missing.push(format!(
            "the source execution is still {}; the recorded history may be incomplete",
            ex.status
        ));
    }
    if inputs.user_input_item_ids.is_empty() && mode != ReplayMode::Comparative {
        missing.push("the trigger turn has no recorded user input".to_owned());
    }
    if ex.configuration_snapshot.is_none() {
        missing.push(
            "no frozen runtime configuration snapshot was recorded; the replay uses the current configuration"
                .to_owned(),
        );
    }
    if ex.runtime_version != current_runtime {
        missing.push(format!(
            "recorded with craft {}, replayed with craft {current_runtime}",
            ex.runtime_version
        ));
    }

    let mut without_response = 0usize;
    let mut without_request = 0usize;
    let mut failed_attempts = 0usize;
    for inv in &record.invocations {
        push_artifact(
            &mut out.artifacts,
            &mut seen,
            inv.normalized_request.as_ref(),
        );
        push_artifact(
            &mut out.artifacts,
            &mut seen,
            inv.normalized_response.as_ref(),
        );
        match inv.status {
            ProviderInvocationStatus::Completed => {
                if inv.normalized_response.is_none() {
                    without_response += 1;
                }
                if inv.normalized_request.is_none() {
                    without_request += 1;
                }
            }
            _ => failed_attempts += 1,
        }
    }
    if without_response > 0 {
        missing.push(format!(
            "{without_response} provider response payload(s) were not captured; recorded responses are reconstructed from the transcript (text, tool calls, finish reason) without reasoning content or provider metadata"
        ));
    }
    if without_request > 0 && matches!(mode, ReplayMode::ProviderReexecution | ReplayMode::Branch) {
        missing.push(format!(
            "{without_request} provider request payload(s) were not captured; re-execution rebuilds requests from the transcript and the current context engine"
        ));
    }
    if failed_attempts > 0 {
        missing.push(format!(
            "{failed_attempts} failed or incomplete provider attempt(s) are not re-simulated (retries are not reproduced)"
        ));
    }

    for t in &record.tools {
        push_artifact(&mut out.artifacts, &mut seen, t.input_artifact.as_ref());
        push_artifact(&mut out.artifacts, &mut seen, t.output_artifact.as_ref());
        let has_result = record.tool_result(&t.id).is_some() || t.output_artifact.is_some();
        if !has_result
            || !matches!(
                t.status,
                ToolExecutionStatus::Completed
                    | ToolExecutionStatus::Failed
                    | ToolExecutionStatus::Denied
            )
        {
            missing.push(format!(
                "tool invocation {} ({}) has no recorded result (status {}); replay cannot return its output",
                t.id, t.tool_id, t.status
            ));
        }
    }
    for item in &record.items {
        if item.status == ItemStatus::Redacted {
            missing.push(format!(
                "item {} was redacted; its content cannot be replayed",
                item.id
            ));
        }
        if let ItemPayload::AgentDelegation(_) = item.payload {
            missing.push(format!(
                "child-agent work delegated by item {} is not replayed; its recorded result is used",
                item.id
            ));
        }
    }
    if matches!(mode, ReplayMode::ToolReexecution | ReplayMode::Branch) {
        missing.push(
            "workspace file contents are not snapshotted; re-executed tools observe the current workspace"
                .to_owned(),
        );
    }
    if matches!(mode, ReplayMode::ProviderReexecution | ReplayMode::Branch) {
        missing.push(
            "model sampling is not deterministic; re-executed provider calls may differ even with identical requests"
                .to_owned(),
        );
    }
    out
}
