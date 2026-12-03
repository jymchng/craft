//! Domain to wire mapping for `agent`.
//!
//! * `AgentDelegation.attempt` has no wire field; the stored result
//!   (`result_summary`, `result_structured`, `result_artifact_ids`,
//!   `result_error`) is the wire `result` of a terminal delegation.
//! * Free-form `input_context` / `output_contract` values: a JSON string is the
//!   summary / description; an object may carry `summary` (+ `item_ids`,
//!   `artifact_ids`) / `description` (+ `schema`); any other JSON value is
//!   stored as its JSON text. On output they are always objects.
//! * `SessionSummary.status`: the domain's `cancelled` has no wire name and is
//!   reported as `unknown` (an archived session is `archived`).
//! * `agent.spawn` with `new_worktree` provisions a Git worktree of the
//!   parent's repository for the child (`branch` optional); `branch` without
//!   `new_worktree`, or `new_worktree` with `workspace_id`, is a validation
//!   error.
//! * `agent.delegate` with `resume_parent: true` maps to the `wake_parent`
//!   delivery, otherwise `notify`.

use craft_application::services::{
    ChildView, ChildWorktree, DelegateTask, OrchestrationService, SpawnChild,
};
use craft_domain::entities as d;
use craft_domain::names::{AgentId, ModelId, ProviderId};
use craft_protocol::dto as w;
use craft_protocol::methods::{AgentDelegateParams, AgentSpawnParams};
use serde_json::{Value, json};

use super::common::{HandlerError, HandlerResult, dom, enum_to_domain, enum_to_wire, wire};
use super::execution::{agent_to_domain, agent_to_wire};
use crate::error_map::validation_error;

fn bad(field: &str, reason: &str) -> HandlerError {
    HandlerError::Rpc(validation_error(field, reason))
}

/// Wire session summary of a domain session.
pub(crate) fn session_summary(s: &d::Session) -> HandlerResult<w::SessionSummary> {
    let status = if s.archived_at.is_some() {
        w::SessionStatus::Archived
    } else {
        enum_to_wire(&s.status).unwrap_or(w::SessionStatus::Unknown)
    };
    Ok(w::SessionSummary {
        id: wire(&s.id)?,
        parent_session_id: s.parent_session_id.as_ref().map(wire).transpose()?,
        title: s.title.clone(),
        status,
        execution_mode: enum_to_wire(&s.execution_mode)?,
        current_turn_id: s.current_turn_id.as_ref().map(wire).transpose()?,
        last_event_sequence: s.last_event_sequence.map_or(0, |q| q.get()),
        updated_at: s.updated_at,
        attention: None,
        activity: None,
        usage: None,
        child_count: None,
        active_children: None,
    })
}

/// Wire delegation.
pub(crate) fn delegation(x: &d::AgentDelegation) -> HandlerResult<w::AgentDelegation> {
    let ctx = &x.input_context;
    let input_context = if ctx.summary.is_empty()
        && ctx.item_ids.is_empty()
        && ctx.artifact_ids.is_empty()
    {
        None
    } else {
        Some(json!({
            "summary": ctx.summary,
            "item_ids": ctx.item_ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "artifact_ids": ctx.artifact_ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
        }))
    };
    let c = &x.output_contract;
    let output_contract = if c.description.is_empty() && c.schema.is_none() {
        None
    } else {
        Some(json!({ "description": c.description, "schema": c.schema }))
    };
    Ok(w::AgentDelegation {
        schema_version: w::default_schema_version(),
        id: wire(&x.id)?,
        parent_session_id: wire(&x.parent_session_id)?,
        child_session_id: Some(wire(&x.child_session_id)?),
        assigned_agent_id: Some(agent_to_wire(&x.assigned_agent_id)?),
        task_description: x.task_description.clone(),
        input_context,
        output_contract,
        status: enum_to_wire(&x.status)?,
        created_at: x.created_at,
        completed_at: x.completed_at,
        delivery: Some(match x.delivery {
            d::ResultDelivery::Notify => w::ResultDelivery::Notify,
            d::ResultDelivery::WakeParent => w::ResultDelivery::WakeParent,
            d::ResultDelivery::AwaitInTurn => w::ResultDelivery::AwaitInTurn,
        }),
        result: delegation_result(x)?,
    })
}

/// The wire result of a terminal delegation.
fn delegation_result(x: &d::AgentDelegation) -> HandlerResult<Option<w::DelegationResult>> {
    if x.is_active() {
        return Ok(None);
    }
    let Some(summary) = x.result_summary.clone() else {
        return Ok(None);
    };
    Ok(Some(w::DelegationResult {
        summary,
        structured: x.result_structured.clone(),
        artifact_ids: x
            .result_artifact_ids
            .iter()
            .map(wire)
            .collect::<HandlerResult<Vec<_>>>()?,
        error: x.result_error.as_ref().map(super::execution::error_summary),
    }))
}

/// Wire agent node from a child view (no store reads; `activity` absent).
pub(crate) fn node(v: &ChildView) -> HandlerResult<w::AgentNode> {
    let mut delegation = delegation(&v.delegation)?;
    // A running delegation whose child waits on an approval or input is
    // reported as `needs_input` (older clients read `unknown`).
    if v.delegation.status == craft_domain::state::DelegationStatus::Running
        && matches!(
            v.child.value.status,
            craft_domain::state::SessionStatus::WaitingForApproval
                | craft_domain::state::SessionStatus::WaitingForInput
        )
    {
        delegation.status = w::DelegationStatus::NeedsInput;
    }
    Ok(w::AgentNode {
        delegation,
        session: Some(session_summary(&v.child.value)?),
        activity: None,
    })
}

/// [`node`] plus the live `activity` facts, derived from durable state by
/// [`OrchestrationService::child_activity`] (bounded store reads), and the
/// child's own child counts on its `session` summary.
pub(crate) async fn node_with_activity(
    orchestration: &OrchestrationService,
    v: &ChildView,
) -> HandlerResult<w::AgentNode> {
    let mut out = node(v)?;
    let child = &v.child.value;
    let d = &v.delegation;
    let a = orchestration.child_activity(v).await?;
    if let Some(summary) = out.session.as_mut() {
        summary.child_count = Some(a.child_count);
        summary.active_children = Some(a.live_children);
    }
    out.activity = Some(w::AgentActivity {
        description: Some(child.title.clone()),
        agent_type: Some(d.assigned_agent_id.to_string()),
        model: child.config.model.as_ref().map(ToString::to_string),
        depth: Some(u32::from(child.depth.get())),
        run: Some(d.attempt),
        total_tokens: Some(a.total_tokens),
        cost_micro_usd: Some(a.cost_micro_usd),
        started_at: a.started_at,
        last_activity_at: Some(child.updated_at),
        worktree: a
            .worktree
            .map(|(path, branch)| w::AgentWorktree { path, branch }),
        active_children: Some(a.active_children),
        tool_call_count: Some(a.tool_call_count),
        last_tool: a.last_tool,
        last_activity_text: a.last_activity_text,
        tree_total_tokens: Some(a.tree.total_tokens),
        tree_cost_micro_usd: Some(a.tree.cost_micro_usd),
        descendants: Some(a.tree.sessions),
        active_descendants: Some(a.tree.active_sessions),
        color: child
            .config
            .agent_definition
            .as_ref()
            .and_then(|def| def.color.clone()),
        deadline: d.deadline,
    });
    Ok(out)
}

/// Wire form of a catalog listing (`agent.definitions.list`).
pub(crate) fn definitions(
    l: &craft_application::services::AgentCatalogListing,
) -> craft_protocol::methods::AgentDefinitionsListResult {
    fn info(a: &craft_application::services::CatalogAgent) -> w::AgentDefinitionInfo {
        let def = &a.definition;
        w::AgentDefinitionInfo {
            name: def.id.to_string(),
            description: def.description.clone(),
            source: match a.source {
                craft_application::services::AgentSource::Builtin => {
                    w::AgentDefinitionSource::Builtin
                }
                craft_application::services::AgentSource::User => w::AgentDefinitionSource::User,
                craft_application::services::AgentSource::Project => {
                    w::AgentDefinitionSource::Project
                }
            },
            path: a.path.as_ref().map(|p| p.display().to_string()),
            trusted: a.trusted,
            tools: def
                .tool_allow_list()
                .map(|t| t.iter().map(ToString::to_string).collect()),
            disallowed_tools: def
                .disallowed_tools
                .iter()
                .map(ToString::to_string)
                .collect(),
            model: def.default_model.as_ref().map(ToString::to_string),
            color: def.color.clone(),
            max_turns: def.max_turns,
            permission_mode: def.permission_mode.clone(),
            worktree_isolation: def.worktree_isolation,
            skills: def.skills.iter().map(ToString::to_string).collect(),
            prompt_bytes: u64::try_from(def.instructions.len()).unwrap_or(u64::MAX),
        }
    }
    craft_protocol::methods::AgentDefinitionsListResult {
        agents: l.agents.iter().map(info).collect(),
        shadowed: l.shadowed.iter().map(info).collect(),
        diagnostics: l
            .diagnostics
            .iter()
            .map(|d| w::AgentDefinitionDiagnostic {
                severity: d.severity.clone(),
                code: d.code.clone(),
                path: d.path.as_ref().map(|p| p.display().to_string()),
                message: d.message.clone(),
            })
            .collect(),
        workspace_trusted: l.workspace_trusted,
    }
}

fn id_list<D: std::str::FromStr>(v: Option<&Value>, field: &str) -> HandlerResult<Vec<D>> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|e| dom(e.as_str().unwrap_or_default(), field))
                .collect()
        })
        .unwrap_or_else(|| Ok(Vec::new()))
}

fn context(v: Option<&Value>) -> HandlerResult<d::DelegationContext> {
    Ok(match v {
        None | Some(Value::Null) => d::DelegationContext::default(),
        Some(Value::String(s)) => d::DelegationContext {
            summary: s.clone(),
            ..d::DelegationContext::default()
        },
        Some(Value::Object(o)) if o.contains_key("summary") => d::DelegationContext {
            summary: o
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            item_ids: id_list(o.get("item_ids"), "input_context.item_ids")?,
            artifact_ids: id_list(o.get("artifact_ids"), "input_context.artifact_ids")?,
        },
        Some(other) => d::DelegationContext {
            summary: other.to_string(),
            ..d::DelegationContext::default()
        },
    })
}

fn contract(v: Option<&Value>) -> d::OutputContract {
    match v {
        None | Some(Value::Null) => d::OutputContract::default(),
        Some(Value::String(s)) => d::OutputContract {
            description: s.clone(),
            schema: None,
        },
        Some(Value::Object(o)) if o.contains_key("description") => d::OutputContract {
            description: o
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            schema: o.get("schema").filter(|s| !s.is_null()).cloned(),
        },
        Some(other) => d::OutputContract {
            description: other.to_string(),
            schema: None,
        },
    }
}

/// Wire session configuration as a domain configuration. `execution_backend`
/// is a backend *name*, not an executor id, and is not mapped.
pub(crate) fn session_config(c: &w::SessionConfig) -> HandlerResult<d::SessionConfig> {
    let provider = c
        .provider
        .as_deref()
        .map(ProviderId::new)
        .transpose()
        .map_err(|e| bad("configuration.provider", &e.message))?;
    let model = c
        .model
        .as_deref()
        .map(ModelId::new)
        .transpose()
        .map_err(|e| bad("configuration.model", &e.message))?;
    let reasoning_effort = c
        .reasoning_effort
        .as_deref()
        .map(|r| {
            serde_json::from_value(Value::String(r.to_owned()))
                .map_err(|_| bad("configuration.reasoning_effort", "unsupported value"))
        })
        .transpose()?;
    let tool_permissions = if c.tool_permissions.is_empty() {
        d::ToolPermissions::default()
    } else {
        serde_json::from_value(Value::Object(c.tool_permissions.clone())).map_err(|_| {
            bad(
                "configuration.tool_permissions",
                "expected {allow: [...], deny: [...]}",
            )
        })?
    };
    let context = if c.context.is_empty() {
        d::ContextSettings::default()
    } else {
        serde_json::from_value(Value::Object(c.context.clone())).map_err(|_| {
            bad(
                "configuration.context",
                "expected {max_context_tokens, compaction}",
            )
        })?
    };
    Ok(d::SessionConfig {
        model,
        provider,
        reasoning_effort,
        agent_profile: c.agent_profile.as_ref().map(agent_to_domain).transpose()?,
        temperature: c.temperature,
        tool_permissions,
        executor: None,
        budgets: d::Budgets {
            max_tokens: c.max_tokens,
            max_cost_micro_usd: c.max_cost_micros,
            max_duration_secs: c.max_duration_secs,
        },
        context,
        // Inherited from the parent through `SessionConfig::overlay_on`.
        config_profile: None,
        agent_definition: None,
    })
}

/// Converts `agent.spawn` parameters.
pub(crate) fn spawn_request(p: &AgentSpawnParams) -> HandlerResult<SpawnChild> {
    if p.branch.is_some() && !p.new_worktree {
        return Err(bad("branch", "a branch requires `new_worktree: true`"));
    }
    if p.new_worktree && p.workspace_id.is_some() {
        return Err(bad(
            "new_worktree",
            "`new_worktree` and `workspace_id` are mutually exclusive",
        ));
    }
    if p.task_description.trim().is_empty() {
        return Err(bad("task_description", "must not be empty"));
    }
    let agent: AgentId = match &p.agent_id {
        Some(a) => agent_to_domain(a)?,
        // The session's own agent configuration.
        None => AgentId::new("default").map_err(|e| bad("agent_id", &e.message))?,
    };
    let mut req = SpawnChild::new(agent, p.task_description.clone());
    req.input_context = context(p.input_context.as_ref())?;
    req.output_contract = contract(p.output_contract.as_ref());
    req.config = session_config(&p.configuration)?;
    req.workspace_id = p
        .workspace_id
        .as_ref()
        .map(|w| dom(w.as_str(), "workspace_id"))
        .transpose()?;
    req.worktree = p.new_worktree.then(|| ChildWorktree {
        branch: p.branch.clone(),
    });
    req.timeout_secs = timeout(p.timeout_secs)?;
    // The child starts working on its task right away.
    req.start_turn_input = Some(p.task_description.clone());
    Ok(req)
}

/// `agent.delegate` without a child: a new child whose turn starts at once.
pub(crate) fn delegate_new_request(p: &AgentDelegateParams) -> HandlerResult<SpawnChild> {
    if p.task_description.trim().is_empty() {
        return Err(bad("task_description", "must not be empty"));
    }
    let agent: AgentId = match &p.agent_id {
        Some(a) => agent_to_domain(a)?,
        None => AgentId::new("default").map_err(|e| bad("agent_id", &e.message))?,
    };
    let mut req = SpawnChild::new(agent, p.task_description.clone());
    req.input_context = context(p.input_context.as_ref())?;
    req.output_contract = contract(p.output_contract.as_ref());
    req.delivery = delivery(p.resume_parent);
    req.timeout_secs = timeout(p.timeout_secs)?;
    req.start_turn_input = Some(p.task_description.clone());
    Ok(req)
}

/// `agent.delegate` to an existing child.
pub(crate) fn delegate_existing_request(p: &AgentDelegateParams) -> HandlerResult<DelegateTask> {
    if p.task_description.trim().is_empty() {
        return Err(bad("task_description", "must not be empty"));
    }
    if p.agent_id.is_some() {
        return Err(bad(
            "agent_id",
            "an existing child keeps its agent profile; omit `agent_id`",
        ));
    }
    Ok(DelegateTask {
        task_description: p.task_description.clone(),
        input_context: context(p.input_context.as_ref())?,
        output_contract: contract(p.output_contract.as_ref()),
        delivery: delivery(p.resume_parent),
        timeout_secs: timeout(p.timeout_secs)?,
    })
}

fn timeout(secs: Option<u64>) -> HandlerResult<Option<u64>> {
    match secs {
        Some(0) => Err(bad("timeout_secs", "must be at least 1")),
        other => Ok(other),
    }
}

fn delivery(resume_parent: bool) -> d::ResultDelivery {
    if resume_parent {
        d::ResultDelivery::WakeParent
    } else {
        d::ResultDelivery::Notify
    }
}

/// Whether a delegation status is selected by a wire filter.
pub(crate) fn status_selected(
    filter: &[w::DelegationStatus],
    s: &craft_domain::state::DelegationStatus,
) -> bool {
    filter.is_empty()
        || enum_to_wire::<_, w::DelegationStatus>(s).is_ok_and(|x| filter.contains(&x))
}

/// Converts a wire delegation status filter (kept for symmetry with other
/// namespaces; the repositories filter in memory).
#[allow(dead_code)]
pub(crate) fn status_filter(
    filter: &[w::DelegationStatus],
) -> HandlerResult<Vec<craft_domain::state::DelegationStatus>> {
    filter.iter().map(|s| enum_to_domain(s, "status")).collect()
}
