//! Durable event mapping: a committed domain [`Event`] to the documented wire
//! [`EventEnvelope`] with a **wire payload**.
//!
//! No domain payload struct ever reaches a client. [`envelopes`] is the only
//! way an event leaves the server (live `event.notify`, replay, `event.list`,
//! `event.replay`, SSE, `agent.inspect` / `runtime.inspect` recent events) and
//! it maps every event type of the domain catalog to the payload type that
//! `docs/api/events.md` documents (`craft_protocol::events::*Payload`).
//!
//! # State-carrying payloads need the resource
//!
//! The documented payloads carry the **resource** ("the turn after the
//! change": `TurnEventPayload { turn }`, `ItemEventPayload { item }`, ...).
//! Domain events are thin facts (`turn.started {}`), so the mapper loads the
//! resources a batch refers to. The rules:
//!
//! * **Batched, deduplicated reads.** [`envelopes`] takes a batch (one
//!   `event.notify`, one replay page). Each distinct resource the batch names
//!   is read **once**, by primary key, whatever the number of events about it.
//!   Events whose payload is self-contained (status changes, worker leases,
//!   provider progress, ...) cause no read.
//! * **Current state.** The DTO is the resource as stored when the batch is
//!   mapped: during live delivery the state after the change (or a later one
//!   if more was committed since), during replay the current state.
//!   `event_type` says what happened; consumers apply the DTO as an
//!   idempotent upsert.
//! * **Missing records do not lose events.** When the record no longer exists
//!   (retention, a deleted session) the DTO is rebuilt from the event's own
//!   fields; what the event does not carry takes a neutral value (empty text,
//!   `0`, the event's time, the status the event type implies). See
//!   [`resources`].
//!
//! # Identifiers
//!
//! Identifiers are converted like everywhere else in [`crate::mapping`]:
//! checkpoints `ckp_` to `chk_`, tool invocations `tex_` to `tli_`, transcript
//! entries `itm_` to `msg_`, agent names to `agt_`; the others keep their
//! prefix.
//!
//! # Unknown event types
//!
//! An event whose type this build does not know keeps its type string and its
//! payload unchanged (forward compatibility: it was written by a newer
//! component and is opaque here). It is never dropped.
//!
//! # Failures
//!
//! Mapping is total over well-formed data. An identifier that cannot be
//! represented on the wire, or an event that names no resource where one is
//! required, is an internal error **for that event**: request handlers fail
//! the request, the subscription bridge logs and skips the event (coverage
//! still advances). A domain payload is never sent instead.

mod legacy;
mod resources;

use std::collections::{HashMap, HashSet};

use craft_application::services::Ports;
use craft_domain::entities as d;
use craft_domain::events::{Event, EventPayload as P};
use craft_domain::ids as did;
use craft_protocol::dto as w;
use craft_protocol::events::EventEnvelope;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::common::{HandlerError, HandlerResult, reshape};
use crate::error_map::internal_error;

pub(crate) fn to_value<T: Serialize>(v: &T) -> HandlerResult<Value> {
    serde_json::to_value(v).map_err(|e| HandlerError::Rpc(internal_error(&e.to_string(), None)))
}

/// Builds a wire type from JSON assembled out of event fields (the path taken
/// when a record is missing). Validates identifiers and enum values.
pub(crate) fn from_json<T: DeserializeOwned>(v: Value) -> HandlerResult<T> {
    serde_json::from_value(v).map_err(|e| {
        HandlerError::Rpc(internal_error(
            &format!("event payload not representable on the wire: {e}"),
            None,
        ))
    })
}

pub(crate) fn unmappable(what: &str) -> HandlerError {
    HandlerError::Rpc(internal_error(what, None))
}

/// The records a batch of events refers to, loaded once per batch.
#[derive(Default)]
pub(crate) struct Loaded {
    /// The session of the batch, already as its DTO.
    pub session: Option<w::Session>,
    pub turns: HashMap<did::TurnId, d::Turn>,
    pub items: HashMap<did::ItemId, d::Item>,
    pub runtimes: HashMap<did::RuntimeId, d::Runtime>,
    pub approvals: HashMap<did::ApprovalId, d::ApprovalRequest>,
    pub delegations: HashMap<did::DelegationId, d::AgentDelegation>,
    pub delegations_by_child: HashMap<did::SessionId, d::AgentDelegation>,
    pub processes: HashMap<did::ProcessId, d::ProcessRecord>,
    pub executions: HashMap<did::ExecutionId, d::Execution>,
    pub invocations: HashMap<did::ProviderInvocationId, d::ProviderInvocation>,
    pub tools: HashMap<did::ToolExecutionId, d::ToolExecution>,
    pub checkpoints: HashMap<did::CheckpointId, d::Checkpoint>,
    pub attachments: HashMap<did::AttachmentId, d::Attachment>,
    /// Replay manifests named by `replay.*` events.
    pub replays: HashMap<did::ReplayId, d::ReplayManifest>,
    /// Byte offsets of sequenced stream chunks (logs written before ADR 0015),
    /// by event sequence.
    pub offsets: HashMap<u64, u64>,
}

/// What a batch needs, collected before any read.
#[derive(Default)]
struct Needs {
    session: Option<did::SessionId>,
    turns: HashSet<did::TurnId>,
    items: HashSet<did::ItemId>,
    runtimes: HashSet<did::RuntimeId>,
    approvals: HashSet<did::ApprovalId>,
    delegations: HashSet<did::DelegationId>,
    children: HashSet<did::SessionId>,
    processes: HashSet<did::ProcessId>,
    executions: HashSet<did::ExecutionId>,
    invocations: HashSet<did::ProviderInvocationId>,
    tools: HashSet<did::ToolExecutionId>,
    checkpoints: HashSet<did::CheckpointId>,
    attachments: HashSet<did::AttachmentId>,
    replays: HashSet<did::ReplayId>,
    legacy_stream: bool,
}

impl Needs {
    /// The exhaustive list of which record each event type needs. A new
    /// `EventPayload` variant does not compile until it is listed here.
    fn note(&mut self, ev: &Event) {
        let env = &ev.envelope;
        match &env.payload {
            P::SessionCreated(_)
            | P::SessionUpdated(_)
            | P::SessionArchived(_)
            | P::SessionDeleted(_)
            | P::SessionForked(_) => self.session = Some(env.session_id),
            P::SessionAttached(p) => {
                self.attachments.insert(p.attachment_id);
            }
            P::SessionDetached(p) => {
                self.attachments.insert(p.attachment_id);
            }
            P::TurnCreated(_)
            | P::TurnQueued(_)
            | P::TurnStarted(_)
            | P::TurnCompleted(_)
            | P::TurnFailed(_)
            | P::TurnInterrupted(_)
            | P::TurnCancelled(_) => {
                self.turns.extend(env.turn_id);
            }
            P::ItemCreated(p) => {
                self.items.insert(p.item_id);
            }
            P::ItemStarted(p) => {
                self.items.insert(p.item_id);
            }
            P::ItemUpdated(p) => {
                self.items.insert(p.item_id);
            }
            P::ItemCompleted(p) => {
                self.items.insert(p.item_id);
            }
            P::ItemFailed(p) => {
                self.items.insert(p.item_id);
            }
            P::ItemCancelled(p) => {
                self.items.insert(p.item_id);
            }
            P::MessageCreated(p) => {
                self.items.insert(p.message_id);
            }
            P::MessageUpdated(p) => {
                self.items.insert(p.message_id);
            }
            P::MessageFinalized(p) => {
                self.items.insert(p.message_id);
            }
            P::MessageRedacted(p) => {
                self.items.insert(p.message_id);
            }
            P::RuntimeCreated(_)
            | P::RuntimeStarted(_)
            | P::RuntimeHeartbeat(_)
            | P::RuntimeStalled(_)
            | P::RuntimeRecovering(_)
            | P::RuntimeRestarted(_)
            | P::RuntimeTerminated(_)
            | P::RuntimeFailed(_) => {
                self.runtimes.extend(env.runtime_id);
            }
            P::ToolExecutionStarted(_) => {}
            P::ToolExecutionCompleted(p) => {
                self.tools.insert(p.tool_execution_id);
            }
            P::ToolExecutionFailed(p) => {
                self.tools.insert(p.tool_execution_id);
            }
            P::ToolExecutionCancelled(p) => {
                self.tools.insert(p.tool_execution_id);
            }
            P::PermissionRequested(p) => {
                self.approvals.insert(p.approval_id);
            }
            P::PermissionApproved(p) | P::PermissionRejected(p) => {
                self.approvals.insert(p.approval_id);
            }
            P::PermissionExpired(p) => {
                self.approvals.insert(p.approval_id);
            }
            P::PermissionEvaluated(p) => {
                self.tools.extend(p.tool_execution_id);
            }
            P::AgentSpawned(p) => {
                self.children.extend(p.child_session_id);
            }
            P::AgentDelegated(p) => {
                self.delegations.insert(p.delegation_id);
            }
            P::AgentStarted(p) => {
                self.delegations.extend(p.delegation_id);
            }
            P::AgentProgress(p) => {
                self.delegations.insert(p.delegation_id);
            }
            P::AgentCompleted(p) => {
                self.delegations.insert(p.delegation_id);
            }
            P::AgentFailed(p) => {
                self.delegations.insert(p.delegation_id);
            }
            P::ProcessStarted(p) => {
                self.processes.insert(p.process_id);
            }
            P::ProcessExited(p) => {
                self.processes.insert(p.process_id);
            }
            P::ProcessTerminated(p) => {
                self.processes.insert(p.process_id);
            }
            P::ProcessFailed(p) => {
                self.processes.insert(p.process_id);
            }
            P::ExecutionCreated(p) => {
                self.executions.insert(p.execution_id);
            }
            P::ExecutionStarted(p) | P::ExecutionCompleted(p) => {
                self.executions.insert(p.execution_id);
            }
            P::ExecutionFailed(p) => {
                self.executions.insert(p.execution_id);
            }
            P::ExecutionInterrupted(p) => {
                self.executions.insert(p.execution_id);
            }
            P::ExecutionRetried(p) => {
                self.executions.insert(p.execution_id);
            }
            P::ExecutionRecovered(p) => {
                self.executions.insert(p.execution_id);
            }
            P::ExecutionBranched(p) => {
                self.executions.insert(p.execution_id);
            }
            P::ProviderInvocationStarted(p) => {
                self.invocations.insert(p.invocation_id);
            }
            P::ProviderInvocationCompleted(p) => {
                self.invocations.insert(p.invocation_id);
            }
            P::ProviderInvocationFailed(p) => {
                self.invocations.insert(p.invocation_id);
            }
            P::ProviderInvocationCancelled(p) => {
                self.invocations.insert(p.invocation_id);
            }
            P::ProviderRequestPrepared(p) => {
                self.invocations.insert(p.invocation_id);
            }
            P::ProviderRequestSent(p) => {
                self.invocations.insert(p.invocation_id);
            }
            P::ProviderFirstToken(p) => {
                self.invocations.insert(p.invocation_id);
            }
            P::CheckpointCreated(p) => {
                self.checkpoints.insert(p.checkpoint_id);
            }
            P::CheckpointRestored(p) => {
                self.checkpoints.insert(p.checkpoint_id);
            }
            P::ItemDelta(_) | P::ToolExecutionOutput(_) | P::ProcessOutput(_) => {
                self.legacy_stream = true;
            }
            // Self-contained payloads: nothing to load.
            P::SessionStatusChanged(_)
            | P::SessionExecutionModeChanged(_)
            | P::SessionPermissionModeChanged(_)
            | P::ProviderRetryScheduled(_)
            | P::WorkerAssigned(_)
            | P::WorkerLeaseAcquired(_)
            | P::WorkerLeaseRenewed(_)
            | P::WorkerLeaseExpired(_)
            | P::WorkerLost(_)
            | P::WorkerRecovered(_)
            | P::SessionRewound(_)
            | P::FilesRestored(_)
            | P::SnapshotPruned(_)
            // Background work (WP5): built from the event alone (see
            // `resources`; the server has no background-task port yet).
            | P::ProcessBackgrounded(_)
            | P::MonitorStarted(_)
            | P::MonitorOutput(_)
            | P::MonitorEnded(_)
            | P::MessageSent(_)
            | P::MessageDelivered(_)
            | P::MessageIdleWatchSubscribed(_)
            | P::MessageIdleWatchFired(_)
            | P::MemorySaved(_)
            | P::MemoryUpdated(_)
            | P::MemoryDeleted(_)
            | P::MemoryRestored(_)
            | P::MemoryLinked(_)
            | P::MemoryRecalled(_)
            | P::MemoryClaimFailed(_)
            | P::Unknown(_) => {}
            P::ReplayCreated(p) => {
                self.replays.insert(p.replay_id);
            }
            P::ReplayStarted(p) => {
                self.replays.insert(p.replay_id);
            }
            P::ReplayCompleted(p) => {
                self.replays.insert(p.replay_id);
            }
            P::ReplayFailed(p) => {
                self.replays.insert(p.replay_id);
            }
            P::ReplayDiverged(_) => {}
        }
    }
}

/// Reads every record in `ids` once. A record that cannot be read (missing or
/// a store failure) is simply absent: the payload falls back to the event's
/// own fields.
macro_rules! load_each {
    ($ids:expr, $into:expr, |$id:ident| $get:expr) => {
        for $id in $ids {
            match $get {
                Ok(row) => {
                    $into.insert($id, row);
                }
                Err(e) => {
                    tracing::debug!(
                        component = "server",
                        error = %e,
                        "event mapping: record not available, using the event's own fields"
                    );
                }
            }
        }
    };
}

async fn load(ports: &Ports, events: &[&Event]) -> Loaded {
    let mut needs = Needs::default();
    for ev in events {
        needs.note(ev);
    }
    let mut out = Loaded::default();
    if let Some(id) = needs.session
        && let Ok(stored) = ports.sessions.get(&id).await
    {
        let attached = ports
            .attachments
            .list_by_session(&id, true)
            .await
            .map_or(0, |l| u32::try_from(l.len()).unwrap_or(u32::MAX));
        out.session = super::session::session(&stored, attached).ok();
    }
    load_each!(needs.turns, out.turns, |id| ports
        .turns
        .get(&id)
        .await
        .map(|v| v.value));
    load_each!(needs.items, out.items, |id| ports
        .items
        .get(&id)
        .await
        .map(|v| v.value));
    load_each!(needs.runtimes, out.runtimes, |id| ports
        .runtimes
        .get(&id)
        .await);
    load_each!(needs.approvals, out.approvals, |id| ports
        .approvals
        .get(&id)
        .await);
    load_each!(needs.delegations, out.delegations, |id| ports
        .delegations
        .get(&id)
        .await);
    for child in needs.children {
        if let Ok(Some(found)) = ports.delegations.find_by_child(&child).await {
            out.delegations_by_child.insert(child, found);
        }
    }
    load_each!(needs.processes, out.processes, |id| ports
        .processes
        .get(&id)
        .await);
    load_each!(needs.executions, out.executions, |id| ports
        .executions
        .get(&id)
        .await
        .map(|v| v.value));
    load_each!(needs.invocations, out.invocations, |id| ports
        .provider_invocations
        .get(&id)
        .await);
    load_each!(needs.tools, out.tools, |id| ports
        .tool_executions
        .get(&id)
        .await);
    load_each!(needs.checkpoints, out.checkpoints, |id| ports
        .checkpoints
        .get(&id)
        .await);
    load_each!(needs.attachments, out.attachments, |id| ports
        .attachments
        .get(&id)
        .await);
    load_each!(needs.replays, out.replays, |id| ports
        .replays
        .get(&id)
        .await);
    if needs.legacy_stream {
        out.offsets = legacy::offsets(ports, events).await;
    }
    out
}

/// Maps one event with the records already loaded.
fn envelope(ev: &Event, loaded: &Loaded) -> HandlerResult<EventEnvelope> {
    let payload = resources::payload(ev, loaded)?;
    let mut env: EventEnvelope = reshape(ev)?;
    env.payload = payload;
    Ok(env)
}

/// Maps a batch of committed events (of one session) to their wire
/// envelopes, in order, one result per event. See the
/// [module documentation](self) for the reads this performs and what an `Err`
/// means.
pub async fn envelopes<'a>(
    ports: &Ports,
    events: impl IntoIterator<Item = &'a Event>,
) -> Vec<HandlerResult<EventEnvelope>> {
    let events: Vec<&Event> = events.into_iter().collect();
    if events.is_empty() {
        return Vec::new();
    }
    let loaded = load(ports, &events).await;
    events.iter().map(|ev| envelope(ev, &loaded)).collect()
}

/// [`envelopes`] for request handlers: the first unmappable event fails the
/// request.
///
/// # Errors
///
/// The internal error of the first event that cannot be represented.
pub async fn envelopes_strict<'a>(
    ports: &Ports,
    events: impl IntoIterator<Item = &'a Event>,
) -> HandlerResult<Vec<EventEnvelope>> {
    envelopes(ports, events).await.into_iter().collect()
}
