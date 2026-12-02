//! Wire mapping for the `event.*` methods and session snapshots.
//!
//! Runtime, process and delegation mappers here are private copies kept to the
//! fields a snapshot needs; the `runtime.*`, `process.*` and `agent.*`
//! namespaces own the full mappings.

use craft_application::ports::EventFilter as StoreFilter;
use craft_application::services::SessionSnapshotView;
use craft_domain::entities::{AgentDelegation, ProcessRecord};
use craft_domain::events::EventKind;
use craft_domain::state::ProcessStatus;
use craft_protocol::dto::{self as dto, AgentNode, Process, SessionSnapshot as WireSnapshot};
use craft_protocol::events::EventFilter as WireFilter;
use craft_protocol::ids::{AgentId, DelegationId, ProcessId, RuntimeId, SessionId};

use super::common::{HandlerResult, dom, enum_to_wire, wire};
use super::{item, permission, session as session_map, turn};
use crate::error_map::validation_error;

/// A protocol event filter split into the store filter and the exclusions the
/// store cannot evaluate (applied after reading).
#[derive(Debug, Clone, Default)]
pub struct ReadFilter {
    /// Store-side filter (include types, turn).
    pub store: StoreFilter,
    /// Event types to drop after reading.
    pub exclude_types: Vec<String>,
}

/// Converts the wire filter.
///
/// # Errors
///
/// A validation error for malformed type names or ids.
pub fn read_filter(f: Option<&WireFilter>) -> HandlerResult<ReadFilter> {
    let mut out = ReadFilter::default();
    if let Some(f) = f {
        for t in &f.types {
            out.store.types.push(
                EventKind::parse(t).map_err(|e| validation_error("filter.types", &e.message))?,
            );
        }
        if let Some(turn) = &f.turn_id {
            out.store.turn_id = Some(dom(turn.as_str(), "filter.turn_id")?);
        }
        out.exclude_types.clone_from(&f.exclude_types);
    }
    Ok(out)
}

fn process(p: &ProcessRecord) -> HandlerResult<Process> {
    let status = match p.status {
        ProcessStatus::Starting => dto::ProcessStatus::Starting,
        ProcessStatus::Running | ProcessStatus::Stopping => dto::ProcessStatus::Running,
        ProcessStatus::Exited => dto::ProcessStatus::Exited,
        ProcessStatus::Terminated => dto::ProcessStatus::Terminated,
        ProcessStatus::Failed | ProcessStatus::Lost => dto::ProcessStatus::Failed,
    };
    Ok(Process {
        schema_version: dto::default_schema_version(),
        id: wire::<ProcessId>(&p.id)?,
        session_id: wire::<SessionId>(&p.session_id)?,
        runtime_id: Some(wire::<RuntimeId>(&p.runtime_id)?),
        command: p.command.clone(),
        arguments: p.arguments.clone(),
        working_directory: Some(p.working_directory.clone()),
        environment_reference: p.environment_reference.clone(),
        pid: p.pid,
        executor_id: p.executor_id.as_ref().map(wire).transpose()?,
        status,
        exit_code: p.exit_code,
        started_at: p.started_at,
        ended_at: p.ended_at,
    })
}

/// Maps a delegation to its DTO.
pub(crate) fn delegation(d: &AgentDelegation) -> HandlerResult<dto::AgentDelegation> {
    Ok(dto::AgentDelegation {
        schema_version: dto::default_schema_version(),
        id: wire::<DelegationId>(&d.id)?,
        parent_session_id: wire::<SessionId>(&d.parent_session_id)?,
        child_session_id: Some(wire::<SessionId>(&d.child_session_id)?),
        assigned_agent_id: AgentId::new(format!("agt_{}", d.assigned_agent_id)).ok(),
        task_description: d.task_description.clone(),
        input_context: None,
        output_contract: None,
        status: enum_to_wire(&d.status)?,
        created_at: d.created_at,
        completed_at: d.completed_at,
        delivery: None,
        result: None,
    })
}

fn agent_node(d: &AgentDelegation) -> HandlerResult<AgentNode> {
    Ok(AgentNode {
        delegation: delegation(d)?,
        session: None,
        activity: None,
    })
}

/// Maps a snapshot view. `session` and `attachments` are mapped by the caller
/// (they need the session revision and the attachment repository).
///
/// # Errors
///
/// An internal error when a stored value does not fit the wire shape.
pub fn snapshot(
    view: &SessionSnapshotView,
    session: dto::Session,
    attachments: Vec<dto::Attachment>,
    max_turns: Option<u32>,
    max_items: Option<u32>,
) -> HandlerResult<WireSnapshot> {
    let snap = &view.snapshot;
    let mut turns = snap
        .turns
        .iter()
        .map(turn::turn)
        .collect::<HandlerResult<Vec<_>>>()?;
    let mut items = snap
        .items
        .iter()
        .map(item::item)
        .collect::<HandlerResult<Vec<_>>>()?;
    let mut truncated = u32::try_from(items.len()).unwrap_or(u32::MAX)
        >= craft_application::services::snapshot::SNAPSHOT_ITEM_WINDOW;
    if let Some(n) = max_turns {
        let n = n as usize;
        if turns.len() > n {
            turns.drain(..turns.len() - n);
            truncated = true;
        }
    }
    if let Some(n) = max_items {
        let n = n as usize;
        if items.len() > n {
            items.drain(..items.len() - n);
            truncated = true;
        }
    }
    Ok(WireSnapshot {
        schema_version: dto::default_schema_version(),
        session,
        last_event_sequence: snap
            .last_event_sequence
            .map_or(0, craft_domain::sequence::Sequence::get),
        turns,
        items,
        history_truncated: truncated,
        runtime: snap
            .runtime
            .as_ref()
            .map(session_map::runtime)
            .transpose()?,
        pending_approvals: snap
            .pending_approvals
            .iter()
            .map(permission::approval_request)
            .collect::<HandlerResult<_>>()?,
        active_agents: snap
            .active_agents
            .iter()
            .map(agent_node)
            .collect::<HandlerResult<_>>()?,
        active_processes: snap
            .active_processes
            .iter()
            .map(process)
            .collect::<HandlerResult<_>>()?,
        attachments,
        generated_at: snap.taken_at,
    })
}
