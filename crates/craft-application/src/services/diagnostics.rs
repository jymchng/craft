//! [`DiagnosticsService`]: structural health checks and session inspection
//! that need **no attached client** (AC-021, AC-024).
//!
//! [`check`](DiagnosticsService::check) is read-only: it compares what the
//! durable records say with what must hold together and returns actionable
//! [`Finding`]s; it repairs nothing (repair is [`RecoveryService`] or an
//! operator decision). [`inspect_session`](DiagnosticsService::inspect_session)
//! aggregates everything about one session from the repositories alone.
//!
//! # Finding catalogue
//!
//! | `code` | Severity | Meaning |
//! |---|---|---|
//! | `stale_worker` | warning | a worker missed its heartbeat deadline |
//! | `missing_runtime` | error | `running`/`waiting_*` session without a live runtime |
//! | `expired_lease` | error | such a session whose execution lease is missing or expired |
//! | `runtime_stalled` | warning | runtime heartbeat older than the configured timeout |
//! | `session_running_without_turn` | error | session `running` but no turn executes |
//! | `dangling_current_turn` | error | `current_turn_id` names a missing or non-executing turn |
//! | `queued_turn_not_picked_up` | warning | a queued turn waits longer than the timeout |
//! | `outbox_backlog` | warning / error | undelivered outbox rows above the threshold (x10: error) |
//! | `child_without_delegation` | warning | child session with no delegation record |
//! | `delegation_without_child` | error | delegation whose child session is gone |
//! | `delegation_stale` | warning | delegation still active but the child is settled |
//! | `orphaned_process` | warning | live process whose runtime is terminal or gone |
//!
//! [`RecoveryService`]: super::recovery::RecoveryService

use std::sync::Arc;

use chrono::Duration;
use craft_domain::authz::Operation;
use craft_domain::entities::{
    AgentDelegation, ApprovalRequest, ExecutionLease, Runtime, Session, Turn,
};
use craft_domain::events::Event;
use craft_domain::ids::{
    DelegationId, ProcessId, RuntimeId, SessionId, ToolExecutionId, TurnId, WorkerId,
};
use craft_domain::sequence::Sequence;
use craft_domain::state::{SessionStatus, TurnStatus};

use super::context::ServiceContext;
use super::error::ServiceResult;
use super::principal::Principal;
use crate::ports::{
    EventFilter, MAX_PAGE_LIMIT, PageRequest, PortError, SessionFilter, SessionQuery, Versioned,
    is_cursor_expired,
};

/// How serious a [`Finding`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Informational.
    Info,
    /// Degraded; attention advised.
    Warning,
    /// Broken invariant; action required.
    Error,
}

/// What a [`Finding`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Subject {
    /// A session.
    Session(SessionId),
    /// A runtime.
    Runtime(RuntimeId),
    /// A worker.
    Worker(WorkerId),
    /// A turn.
    Turn(TurnId),
    /// A process.
    Process(ProcessId),
    /// A delegation.
    Delegation(DelegationId),
    /// The outbox as a whole.
    Outbox,
}

/// One structural problem, with what to do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Stable snake_case identifier (see the catalogue in the module docs).
    pub code: &'static str,
    /// Severity.
    pub severity: Severity,
    /// What it is about.
    pub subject: Subject,
    /// What is wrong.
    pub message: String,
    /// What to do about it.
    pub suggested_action: String,
}

impl Finding {
    fn new(
        code: &'static str,
        severity: Severity,
        subject: Subject,
        message: impl Into<String>,
        action: impl Into<String>,
    ) -> Self {
        Self {
            code,
            severity,
            subject,
            message: message.into(),
            suggested_action: action.into(),
        }
    }
}

/// Options of [`DiagnosticsService::inspect_session`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InspectOptions {
    /// Include raw tool inputs. Needs the separate `raw_payload.read` grant.
    pub include_raw: bool,
}

/// A child of the inspected session.
#[derive(Debug, Clone, PartialEq)]
pub struct ChildSummary {
    /// The delegation.
    pub delegation: AgentDelegation,
    /// Child session status (`None` if the child is gone).
    pub child_status: Option<SessionStatus>,
}

/// Aggregate view of one session, built from repositories only.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionInspection {
    /// The session with its revision.
    pub session: Versioned<Session>,
    /// The executing turn.
    pub active_turn: Option<Turn>,
    /// The live runtime.
    pub runtime: Option<Runtime>,
    /// The execution lease.
    pub lease: Option<ExecutionLease>,
    /// Whether the lease has expired.
    pub lease_expired: bool,
    /// Children and their status.
    pub children: Vec<ChildSummary>,
    /// Pending approvals.
    pub pending_approvals: Vec<ApprovalRequest>,
    /// The most recent events (oldest first).
    pub recent_events: Vec<Event>,
    /// Last event sequence.
    pub last_sequence: Option<Sequence>,
    /// Connected attachments (informational; never required).
    pub attached_clients: usize,
    /// Raw tool inputs of the current turn; only with `include_raw` and the
    /// raw-payload grant.
    pub raw_tool_inputs: Option<Vec<(ToolExecutionId, serde_json::Value)>>,
}

/// Health checks and inspection.
#[derive(Debug, Clone)]
pub struct DiagnosticsService {
    ctx: Arc<ServiceContext>,
}

impl DiagnosticsService {
    /// New service over `ctx`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self { ctx }
    }

    /// Run every structural check. Operator only. Findings are ordered most
    /// severe first, then by code.
    pub async fn check(&self, principal: &Principal) -> ServiceResult<Vec<Finding>> {
        principal.require_operator("diagnostics.check")?;
        let cmd = self.ctx.command(principal, "diagnostics.check");
        self.ctx
            .traced(&cmd, None, async {
                let ctx = &self.ctx;
                let now = ctx.now();
                let timeout = ctx.limits.diagnostics.heartbeat_timeout;
                let mut out = Vec::new();

                for w in ctx.ports.workers.list_stale(now - timeout).await? {
                    out.push(Finding::new(
                        "stale_worker",
                        Severity::Warning,
                        Subject::Worker(w.id),
                        format!("worker {} missed its heartbeat deadline", w.name),
                        "check the worker process; its leases expire and recovery reassigns the sessions",
                    ));
                }
                let pending = ctx.ports.outbox.pending_count().await?;
                let warn = ctx.limits.diagnostics.outbox_backlog_warn;
                if pending > warn {
                    out.push(Finding::new(
                        "outbox_backlog",
                        if pending > warn.saturating_mul(10) {
                            Severity::Error
                        } else {
                            Severity::Warning
                        },
                        Subject::Outbox,
                        format!("{pending} outbox rows are undelivered (threshold {warn})"),
                        "verify the outbox relay is running; clients still recover from the durable log",
                    ));
                }
                for session in self.all_sessions().await? {
                    self.check_session(&session, timeout, &mut out).await?;
                }
                out.sort_by(|a, b| {
                    b.severity
                        .cmp(&a.severity)
                        .then_with(|| a.code.cmp(b.code))
                });
                Ok(out)
            })
            .await
    }

    async fn all_sessions(&self) -> ServiceResult<Vec<Session>> {
        let mut out = Vec::new();
        let mut page = PageRequest::first(MAX_PAGE_LIMIT);
        loop {
            let res = self
                .ctx
                .ports
                .sessions
                .list(&SessionQuery {
                    filter: SessionFilter {
                        archived: crate::ports::ArchivedFilter::Include,
                        ..SessionFilter::default()
                    },
                    page: page.clone(),
                    ..SessionQuery::default()
                })
                .await?;
            out.extend(res.items.into_iter().map(|v| v.value));
            match res.next_cursor {
                Some(c) => page = PageRequest::after(c, MAX_PAGE_LIMIT),
                None => break,
            }
        }
        Ok(out)
    }

    #[allow(clippy::too_many_lines)]
    async fn check_session(
        &self,
        session: &Session,
        timeout: Duration,
        out: &mut Vec<Finding>,
    ) -> ServiceResult<()> {
        let ctx = &self.ctx;
        let now = ctx.now();
        let id = session.id;
        let subject = Subject::Session(id);
        let executing = ctx.ports.turns.active_turn(&id).await?;
        let runtime = ctx.ports.runtimes.current_for_session(&id).await?;
        let lease = ctx.ports.leases.get(&id).await?;

        let waiting_or_running = matches!(
            session.status,
            SessionStatus::Running
                | SessionStatus::WaitingForApproval
                | SessionStatus::WaitingForInput
        );
        if waiting_or_running {
            match &runtime {
                None => out.push(Finding::new(
                    "missing_runtime",
                    Severity::Error,
                    subject,
                    format!("session is {} but has no live runtime", session.status),
                    "run the recovery pass, or interrupt the session and resume it",
                )),
                Some(rt) => {
                    if lease.is_none_or(|l| l.is_expired(now)) {
                        out.push(Finding::new(
                            "expired_lease",
                            Severity::Error,
                            Subject::Runtime(rt.id),
                            "runtime has no live execution lease",
                            "run the recovery pass; the stale worker is already fenced",
                        ));
                    }
                    if rt.is_heartbeat_overdue(now, timeout) {
                        out.push(Finding::new(
                            "runtime_stalled",
                            Severity::Warning,
                            Subject::Runtime(rt.id),
                            format!("no heartbeat for {}s", rt.heartbeat_age(now).num_seconds()),
                            "check the worker; the supervisor marks the runtime stalled and recovers it",
                        ));
                    }
                }
            }
        }
        if session.status == SessionStatus::Running && executing.is_none() {
            out.push(Finding::new(
                "session_running_without_turn",
                Severity::Error,
                subject,
                "session is running but no turn is executing",
                "interrupt the session; the recovery pass or the supervisor re-queues it",
            ));
        }
        if let Some(tid) = session.current_turn_id {
            let ok = ctx
                .ports
                .turns
                .get(&tid)
                .await
                .is_ok_and(|t| t.value.status.is_executing());
            if !ok {
                out.push(Finding::new(
                    "dangling_current_turn",
                    Severity::Error,
                    Subject::Turn(tid),
                    "session.current_turn_id names a turn that is missing or not executing",
                    "interrupt the session to clear the turn slot",
                ));
            }
        }
        if session.status.is_active() && executing.is_none() {
            let mut page = PageRequest::first(MAX_PAGE_LIMIT);
            loop {
                let turns = ctx.ports.turns.list_by_session(&id, &page).await?;
                for t in &turns.items {
                    if t.value.status == TurnStatus::Queued && now - t.value.created_at > timeout {
                        out.push(Finding::new(
                            "queued_turn_not_picked_up",
                            Severity::Warning,
                            Subject::Turn(t.value.id),
                            format!(
                                "turn queued for {}s without a runtime picking it up",
                                (now - t.value.created_at).num_seconds()
                            ),
                            "check the scheduler and workers; re-enqueue the turn",
                        ));
                    }
                }
                match turns.next_cursor {
                    Some(c) => page = PageRequest::after(c, MAX_PAGE_LIMIT),
                    None => break,
                }
            }
        }
        if session.parent_session_id.is_some()
            && ctx.ports.delegations.find_by_child(&id).await?.is_none()
        {
            out.push(Finding::new(
                "child_without_delegation",
                Severity::Warning,
                subject,
                "child session has no delegation record (interrupted spawn)",
                "cancel the child session, or spawn the delegation again",
            ));
        }
        for d in ctx.ports.delegations.list_by_parent(&id).await? {
            match ctx.ports.sessions.get(&d.child_session_id).await {
                Err(PortError::NotFound { .. }) => out.push(Finding::new(
                    "delegation_without_child",
                    Severity::Error,
                    Subject::Delegation(d.id),
                    "delegation refers to a child session that does not exist",
                    "cancel the delegation",
                )),
                Err(e) => return Err(e.into()),
                Ok(child) => {
                    if d.is_active()
                        && matches!(
                            child.value.status,
                            SessionStatus::Completed
                                | SessionStatus::Failed
                                | SessionStatus::Cancelled
                        )
                    {
                        out.push(Finding::new(
                            "delegation_stale",
                            Severity::Warning,
                            Subject::Delegation(d.id),
                            format!(
                                "delegation is {} but the child is {}",
                                d.status, child.value.status
                            ),
                            "collect the child's result or fail/cancel the delegation",
                        ));
                    }
                }
            }
        }
        for p in ctx.ports.processes.list_active(&id).await? {
            let runtime_dead = match ctx.ports.runtimes.get(&p.runtime_id).await {
                Ok(rt) => rt.status.is_terminal(),
                Err(PortError::NotFound { .. }) => true,
                Err(e) => return Err(e.into()),
            };
            if p.status.is_live() && runtime_dead {
                out.push(Finding::new(
                    "orphaned_process",
                    Severity::Warning,
                    Subject::Process(p.id),
                    "process is live but its runtime is terminated",
                    "verify the OS process is gone; the supervisor's orphan reaper must kill it",
                ));
            }
        }
        Ok(())
    }

    /// Everything known about one session, without any attachment.
    /// Authorizes `session.get`; raw tool inputs additionally need the
    /// `raw_payload.read` grant.
    pub async fn inspect_session(
        &self,
        principal: &Principal,
        session_id: &SessionId,
        options: InspectOptions,
    ) -> ServiceResult<SessionInspection> {
        let cmd = self.ctx.command(principal, "diagnostics.inspect_session");
        self.ctx
            .traced(&cmd, Some(*session_id), async {
                let ctx = &self.ctx;
                let (session, _) = ctx
                    .authorize_session(principal, session_id, Operation::Get)
                    .await?;
                if options.include_raw {
                    principal.require_raw_payload()?;
                }
                let now = ctx.now();
                let active_turn = ctx
                    .ports
                    .turns
                    .active_turn(session_id)
                    .await?
                    .map(|t| t.value);
                let runtime = ctx.ports.runtimes.current_for_session(session_id).await?;
                let lease = ctx.ports.leases.get(session_id).await?;
                let mut children = Vec::new();
                for d in ctx.ports.delegations.list_by_parent(session_id).await? {
                    let child_status = match ctx.ports.sessions.get(&d.child_session_id).await {
                        Ok(c) => Some(c.value.status),
                        Err(PortError::NotFound { .. }) => None,
                        Err(e) => return Err(e.into()),
                    };
                    children.push(ChildSummary {
                        delegation: d,
                        child_status,
                    });
                }
                let pending_approvals = ctx.ports.approvals.list_pending(session_id).await?;
                let last_sequence = ctx.ports.events.last_sequence(session_id).await?;
                let n = ctx.limits.diagnostics.recent_events.max(1);
                let after = last_sequence
                    .map(|h| h.get().saturating_sub(u64::from(n)))
                    .and_then(|v| Sequence::new(v).ok());
                let recent_events = match ctx
                    .ports
                    .events
                    .read_range(session_id, after, None, n, &EventFilter::default())
                    .await
                {
                    Ok(v) => v,
                    Err(e) if is_cursor_expired(&e) => Vec::new(),
                    Err(e) => return Err(e.into()),
                };
                let attached_clients = ctx
                    .ports
                    .attachments
                    .list_by_session(session_id, true)
                    .await?
                    .len();
                let raw_tool_inputs = if options.include_raw {
                    let mut v = Vec::new();
                    if let Some(t) = &active_turn {
                        for te in ctx.ports.tool_executions.list_by_turn(&t.id).await? {
                            v.push((te.id, te.input));
                        }
                    }
                    Some(v)
                } else {
                    None
                };
                Ok(SessionInspection {
                    lease_expired: lease.is_some_and(|l| l.is_expired(now)),
                    session,
                    active_turn,
                    runtime,
                    lease,
                    children,
                    pending_approvals,
                    recent_events,
                    last_sequence,
                    attached_clients,
                    raw_tool_inputs,
                })
            })
            .await
    }
}
