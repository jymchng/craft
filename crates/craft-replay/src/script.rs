//! The recorded script of a replay: provider responses in order and tool
//! results by invocation, rebuilt from the durable records of the source
//! execution.
//!
//! Responses are reconstructed from the transcript with the same step model
//! the comparison uses (`craft_application::services::debug::steps`): one
//! response per model turn, carrying its assistant text, its tool calls (by
//! the tool's model-facing name) and the finish reason and usage of the
//! paired successful provider invocation. Reasoning content and provider
//! metadata are not part of the transcript, so they are not replayed (the
//! manifest's `missing_dependencies` says so).

use std::collections::BTreeMap;

use craft_application::ports::{ReplayPlan, ToolOutcome, ToolOutcomeStatus};
use craft_application::services::debug::{ExecutionRecord, steps};
use craft_domain::entities::{FinishReason as DomainFinish, ItemPayload, ToolExecution};
use craft_domain::ids::{ProviderInvocationId, ToolExecutionId};
use craft_domain::names::ToolId;
use craft_domain::state::{ProviderInvocationStatus, ToolExecutionStatus};
use craft_provider::{ChatResponse, ContentBlock, FinishReason, Usage};

/// One recorded model response.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedResponse {
    /// The provider invocation it came from.
    pub invocation_id: Option<ProviderInvocationId>,
    /// The normalized response served again.
    pub response: ChatResponse,
}

/// One recorded tool invocation and the outcome the model saw.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedTool {
    /// The source record.
    pub record: ToolExecution,
    /// The outcome returned to the model.
    pub outcome: ToolOutcome,
    /// Whether the original host rejected the call (denied, invalid) rather
    /// than running it.
    pub rejected: bool,
}

/// Everything served during a replay.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Script {
    /// Provider responses in order.
    pub responses: Vec<RecordedResponse>,
    /// Tool invocations in request order.
    pub tools: Vec<RecordedTool>,
}

fn finish(d: Option<&DomainFinish>, has_calls: bool) -> FinishReason {
    match d {
        Some(DomainFinish::Stop) => FinishReason::Stop,
        Some(DomainFinish::Length) => FinishReason::Length,
        Some(DomainFinish::ToolCalls) => FinishReason::ToolCalls,
        Some(DomainFinish::ContentFilter) => FinishReason::ContentFilter,
        Some(DomainFinish::Other(_)) => FinishReason::Other,
        None if has_calls => FinishReason::ToolCalls,
        None => FinishReason::Stop,
    }
}

/// Build the script of `plan`. `names` maps tool ids to the names the model
/// uses (from the tool host's definitions); unknown ids use the id itself.
#[must_use]
pub fn build_script(plan: &ReplayPlan, names: &BTreeMap<ToolId, String>) -> Script {
    let record = ExecutionRecord {
        execution: plan.source_execution.clone(),
        turn_ids: Vec::new(),
        items: plan.source_items.clone(),
        invocations: plan.source_invocations.clone(),
        tools: plan.source_tools.clone(),
        truncated: false,
    };
    let by_id: BTreeMap<ProviderInvocationId, &craft_domain::entities::ProviderInvocation> =
        plan.source_invocations.iter().map(|i| (i.id, i)).collect();
    let default_model = plan
        .source_invocations
        .iter()
        .find(|i| i.status == ProviderInvocationStatus::Completed)
        .map_or_else(|| "recorded".to_owned(), |i| i.model_id.to_string());
    let mut responses = Vec::new();
    for step in steps(&record) {
        let mut content = Vec::new();
        if !step.text.is_empty() {
            content.push(ContentBlock::text(step.text.clone()));
        }
        for call in &step.calls {
            let name = names
                .get(&call.tool_id)
                .cloned()
                .unwrap_or_else(|| call.tool_id.to_string());
            content.push(ContentBlock::tool_call(
                call.tool_execution_id.to_string(),
                name,
                call.arguments.clone(),
            ));
        }
        let inv = step.invocation.and_then(|i| by_id.get(&i).copied());
        let usage = inv
            .and_then(|i| i.usage.effective())
            .map(|u| Usage::reported(u.input_tokens, u.output_tokens));
        responses.push(RecordedResponse {
            invocation_id: step.invocation,
            response: ChatResponse {
                id: None,
                model: inv.map_or_else(|| default_model.clone(), |i| i.model_id.to_string()),
                content,
                finish_reason: finish(step.finish_reason.as_ref(), !step.calls.is_empty()),
                raw_finish_reason: None,
                usage,
                request_id: None,
                provider_metadata: BTreeMap::new(),
            },
        });
    }
    let tools = plan
        .source_tools
        .iter()
        .map(|t| recorded_tool(&record, t))
        .collect();
    Script { responses, tools }
}

fn recorded_tool(record: &ExecutionRecord, t: &ToolExecution) -> RecordedTool {
    let result = record.tool_result(&t.id).and_then(|i| match &i.payload {
        ItemPayload::ToolResult(r) => Some(r),
        _ => None,
    });
    let text = result.map_or_else(
        || {
            t.error.as_ref().map_or_else(
                || "the recorded invocation has no recorded output".to_owned(),
                |e| e.message.clone(),
            )
        },
        |r| r.output.clone(),
    );
    let (status, rejected) = match t.status {
        ToolExecutionStatus::Completed if result.is_some_and(|r| r.is_error) => {
            (ToolOutcomeStatus::Failed, false)
        }
        ToolExecutionStatus::Completed => (ToolOutcomeStatus::Succeeded, false),
        ToolExecutionStatus::Denied => (ToolOutcomeStatus::Denied, true),
        ToolExecutionStatus::Cancelled => (ToolOutcomeStatus::Cancelled, false),
        _ => (ToolOutcomeStatus::Failed, false),
    };
    let mut outcome = ToolOutcome::text(status, text);
    if let Some(r) = result {
        outcome.is_error = r.is_error;
        outcome.truncated = r.truncated;
    }
    if let Some(e) = &t.error {
        outcome.error_code = Some(e.code.clone());
    }
    RecordedTool {
        record: t.clone(),
        outcome,
        rejected,
    }
}

/// Index of recorded tools by invocation id.
#[must_use]
pub fn tool_index(script: &Script) -> BTreeMap<ToolExecutionId, usize> {
    script
        .tools
        .iter()
        .enumerate()
        .map(|(i, t)| (t.record.id, i))
        .collect()
}
