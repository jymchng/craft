//! [`RecoveryService`]: the startup recovery pass (PRD 01 §7.4, AC-008).
//!
//! After a daemon restart (or on demand) [`RecoveryService::recover`] looks at
//! every *active* session, decides from durable state alone whether its
//! execution machinery is still alive, and moves what is not into an honest,
//! resumable state. It performs **no execution**: it never re-runs a tool,
//! process or provider call; it only records, classifies and marks.
//!
//! | Observation | Action |
//! |---|---|
//! | `queued`, or runtime `starting`/`running` with a live lease | healthy, untouched |
//! | session already `recovering`, or its runtime already `recovering` | handled by an earlier pass, untouched |
//! | runtime `running`/`stalled` with expired or missing lease, or no runtime while `running`/`waiting_*` | runtime -> `recovering` (+ `runtime.recovering`), session `running`/`waiting_for_input` -> `recovering`; `waiting_for_approval` **stays** (its approvals stay pending) |
//! | in-flight operations (`running` tools, live processes, open provider calls) | classified with [`classify_incomplete`]; `safely_retryable` / `reconstructable` are only recorded |
//! | any `requires_intervention` / `cannot_resume` | tool -> `failed` (`recovery.requires_intervention`), process -> `lost`, executing turn and execution -> `interrupted`, session -> `interrupted` ("needs intervention") with a status event |
//! | resolved approvals missing their `permission.*` event | follow-up completed ([`ApprovalService::reconcile`](super::approval::ApprovalService::reconcile)) |
//!
//! Generation fencing: the stale worker is already fenced by its expired lease
//! and by `Recovering` rejecting worker writes; the generation itself is bumped
//! by the supervisor when it restarts the runtime on a new worker
//! ([`RuntimeRepo::bump_generation`](crate::ports::RuntimeRepo::bump_generation)),
//! which needs a worker this service does not have.
//!
//! The pass is **idempotent**: a second run finds `recovering` / `interrupted`
//! sessions and changes nothing (empty report, no events). Run it again after
//! the lease TTL if leases of the dead incarnation had not expired yet.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use craft_domain::entities::{
    ErrorInfo, Execution, ExecutionLease, IncompleteOperation, OperationKind, OperationRef,
    ProcessRecord, RecoveryClass, SideEffectClass, ToolExecution,
};
use craft_domain::events::payloads::{
    ExecutionInterruptedPayload, ExecutionRecoveredPayload, ReasonPayload, RuntimeRecoveringPayload,
};
use craft_domain::events::{EventPayload, NewEvent};
use craft_domain::ids::{RuntimeId, SessionId};
use craft_domain::state::{
    ExecutionStatus, ProcessStatus, RuntimeStatus, SessionStatus, ToolExecutionStatus,
};

use super::approval::reconcile_session;
use super::context::{CommandCtx, ServiceContext};
use super::error::ServiceResult;
use super::principal::Principal;
use super::transitions::move_session;
use crate::ports::{
    AppendOptions, MAX_PAGE_LIMIT, PageRequest, Precondition, SessionFilter, SessionQuery,
    WriteBatch,
};

/// Error code recorded on work that needs a human decision after recovery.
pub const REQUIRES_INTERVENTION_CODE: &str = "recovery.requires_intervention";

/// Structured result of [`RecoveryService::recover`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RecoveryReport {
    /// Active sessions looked at.
    pub sessions_examined: usize,
    /// Sessions now `recovering` (waiting for a supervisor restart).
    pub sessions_recovering: Vec<SessionId>,
    /// Sessions moved to `interrupted` because an operation needs
    /// intervention.
    pub sessions_interrupted: Vec<SessionId>,
    /// Waiting sessions whose pending approvals were left pending.
    pub approvals_kept_pending: usize,
    /// Runtimes moved to `recovering`.
    pub runtimes_recovering: Vec<RuntimeId>,
    /// Resolved approvals whose missing event was written.
    pub approvals_reconciled: u32,
    /// In-flight operations of recovered sessions, with their class.
    pub incomplete_operations: Vec<IncompleteOperation>,
    /// Sessions that could not be processed (retry the pass).
    pub failures: Vec<(SessionId, String)>,
}

impl RecoveryReport {
    /// Operations that must not be retried automatically.
    #[must_use]
    pub fn requiring_intervention(&self) -> Vec<&IncompleteOperation> {
        self.incomplete_operations
            .iter()
            .filter(|o| {
                matches!(
                    o.recovery_class,
                    RecoveryClass::RequiresIntervention | RecoveryClass::CannotResume
                )
            })
            .collect()
    }

    /// Whether the pass changed nothing.
    #[must_use]
    pub fn is_noop(&self) -> bool {
        self.sessions_recovering.is_empty()
            && self.sessions_interrupted.is_empty()
            && self.runtimes_recovering.is_empty()
            && self.approvals_reconciled == 0
            && self.failures.is_empty()
    }
}

/// Startup recovery.
#[derive(Debug, Clone)]
pub struct RecoveryService {
    ctx: Arc<ServiceContext>,
}

/// What was decided for one session (merged into the report afterwards).
#[derive(Debug, Default)]
struct SessionOutcome {
    recovering: bool,
    interrupted: bool,
    kept_pending: bool,
    runtime: Option<RuntimeId>,
    incomplete: Vec<IncompleteOperation>,
}

impl RecoveryService {
    /// New service over `ctx`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self { ctx }
    }

    /// Run the pass. Operator only.
    pub async fn recover(&self, principal: &Principal) -> ServiceResult<RecoveryReport> {
        principal.require_operator("recovery.recover")?;
        let cmd = self.ctx.command(principal, "recovery.recover");
        self.ctx
            .traced(&cmd, None, async {
                let mut report = RecoveryReport::default();
                let now = self.ctx.now();
                let expired: Vec<ExecutionLease> = self.ctx.ports.leases.list_expired(now).await?;
                tracing::info!(
                    component = "application",
                    operation = "recovery.recover",
                    expired_leases = expired.len(),
                    "recovery pass started"
                );
                for session in self.active_sessions().await? {
                    report.sessions_examined += 1;
                    match reconcile_session(&self.ctx, &cmd, &session).await {
                        Ok(n) => report.approvals_reconciled += n,
                        Err(e) => report.failures.push((session, e.to_string())),
                    }
                    match self
                        .ctx
                        .retry_races(|| self.recover_session(&cmd, &session))
                        .await
                    {
                        Ok(o) => {
                            if o.recovering {
                                report.sessions_recovering.push(session);
                            }
                            if o.interrupted {
                                report.sessions_interrupted.push(session);
                            }
                            if o.kept_pending {
                                report.approvals_kept_pending += 1;
                            }
                            report.runtimes_recovering.extend(o.runtime);
                            report.incomplete_operations.extend(o.incomplete);
                        }
                        Err(e) => {
                            tracing::warn!(
                                component = "application",
                                operation = "recovery.recover",
                                session_id = %session,
                                error = %e,
                                "session recovery failed"
                            );
                            report.failures.push((session, e.to_string()));
                        }
                    }
                }
                Ok(report)
            })
            .await
    }

    async fn active_sessions(&self) -> ServiceResult<Vec<SessionId>> {
        let mut out = Vec::new();
        let mut page = PageRequest::first(MAX_PAGE_LIMIT);
        loop {
            let q = SessionQuery {
                filter: SessionFilter {
                    statuses: vec![
                        SessionStatus::Queued,
                        SessionStatus::Running,
                        SessionStatus::WaitingForApproval,
                        SessionStatus::WaitingForInput,
                        SessionStatus::Recovering,
                    ],
                    ..SessionFilter::default()
                },
                page: page.clone(),
                ..SessionQuery::default()
            };
            let res = self.ctx.ports.sessions.list(&q).await?;
            out.extend(res.items.iter().map(|s| s.value.id));
            match res.next_cursor {
                Some(c) => page = PageRequest::after(c, MAX_PAGE_LIMIT),
                None => break,
            }
        }
        Ok(out)
    }

    #[allow(clippy::too_many_lines)]
    async fn recover_session(
        &self,
        cmd: &CommandCtx,
        id: &SessionId,
    ) -> ServiceResult<SessionOutcome> {
        let ctx = &self.ctx;
        let now = ctx.now();
        let mut outcome = SessionOutcome::default();
        let session = ctx.ports.sessions.get(id).await?;
        let status = session.value.status;
        if matches!(status, SessionStatus::Queued | SessionStatus::Recovering) {
            return Ok(outcome);
        }
        let runtime = ctx.ports.runtimes.current_for_session(id).await?;
        let lease = ctx.ports.leases.get(id).await?;
        let lease_live = lease.is_some_and(|l| !l.is_expired(now));
        if let Some(rt) = &runtime {
            if rt.status == RuntimeStatus::Recovering {
                return Ok(outcome);
            }
            if matches!(rt.status, RuntimeStatus::Starting | RuntimeStatus::Running) && lease_live {
                return Ok(outcome);
            }
        }
        let pending = ctx.ports.approvals.list_pending(id).await?;

        // ---- classify what was in flight (read only) ----------------------
        let (ops, running_tools, live_processes) = self.classify(id, now).await?;
        let needs_intervention = ops.iter().any(|o| {
            matches!(
                o.recovery_class,
                RecoveryClass::RequiresIntervention | RecoveryClass::CannotResume
            )
        });
        outcome.incomplete = ops;

        // ---- processes: not in the batch port, idempotent, done first -----
        if needs_intervention {
            for p in &live_processes {
                self.mark_process(p, now).await?;
            }
        }

        let mut batch = WriteBatch::new();
        let mut events: Vec<NewEvent> = Vec::new();
        let mut s = session.value.clone();
        let reason = if runtime.is_some() {
            "runtime lease expired"
        } else {
            "no runtime for an active session"
        };

        // ---- runtime ------------------------------------------------------
        let mut checkpoint = None;
        if let Some(rt) = &runtime {
            checkpoint = rt.checkpoint_id;
            if matches!(rt.status, RuntimeStatus::Running | RuntimeStatus::Stalled) {
                let mut next = rt.clone();
                next.begin_recovery()?;
                batch = batch.runtime(next, Some(rt.generation));
                events.push(
                    ctx.event(
                        cmd,
                        *id,
                        EventPayload::RuntimeRecovering(RuntimeRecoveringPayload {
                            reason: reason.to_owned(),
                        }),
                    )?
                    .with_runtime(rt.id, rt.generation),
                );
                outcome.runtime = Some(rt.id);
            }
        }

        // ---- executing turn and executions ----------------------------------
        let executing = ctx.ports.turns.active_turn(id).await?;
        let active_executions = ctx.ports.executions.list_active(id).await?;
        let intervention_count = u32::try_from(outcome.requiring_count()).unwrap_or(u32::MAX);
        if needs_intervention {
            for t in &running_tools {
                let mut tool = t.clone();
                tool.fail(
                    ErrorInfo::new(
                        REQUIRES_INTERVENTION_CODE,
                        "the runtime was lost while this tool ran; its effect is unknown",
                    ),
                    now,
                )?;
                batch = batch.tool_execution(tool);
            }
            if let Some(t) = &executing {
                let mut turn = t.value.clone();
                turn.interrupt(now)?;
                s.end_turn(turn.id, now);
                events.push(
                    ctx.event(
                        cmd,
                        *id,
                        EventPayload::TurnInterrupted(ReasonPayload {
                            reason: Some("recovery: needs intervention".to_owned()),
                        }),
                    )?
                    .with_turn(turn.id),
                );
                batch = batch.turn(turn, Precondition::Revision(t.revision));
            }
            for e in &active_executions {
                if e.value.status == ExecutionStatus::Running {
                    let mut ex: Execution = e.value.clone();
                    ex.interrupt(now)?;
                    events.push(ctx.event(
                        cmd,
                        *id,
                        EventPayload::ExecutionInterrupted(ExecutionInterruptedPayload {
                            execution_id: ex.id,
                            reason: Some("daemon_restart".to_owned()),
                        }),
                    )?);
                    batch = batch.execution(ex);
                }
            }
            if let Some(ev) = move_session(
                ctx,
                cmd,
                &mut s,
                SessionStatus::Interrupted,
                Some("needs intervention after recovery"),
            )? {
                events.push(ev);
            }
            outcome.interrupted = true;
        } else {
            for e in &active_executions {
                if e.value.status == ExecutionStatus::Running {
                    let mut ex = e.value.clone();
                    ex.interrupt(now)?;
                    ex.recover(now)?;
                    events.push(ctx.event(
                        cmd,
                        *id,
                        EventPayload::ExecutionRecovered(ExecutionRecoveredPayload {
                            execution_id: ex.id,
                            checkpoint_id: checkpoint,
                            operations_requiring_intervention: intervention_count,
                        }),
                    )?);
                    batch = batch.execution(ex);
                }
            }
            if status == SessionStatus::WaitingForApproval && !pending.is_empty() {
                // The approval stays pending; the session keeps waiting.
                outcome.kept_pending = true;
            } else if let Some(ev) =
                move_session(ctx, cmd, &mut s, SessionStatus::Recovering, Some(reason))?
            {
                events.push(ev);
                outcome.recovering = true;
            }
        }

        if batch.is_empty() && events.is_empty() {
            outcome.kept_pending = false;
            return Ok(outcome);
        }
        batch = batch
            .session(s, Precondition::Revision(session.revision))
            .append_events(*id, events, AppendOptions::default());
        ctx.ports.uow.commit(batch).await?;
        Ok(outcome)
    }

    /// Classify in-flight operations. Returns the classified list, the
    /// tool executions that were `running` and the live processes.
    async fn classify(
        &self,
        session: &SessionId,
        now: DateTime<Utc>,
    ) -> ServiceResult<(
        Vec<IncompleteOperation>,
        Vec<ToolExecution>,
        Vec<ProcessRecord>,
    )> {
        let ctx = &self.ctx;
        let mut ops = Vec::new();
        let mut running_tools = Vec::new();
        for t in ctx.ports.tool_executions.list_incomplete(session).await? {
            if t.status == ToolExecutionStatus::Running {
                ops.push(IncompleteOperation::detect(
                    *session,
                    t.execution_id,
                    OperationKind::ToolExecution,
                    OperationRef::ToolExecution(t.id),
                    t.side_effect_class,
                    t.has_recorded_result(),
                    now,
                ));
                running_tools.push(t);
            } else {
                // Never started: nothing ran, the record is enough.
                ops.push(IncompleteOperation::detect(
                    *session,
                    t.execution_id,
                    OperationKind::ApprovalWait,
                    OperationRef::ToolExecution(t.id),
                    SideEffectClass::PureReadOnly,
                    false,
                    now,
                ));
            }
        }
        let mut processes = Vec::new();
        for p in ctx.ports.processes.list_active(session).await? {
            if p.status.is_live() {
                ops.push(IncompleteOperation::detect(
                    *session,
                    None,
                    OperationKind::ProcessExecution,
                    OperationRef::Process(p.id),
                    OperationKind::ProcessExecution.default_side_effect_class(),
                    false,
                    now,
                ));
                processes.push(p);
            }
        }
        for inv in ctx
            .ports
            .provider_invocations
            .list_incomplete(session)
            .await?
        {
            ops.push(IncompleteOperation::detect(
                *session,
                Some(inv.execution_id),
                OperationKind::ProviderRequest,
                OperationRef::ProviderInvocation(inv.id),
                OperationKind::ProviderRequest.default_side_effect_class(),
                false,
                now,
            ));
        }
        Ok((ops, running_tools, processes))
    }

    /// A live process of a lost runtime becomes `lost` (or `failed` when it
    /// never started). Idempotent.
    async fn mark_process(&self, p: &ProcessRecord, now: DateTime<Utc>) -> ServiceResult<()> {
        let mut next = p.clone();
        match p.status {
            ProcessStatus::Running | ProcessStatus::Stopping => next.mark_lost()?,
            ProcessStatus::Starting => next.mark_failed(
                ErrorInfo::new(
                    REQUIRES_INTERVENTION_CODE,
                    "the runtime was lost before the process started",
                ),
                now,
            )?,
            _ => return Ok(()),
        }
        self.ctx.ports.processes.update(next, p.status).await?;
        Ok(())
    }
}

impl SessionOutcome {
    fn requiring_count(&self) -> usize {
        self.incomplete
            .iter()
            .filter(|o| {
                matches!(
                    o.recovery_class,
                    RecoveryClass::RequiresIntervention | RecoveryClass::CannotResume
                )
            })
            .count()
    }
}
