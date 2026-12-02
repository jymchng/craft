//! The shared state behind [`MemoryStore`](super::MemoryStore) and the atomic
//! primitives every port implementation is built from.
//!
//! All mutating primitives follow **validate first, then apply**: they return
//! an error before touching anything, so a failed single operation leaves the
//! state unchanged. The unit of work additionally applies a whole batch to a
//! *clone* and swaps it in on success.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use craft_domain::entities::{
    AgentDelegation, ApprovalRequest, Attachment, Checkpoint, Client, Execution, ExecutionLease,
    FencingToken, Item, Organization, PermissionPolicy, ProcessRecord, Project, ProviderInvocation,
    RedactionRecord, ReplayManifest, Runtime, Session, SessionSnapshot, Snapshot, ToolExecution,
    Turn, UsageRecord, User, Worker, Workspace,
};
use craft_domain::errors::ConflictError;
use craft_domain::events::{Event, NewEvent};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{
    ApprovalId, AttachmentId, CheckpointId, ClientId, DelegationId, EventId, ExecutionId, ItemId,
    OrganizationId, PolicyId, ProcessId, ProjectId, ProviderInvocationId, ReplayId, RuntimeId,
    SessionId, SnapshotId, ToolExecutionId, TurnId, UserId, WorkerId, WorkspaceId,
};
use craft_domain::sequence::Sequence;

use crate::ports::{
    AppendOptions, ConfigScope, ExpectedSequence, IdempotencyRecord, IdempotencyScope, PortError,
    PortResult, Revision, cursor_expired, cursor_invalid, not_appendable,
};

/// A record with its revision.
#[derive(Debug, Clone)]
pub(super) struct Rec<T> {
    pub revision: Revision,
    pub value: T,
}

impl<T> Rec<T> {
    pub(super) fn new(value: T) -> Self {
        Self {
            revision: Revision::INITIAL,
            value,
        }
    }
}

/// One session's event log.
#[derive(Debug, Clone, Default)]
pub(super) struct SessionLog {
    /// Retained events, contiguous, starting at `hot[0].sequence`.
    pub hot: Vec<Event>,
    /// Events moved out of hot storage.
    pub archived: Vec<Event>,
    /// Highest sequence ever appended.
    pub head: Option<Sequence>,
    /// Highest archived sequence.
    pub archived_through: Option<Sequence>,
    /// Batches already appended under an idempotency key.
    pub idempotent: HashMap<IdempotencyKey, Vec<Event>>,
}

impl SessionLog {
    /// First sequence still retained (or the one that will come next when
    /// everything is archived).
    pub(super) fn earliest(&self) -> Option<Sequence> {
        self.head?;
        self.hot
            .first()
            .map(|e| e.sequence)
            .or_else(|| self.archived_through.and_then(Sequence::checked_next))
    }

    pub(super) fn index_of(&self, seq: Sequence) -> Option<usize> {
        let first = self.hot.first()?.sequence;
        let idx = usize::try_from(seq.get().checked_sub(first.get())?).ok()?;
        (idx < self.hot.len()).then_some(idx)
    }
}

#[derive(Debug, Clone)]
pub(super) struct OutboxRow {
    pub event: Event,
    pub attempts: u32,
}

/// Result of validating an append.
pub(super) enum AppendPlan {
    /// Nothing to do.
    Empty,
    /// The batch was already appended: return these events.
    Replay(Vec<Event>),
    /// Append starting at `next`.
    Fresh { next: Sequence },
}

#[derive(Debug, Clone, Default)]
pub(super) struct State {
    pub organizations: BTreeMap<OrganizationId, Organization>,
    pub users: BTreeMap<UserId, User>,
    pub projects: BTreeMap<ProjectId, Project>,
    pub workspaces: BTreeMap<WorkspaceId, Workspace>,
    pub sessions: HashMap<SessionId, Rec<Session>>,
    pub turns: HashMap<TurnId, Rec<Turn>>,
    pub items: HashMap<ItemId, Rec<Item>>,
    pub runtimes: HashMap<RuntimeId, Runtime>,
    pub workers: HashMap<WorkerId, Worker>,
    pub leases: HashMap<SessionId, ExecutionLease>,
    pub clients: HashMap<ClientId, Client>,
    pub attachments: HashMap<AttachmentId, Attachment>,
    pub executions: HashMap<ExecutionId, Rec<Execution>>,
    pub provider_invocations: HashMap<ProviderInvocationId, ProviderInvocation>,
    pub tool_executions: HashMap<ToolExecutionId, ToolExecution>,
    pub processes: HashMap<ProcessId, ProcessRecord>,
    pub approvals: HashMap<ApprovalId, Rec<ApprovalRequest>>,
    pub policies: HashMap<PolicyId, PermissionPolicy>,
    pub delegations: HashMap<DelegationId, AgentDelegation>,
    pub checkpoints: HashMap<CheckpointId, Checkpoint>,
    pub snapshots: HashMap<SnapshotId, (Snapshot, SessionSnapshot)>,
    pub replays: HashMap<ReplayId, ReplayManifest>,
    pub spans: HashMap<
        (craft_domain::trace::TraceId, craft_domain::trace::SpanId),
        craft_domain::entities::SpanRecord,
    >,
    pub redactions: Vec<RedactionRecord>,
    pub usage: Vec<UsageRecord>,
    pub usage_invocations: HashSet<ProviderInvocationId>,
    pub config: BTreeMap<(ConfigScope, String), Rec<serde_json::Value>>,
    pub idempotency: HashMap<(IdempotencyScope, IdempotencyKey), IdempotencyRecord>,
    pub logs: HashMap<SessionId, SessionLog>,
    pub event_ids: HashMap<EventId, (SessionId, Sequence)>,
    pub outbox: BTreeMap<u64, OutboxRow>,
    pub next_outbox: u64,
    pub api_tokens: BTreeMap<String, crate::ports::ApiTokenRecord>,
}

pub(super) fn conflict_from(c: ConflictError) -> PortError {
    PortError::from(c)
}

impl State {
    // ---- event log ------------------------------------------------------

    /// Validate the fencing token against the stored lease and runtime.
    pub(super) fn validate_fencing(
        &self,
        token: &FencingToken,
        now: DateTime<Utc>,
    ) -> PortResult<ExecutionLease> {
        let Some(lease) = self.leases.get(&token.session_id) else {
            return Err(PortError::conflict(
                "execution_lease",
                format!("a live lease for {}", token.session_id),
                "no lease",
            ));
        };
        lease.validate(token, now).map_err(conflict_from)?;
        if let Some(runtime) = self.runtimes.get(&token.runtime_id) {
            token
                .generation
                .ensure_current(runtime.generation)
                .map_err(conflict_from)?;
        }
        Ok(*lease)
    }

    pub(super) fn plan_append(
        &self,
        session: &SessionId,
        events: &[NewEvent],
        options: &AppendOptions,
        now: DateTime<Utc>,
    ) -> PortResult<AppendPlan> {
        self.plan_append_checked(session, events, options, now, true)
    }

    /// [`State::plan_append`]; `durable_only = false` skips only the
    /// durability-class rule (contract point 5), to seed logs written before
    /// ADR 0015 in tests.
    fn plan_append_checked(
        &self,
        session: &SessionId,
        events: &[NewEvent],
        options: &AppendOptions,
        now: DateTime<Utc>,
        durable_only: bool,
    ) -> PortResult<AppendPlan> {
        if events.is_empty() {
            return Ok(AppendPlan::Empty);
        }
        let mut seen = HashSet::new();
        for e in events {
            if e.session_id != *session {
                return Err(PortError::Constraint(format!(
                    "event {} belongs to {}, not {session}",
                    e.event_id, e.session_id
                )));
            }
            e.validate().map_err(PortError::from)?;
            if durable_only && let Some(rejected) = not_appendable(e) {
                return Err(rejected);
            }
            if !seen.insert(e.event_id) {
                return Err(PortError::Constraint(format!(
                    "duplicate event id {} in one batch",
                    e.event_id
                )));
            }
        }
        if let Some(token) = &options.fencing {
            if token.session_id != *session {
                return Err(PortError::conflict(
                    "execution_lease",
                    format!("token for {session}"),
                    format!("token for {}", token.session_id),
                ));
            }
            self.validate_fencing(token, now)?;
            for e in events {
                if let Some(rt) = e.runtime_id
                    && rt != token.runtime_id
                {
                    return Err(PortError::conflict(
                        "execution_lease",
                        format!("events of runtime {}", token.runtime_id),
                        format!("event of runtime {rt}"),
                    ));
                }
                if let Some(g) = e.runtime_generation {
                    g.ensure_current(token.generation).map_err(conflict_from)?;
                }
            }
        }
        let log = self.logs.get(session);
        if let (Some(key), Some(log)) = (&options.idempotency_key, log)
            && let Some(done) = log.idempotent.get(key)
        {
            return Ok(AppendPlan::Replay(done.clone()));
        }
        let existing: Vec<Option<(SessionId, Sequence)>> = events
            .iter()
            .map(|e| self.event_ids.get(&e.event_id).copied())
            .collect();
        let known = existing.iter().filter(|e| e.is_some()).count();
        if known == events.len() {
            let mut out = Vec::with_capacity(events.len());
            for (sid, seq) in existing.into_iter().flatten() {
                if sid != *session {
                    return Err(PortError::Constraint(
                        "event id already used in another session".to_owned(),
                    ));
                }
                let log = self.logs.get(&sid).ok_or_else(|| {
                    PortError::Corrupt("event id indexed without a log".to_owned())
                })?;
                let ev = log
                    .index_of(seq)
                    .map(|i| log.hot[i].clone())
                    .or_else(|| log.archived.iter().find(|e| e.sequence == seq).cloned())
                    .ok_or_else(|| PortError::Corrupt("indexed event is missing".to_owned()))?;
                out.push(ev);
            }
            return Ok(AppendPlan::Replay(out));
        }
        if known > 0 {
            return Err(PortError::Constraint(
                "batch partially overlaps already stored events".to_owned(),
            ));
        }
        let head = log.and_then(|l| l.head);
        match options.expected_last_sequence {
            ExpectedSequence::Any => {}
            ExpectedSequence::Empty => {
                if head.is_some() {
                    return Err(PortError::conflict(
                        "event_log",
                        "empty log",
                        format!("head {}", head.map_or(0, Sequence::get)),
                    ));
                }
            }
            ExpectedSequence::Exactly(want) => {
                if head != Some(want) {
                    return Err(PortError::conflict(
                        "event_log",
                        format!("head {want}"),
                        head.map_or_else(|| "empty log".to_owned(), |h| format!("head {h}")),
                    ));
                }
            }
        }
        let next = head.map_or(Some(Sequence::FIRST), Sequence::checked_next);
        let next = next.ok_or_else(|| PortError::Constraint("sequence overflow".to_owned()))?;
        Ok(AppendPlan::Fresh { next })
    }

    /// Apply a validated plan. Infallible by construction.
    pub(super) fn apply_append(
        &mut self,
        session: &SessionId,
        events: Vec<NewEvent>,
        options: &AppendOptions,
        plan: AppendPlan,
        now: DateTime<Utc>,
    ) -> Vec<Event> {
        let next = match plan {
            AppendPlan::Empty => return Vec::new(),
            AppendPlan::Replay(done) => return done,
            AppendPlan::Fresh { next } => next,
        };
        let mut persisted = Vec::with_capacity(events.len());
        let mut seq = next;
        let log = self.logs.entry(*session).or_default();
        for (i, new) in events.into_iter().enumerate() {
            if i > 0 {
                seq = seq.next();
            }
            let ev = Event::persisted(new, seq, now);
            log.hot.push(ev.clone());
            persisted.push(ev);
        }
        log.head = persisted.last().map(|e| e.sequence);
        if let Some(key) = &options.idempotency_key {
            log.idempotent.insert(key.clone(), persisted.clone());
        }
        let head = log.head;
        for ev in &persisted {
            self.event_ids
                .insert(ev.event_id(), (*session, ev.sequence));
            let id = self.next_outbox;
            self.next_outbox = self.next_outbox.saturating_add(1);
            self.outbox.insert(
                id,
                OutboxRow {
                    event: ev.clone(),
                    attempts: 0,
                },
            );
        }
        if let Some(rec) = self.sessions.get_mut(session) {
            rec.value.last_event_sequence = head;
        }
        persisted
    }

    /// Plan + apply in one step for callers that have nothing else to
    /// validate.
    pub(super) fn append(
        &mut self,
        session: &SessionId,
        events: Vec<NewEvent>,
        options: &AppendOptions,
        now: DateTime<Utc>,
    ) -> PortResult<Vec<Event>> {
        let plan = self.plan_append(session, &events, options, now)?;
        Ok(self.apply_append(session, events, options, plan, now))
    }

    /// [`State::append`] without the durability-class rule: what a version
    /// before ADR 0015 wrote (test seeding only).
    pub(super) fn append_historical(
        &mut self,
        session: &SessionId,
        events: Vec<NewEvent>,
        now: DateTime<Utc>,
    ) -> PortResult<Vec<Event>> {
        let options = AppendOptions::default();
        let plan = self.plan_append_checked(session, &events, &options, now, false)?;
        Ok(self.apply_append(session, events, &options, plan, now))
    }

    /// Reject reads of history that is gone or not there yet.
    pub(super) fn check_cursor(
        &self,
        session: &SessionId,
        after: Option<Sequence>,
    ) -> PortResult<()> {
        let log = self.logs.get(session);
        let head = log.and_then(|l| l.head);
        if let Some(a) = after
            && head.is_none_or(|h| a > h)
        {
            return Err(cursor_invalid(a, head));
        }
        if let Some(earliest) = log.and_then(SessionLog::earliest) {
            let needed = after.map_or(Sequence::FIRST, Sequence::next);
            if needed < earliest {
                return Err(cursor_expired(after, earliest));
            }
        }
        Ok(())
    }

    // ---- sessions -------------------------------------------------------

    pub(super) fn session(&self, id: &SessionId) -> PortResult<&Rec<Session>> {
        self.sessions
            .get(id)
            .ok_or_else(|| PortError::not_found("session", id))
    }

    /// Remove a session and everything that hangs off it, except its event
    /// log (history is removed by the retention workflow, not by delete).
    pub(super) fn cascade_delete_session(&mut self, id: &SessionId) {
        self.sessions.remove(id);
        self.turns.retain(|_, t| t.value.session_id != *id);
        self.items.retain(|_, i| i.value.session_id != *id);
        self.tool_executions.retain(|_, t| t.session_id != *id);
        self.executions.retain(|_, e| e.value.session_id != *id);
        self.approvals.retain(|_, a| a.value.session_id != *id);
        self.provider_invocations.retain(|_, p| p.session_id != *id);
        self.processes.retain(|_, p| p.session_id != *id);
        self.attachments.retain(|_, a| a.session_id != *id);
        self.leases.remove(id);
    }
}
