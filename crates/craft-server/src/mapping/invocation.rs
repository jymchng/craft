//! Domain to wire mapping for `provider_invocation` and `tool_invocation`.
//!
//! # Provider invocations
//!
//! * Status: `started`/`prepared`/`sent`/`streaming` are `in_progress`.
//! * `root_invocation_id` is the domain's `original_invocation_id`;
//!   `previous_invocation_id`, `retry_reason`, `retry_policy`, `backoff_ms` come
//!   from its `retry` record.
//! * `input_message_ids`, `tool_definitions`, `response_metadata` and
//!   `capture_level` are empty/`None`: the domain does not record them.
//! * `usage.cost` is `None` (no cost model in the domain).
//! * Normalized request/response references are `standard` artifacts; raw
//!   request/response references are `raw` artifacts and are **only** included
//!   for principals holding `raw_payload.read` (`raw_captured` still tells
//!   whether they exist).
//!
//! # Tool invocations
//!
//! A tool invocation is a domain `ToolExecution` (ADR 0010). `tli_<body>` is the
//! execution id (`tex_<body>`) with its prefix swapped; `tool_execution_id`
//! carries the `tex_` form.
//!
//! * `input` is only included for principals holding `raw_payload.read` (tool
//!   input may contain secrets); everyone else gets `input_ref` (when the input
//!   was stored as an artifact) and no inline input. `output` is never inline:
//!   the domain only stores `output_ref`.
//! * `execution_id` is required on the wire but optional in the domain; when
//!   absent it is reported as `exn_unattributed`.
//! * `tool_name` and `tool_id` are both the domain tool id.
//! * Status: `requested` and `awaiting_approval` are `awaiting_permission`.
//! * `capture_level` and `replay_policy_detail` (except for custom policies) are
//!   `None`.

use craft_domain::entities as d;
use craft_domain::entities::{FinishReason, PolicyEffect, ProviderInvocation, ToolExecution};
use craft_domain::state::{ProviderInvocationStatus, ToolExecutionStatus};
use craft_protocol::dto as w;
use craft_protocol::ids as wid;
use serde_json::Value;

use super::common::{HandlerResult, enum_to_wire, wire};
use super::execution::{artifact_ref, error_summary, json_object, rewire, token_usage};

/// Wire provider invocation status.
pub(crate) fn provider_status(s: ProviderInvocationStatus) -> w::ProviderInvocationStatus {
    match s {
        ProviderInvocationStatus::Started
        | ProviderInvocationStatus::Prepared
        | ProviderInvocationStatus::Sent
        | ProviderInvocationStatus::Streaming => w::ProviderInvocationStatus::InProgress,
        ProviderInvocationStatus::Completed => w::ProviderInvocationStatus::Completed,
        ProviderInvocationStatus::Failed => w::ProviderInvocationStatus::Failed,
        ProviderInvocationStatus::Cancelled => w::ProviderInvocationStatus::Cancelled,
    }
}

fn finish_reason(f: &FinishReason) -> String {
    match f {
        FinishReason::Stop => "stop".to_owned(),
        FinishReason::Length => "length".to_owned(),
        FinishReason::ToolCalls => "tool_calls".to_owned(),
        FinishReason::ContentFilter => "content_filter".to_owned(),
        FinishReason::Other(o) => o.clone(),
    }
}

fn retry_reason(r: craft_domain::entities::RetryReason) -> String {
    serde_json::to_value(r)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "other".to_owned())
}

/// Wire provider invocation.
pub(crate) fn provider_invocation(
    i: &ProviderInvocation,
    raw_grant: bool,
) -> HandlerResult<w::ProviderInvocation> {
    let std = w::ArtifactSensitivity::Standard;
    let raw = w::ArtifactSensitivity::Raw;
    let art = |a: &Option<d::ArtifactRef>, s| a.as_ref().map(|a| artifact_ref(a, s)).transpose();
    let raw_captured = i.raw_request.is_some() || i.raw_response.is_some();
    Ok(w::ProviderInvocation {
        schema_version: w::default_schema_version(),
        id: wire(&i.id)?,
        session_id: wire(&i.session_id)?,
        execution_id: wire(&i.execution_id)?,
        turn_id: i.turn_id.as_ref().map(wire).transpose()?,
        agent_id: None,
        provider: i.provider_id.to_string(),
        model: i.model_id.to_string(),
        endpoint: i.endpoint_id.clone(),
        status: provider_status(i.status),
        streaming: i.status == ProviderInvocationStatus::Streaming
            || i.time_to_first_token_ms.is_some(),
        attempt: i.attempt,
        root_invocation_id: i.original_invocation_id.as_ref().map(wire).transpose()?,
        previous_invocation_id: i
            .retry
            .as_ref()
            .map(|r| wire(&r.previous_invocation_id))
            .transpose()?,
        retry_reason: i.retry.as_ref().map(|r| retry_reason(r.reason)),
        retry_policy: i.retry.as_ref().map(|r| r.policy.clone()),
        backoff_ms: i.retry.as_ref().map(|r| r.backoff_ms),
        parameters: json_object(&i.request_params),
        input_message_ids: Vec::new(),
        tool_definitions: Vec::new(),
        started_at: i.started_at,
        completed_at: i.completed_at,
        time_to_first_token_ms: i.time_to_first_token_ms,
        latency_ms: i.latency_ms,
        http_status: i.http_status,
        provider_request_id: i.provider_request_id.clone(),
        finish_reason: i.finish_reason.as_ref().map(finish_reason),
        usage: w::InvocationUsage {
            reported: i.usage.reported.as_ref().map(token_usage),
            estimated: i.usage.estimated.as_ref().map(token_usage),
            cost: None,
        },
        response_metadata: w::JsonObject::new(),
        error: i.error.as_ref().map(error_summary),
        normalized_request: art(&i.normalized_request, std)?,
        normalized_response: art(&i.normalized_response, std)?,
        raw_captured,
        raw_request: if raw_grant {
            art(&i.raw_request, raw)?
        } else {
            None
        },
        raw_response: if raw_grant {
            art(&i.raw_response, raw)?
        } else {
            None
        },
        raw_stream: None,
        capture_level: None,
        trace_id: i.trace_id.as_ref().map(wire::<wid::TraceId>).transpose()?,
        span_id: i.span_id.as_ref().map(wire::<wid::SpanId>).transpose()?,
    })
}

/// One attempt of a retry chain.
pub(crate) fn attempt(i: &ProviderInvocation) -> HandlerResult<w::ProviderAttempt> {
    Ok(w::ProviderAttempt {
        invocation_id: wire(&i.id)?,
        attempt: i.attempt,
        status: provider_status(i.status),
        started_at: i.started_at,
        completed_at: i.completed_at,
        retry_reason: i.retry.as_ref().map(|r| retry_reason(r.reason)),
        backoff_ms: i.retry.as_ref().map(|r| r.backoff_ms),
        http_status: i.http_status,
        error: i.error.as_ref().map(error_summary),
    })
}

/// Wire tool invocation status.
pub(crate) fn tool_status(s: ToolExecutionStatus) -> w::ToolInvocationStatus {
    match s {
        ToolExecutionStatus::Requested | ToolExecutionStatus::AwaitingApproval => {
            w::ToolInvocationStatus::AwaitingPermission
        }
        ToolExecutionStatus::Running => w::ToolInvocationStatus::Running,
        ToolExecutionStatus::Completed => w::ToolInvocationStatus::Completed,
        ToolExecutionStatus::Failed => w::ToolInvocationStatus::Failed,
        ToolExecutionStatus::Denied => w::ToolInvocationStatus::Denied,
        ToolExecutionStatus::Cancelled => w::ToolInvocationStatus::Cancelled,
    }
}

fn side_effect(s: d::SideEffectClass) -> w::SideEffectClass {
    match s {
        d::SideEffectClass::PureReadOnly => w::SideEffectClass::ReadOnly,
        d::SideEffectClass::Deterministic => w::SideEffectClass::Deterministic,
        d::SideEffectClass::Recordable => w::SideEffectClass::Recordable,
        d::SideEffectClass::SideEffecting => w::SideEffectClass::SideEffecting,
        d::SideEffectClass::Irreversible => w::SideEffectClass::Irreversible,
        d::SideEffectClass::Unknown => w::SideEffectClass::UnknownEffects,
    }
}

/// Wire side-effect class to the domain class (for list filters).
pub(crate) fn side_effect_to_domain(s: w::SideEffectClass) -> Option<d::SideEffectClass> {
    Some(match s {
        w::SideEffectClass::ReadOnly => d::SideEffectClass::PureReadOnly,
        w::SideEffectClass::Deterministic => d::SideEffectClass::Deterministic,
        w::SideEffectClass::Recordable => d::SideEffectClass::Recordable,
        w::SideEffectClass::SideEffecting => d::SideEffectClass::SideEffecting,
        w::SideEffectClass::Irreversible => d::SideEffectClass::Irreversible,
        w::SideEffectClass::UnknownEffects => d::SideEffectClass::Unknown,
        _ => return None,
    })
}

fn replay_policy(p: &d::ReplayPolicy) -> (w::ReplayPolicy, Option<String>) {
    match p {
        d::ReplayPolicy::ReplayRecordedResult => (w::ReplayPolicy::ReplayRecordedResult, None),
        d::ReplayPolicy::ReexecuteReadOnly => (w::ReplayPolicy::ReexecuteReadOnly, None),
        d::ReplayPolicy::ReexecuteWithApproval => (w::ReplayPolicy::ReexecuteWithApproval, None),
        d::ReplayPolicy::NeverReexecute => (w::ReplayPolicy::NeverReexecute, None),
        d::ReplayPolicy::Custom(name) => (w::ReplayPolicy::Custom, Some(name.clone())),
    }
}

/// Wire tool invocation. `approvals` are resolved by the caller.
pub(crate) fn tool_invocation(
    t: &ToolExecution,
    raw_grant: bool,
    approvals: Vec<w::ApprovalRef>,
) -> HandlerResult<w::ToolInvocation> {
    let permission = match &t.permission_decision {
        Some(p) => Some(w::PermissionDecisionSummary {
            outcome: match p.effect {
                PolicyEffect::Allow => w::PermissionOutcome::Allowed,
                PolicyEffect::Deny => w::PermissionOutcome::Denied,
                PolicyEffect::Ask => w::PermissionOutcome::ApprovalRequired,
            },
            policy_id: p.policy_id.as_ref().map(wire).transpose()?,
            policy_name: None,
            risk: p.risk.as_ref().map(enum_to_wire).transpose()?,
            reason: p.reason.as_deref().map(crate::error_map::sanitize_message),
            evaluated_at: Some(p.evaluated_at),
        }),
        None => None,
    };
    let (policy, detail) = match &t.replay_policy {
        Some(p) => replay_policy(p),
        None => replay_policy(&t.side_effect_class.default_replay_policy()),
    };
    let duration_ms = match (t.started_at, t.completed_at) {
        (Some(s), Some(c)) => u64::try_from((c - s).num_milliseconds().max(0)).ok(),
        _ => None,
    };
    let std = w::ArtifactSensitivity::Standard;
    let execution_id = match &t.execution_id {
        Some(e) => wire(e)?,
        None => wid::ExecutionId::new("exn_unattributed").map_err(|_| {
            crate::mapping::HandlerError::Rpc(crate::error_map::internal_error(
                "static id invalid",
                None,
            ))
        })?,
    };
    Ok(w::ToolInvocation {
        schema_version: w::default_schema_version(),
        id: rewire(&t.id, "tli")?,
        session_id: wire(&t.session_id)?,
        execution_id,
        turn_id: Some(wire(&t.turn_id)?),
        agent_id: t
            .agent_id
            .as_ref()
            .map(super::execution::agent_to_wire)
            .transpose()?,
        parent_invocation_id: t
            .parent_invocation_id
            .as_ref()
            .map(|p| rewire(p, "tli"))
            .transpose()?,
        tool_execution_id: Some(wire(&t.id)?),
        tool_name: t.tool_id.to_string(),
        tool_id: Some(t.tool_id.to_string()),
        tool_version: t.tool_version.clone(),
        status: tool_status(t.status),
        input: if raw_grant && !t.input.is_null() {
            Some(t.input.clone())
        } else {
            None
        },
        input_ref: t
            .input_artifact
            .as_ref()
            .map(|a| artifact_ref(a, std))
            .transpose()?,
        output: None::<Value>,
        output_ref: t
            .output_artifact
            .as_ref()
            .map(|a| artifact_ref(a, std))
            .transpose()?,
        artifacts: Vec::new(),
        started_at: t.started_at,
        completed_at: t.completed_at,
        duration_ms,
        exit_code: t.exit_status.map(i64::from),
        error: t.error.as_ref().map(error_summary),
        permission,
        approvals,
        execution_backend: t.execution_backend.clone(),
        side_effect_class: side_effect(t.side_effect_class),
        replay_policy: policy,
        replay_policy_detail: detail,
        capture_level: None,
        trace_id: t.trace_id.as_ref().map(wire::<wid::TraceId>).transpose()?,
        span_id: t.span_id.as_ref().map(wire::<wid::SpanId>).transpose()?,
    })
}
