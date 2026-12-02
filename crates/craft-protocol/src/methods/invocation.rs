//! `provider_invocation.*` and `tool_invocation.*` methods: the provider and
//! tool inspectors (PRD 04 sections 7, 8, 12.3, 12.4).
//!
//! Records returned here are sanitized and carry artifact references instead of
//! payloads. Fetching a payload is a separate, separately authorized call
//! (`artifact.read`); raw provider payloads additionally need the
//! `raw_payload.read` grant.

use serde::{Deserialize, Serialize};

use super::is_false;
use crate::dto::{
    ProviderAttempt, ProviderInvocation, ProviderInvocationStatus, SideEffectClass, ToolInvocation,
    ToolInvocationStatus,
};
use crate::ids::{AgentId, ExecutionId, ProviderInvocationId, SessionId, ToolInvocationId, TurnId};
use crate::pagination::{PageInfo, PageRequest};

/// Params of `provider_invocation.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInvocationListParams {
    /// Session.
    pub session_id: SessionId,
    /// Only this execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Only this turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Only this agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Only this provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Only this model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Only these statuses; empty means all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub statuses: Vec<ProviderInvocationStatus>,
    /// Only first attempts; follow `provider_invocation.get` for the retry
    /// chain.
    #[serde(default, skip_serializing_if = "is_false")]
    pub first_attempts_only: bool,
    /// Pagination (ordered by start, newest first).
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `provider_invocation.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderInvocationListResult {
    /// Invocations. Retries are separate records.
    pub items: Vec<ProviderInvocation>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `provider_invocation.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInvocationGetParams {
    /// Invocation.
    pub invocation_id: ProviderInvocationId,
}

/// Result of `provider_invocation.get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderInvocationGetResult {
    /// The invocation. Raw payload references (`raw_request`, `raw_response`,
    /// `raw_stream`) are present only when the caller holds `raw_payload.read`;
    /// `raw_captured` tells whether any exist.
    pub invocation: ProviderInvocation,
    /// The whole retry chain in attempt order, including this invocation. A
    /// single element when the call was never retried.
    pub attempts: Vec<ProviderAttempt>,
}

/// Params of `tool_invocation.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolInvocationListParams {
    /// Session.
    pub session_id: SessionId,
    /// Only this execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Only this turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Only this agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Only this tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Only these statuses; empty means all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub statuses: Vec<ToolInvocationStatus>,
    /// Only this side-effect class.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_effect_class: Option<SideEffectClass>,
    /// Only children of this invocation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_invocation_id: Option<ToolInvocationId>,
    /// Pagination (ordered by start, newest first).
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `tool_invocation.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInvocationListResult {
    /// Invocations.
    pub items: Vec<ToolInvocation>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `tool_invocation.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolInvocationGetParams {
    /// Invocation.
    pub invocation_id: ToolInvocationId,
}

/// Result of `tool_invocation.get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInvocationGetResult {
    /// The invocation with its permission decision and approval history. Large
    /// inputs and outputs are `input_ref` / `output_ref` artifacts.
    pub invocation: ToolInvocation,
    /// Nested invocations it caused (bounded; list them with
    /// `parent_invocation_id` for more).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub child_invocation_ids: Vec<ToolInvocationId>,
}
