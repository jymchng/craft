//! Interrupt / cancel / terminate / resume: the session control operations of
//! PRD 01 §6.2, shared by [`SessionService`](super::SessionService) and
//! [`TurnService`](super::TurnService).
//!
//! | Operation | Meaning | Durable effect | Execution plane |
//! |---|---|---|---|
//! | **interrupt** | stop the *current turn* | none until the runtime reports (or immediately when no runtime owns the session) | `RuntimeControl::interrupt_turn` |
//! | **cancel** | cancel queued **and** active work; session becomes `Cancelled` (terminal) | committed first, in one batch | `RuntimeControl::cancel_work` (best effort) |
//! | **terminate** | stop the *runtime*; session identity and history remain, session becomes `Interrupted` | committed after the runtime acknowledged | `RuntimeControl::terminate_runtime` |
//! | **resume** | `Interrupted` -> `Queued`, re-queue the interrupted turn | one batch | `TurnScheduler::enqueue` |
//!
//! All of them are **idempotent**: repeating one that already took effect
//! returns [`StopOutcome::NothingToDo`] and writes nothing.

use craft_domain::authz::Operation;
use craft_domain::entities::{Session, Turn};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::ReasonPayload;
use craft_domain::ids::{SessionId, TurnId};
use craft_domain::state::{SessionStatus, TurnStatus};

use super::context::{CommandCtx, ServiceContext};
use super::error::{ServiceError, ServiceResult};
use super::external::ControlAck;
use super::principal::Principal;
use super::transitions::move_session;
use crate::ports::{AppendOptions, PageRequest, Precondition, Revision, Versioned, WriteBatch};

/// Result of a stop-style command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    /// The command was delivered to the runtime; durable state changes when
    /// the runtime reports back.
    Requested,
    /// Durable state was changed by this call.
    Applied,
    /// Nothing to stop (already stopped / never started): idempotent success.
    NothingToDo,
}

/// All turns of a session in ordinal order.
pub(crate) async fn all_turns(
    ctx: &ServiceContext,
    session: &SessionId,
) -> ServiceResult<Vec<Versioned<Turn>>> {
    let mut out = Vec::new();
    let mut page = PageRequest::first(500);
    loop {
        let p = ctx.ports.turns.list_by_session(session, &page).await?;
        out.extend(p.items);
        match p.next_cursor {
            Some(c) => page = PageRequest::after(c, 500),
            None => return Ok(out),
        }
    }
}

fn turn_event(
    ctx: &ServiceContext,
    cmd: &CommandCtx,
    session: SessionId,
    turn: TurnId,
    payload: EventPayload,
) -> ServiceResult<craft_domain::events::NewEvent> {
    Ok(ctx.event(cmd, session, payload)?.with_turn(turn))
}

fn reason_payload(reason: Option<&str>) -> ReasonPayload {
    ReasonPayload {
        reason: reason.map(str::to_owned),
    }
}

/// Mark the executing turn interrupted and park the session in `Interrupted`.
async fn apply_interrupted(
    ctx: &ServiceContext,
    cmd: &CommandCtx,
    session_id: SessionId,
    turn_id: TurnId,
    reason: Option<&str>,
) -> ServiceResult<StopOutcome> {
    ctx.retry_races(|| async move {
        let turn = ctx.ports.turns.get(&turn_id).await?;
        if !turn.value.status.is_executing() {
            return Ok(StopOutcome::NothingToDo);
        }
        let session = ctx.ports.sessions.get(&session_id).await?;
        let mut s = session.value;
        let mut t = turn.value;
        t.interrupt(ctx.now())?;
        s.end_turn(turn_id, ctx.now());
        let mut events = vec![turn_event(
            ctx,
            cmd,
            session_id,
            turn_id,
            EventPayload::TurnInterrupted(reason_payload(reason)),
        )?];
        if s.status.is_active() {
            events.extend(move_session(
                ctx,
                cmd,
                &mut s,
                SessionStatus::Interrupted,
                reason,
            )?);
        }
        commit_session_turns(ctx, s, session.revision, vec![(t, turn.revision)], events).await?;
        Ok(StopOutcome::Applied)
    })
    .await
}

/// Commit a session record, some turn records and their events atomically.
pub(crate) async fn commit_session_turns(
    ctx: &ServiceContext,
    session: Session,
    session_rev: Revision,
    turns: Vec<(Turn, Revision)>,
    events: Vec<craft_domain::events::NewEvent>,
) -> ServiceResult<crate::ports::CommitReceipt> {
    let sid = session.id;
    let mut batch = WriteBatch::new().session(session, Precondition::Revision(session_rev));
    for (t, rev) in turns {
        batch = batch.turn(t, Precondition::Revision(rev));
    }
    batch = batch.append_events(sid, events, AppendOptions::default());
    Ok(ctx.ports.uow.commit(batch).await?)
}

/// Stop the current turn of `session`.
pub async fn interrupt_session(
    ctx: &ServiceContext,
    principal: &Principal,
    session_id: &SessionId,
    reason: Option<&str>,
) -> ServiceResult<StopOutcome> {
    let cmd = ctx.command(principal, "session.interrupt");
    ctx.traced(&cmd, Some(*session_id), async {
        ctx.authorize_session(principal, session_id, Operation::Interrupt)
            .await?;
        let Some(turn) = ctx.ports.turns.active_turn(session_id).await? else {
            return Ok(StopOutcome::NothingToDo);
        };
        match ctx
            .collab
            .runtime_control
            .interrupt_turn(session_id, &turn.value.id, reason)
            .await?
        {
            ControlAck::Delivered => Ok(StopOutcome::Requested),
            ControlAck::NoRuntime => {
                apply_interrupted(ctx, &cmd, *session_id, turn.value.id, reason).await
            }
        }
    })
    .await
}

/// Cancel queued and active work; the session becomes `Cancelled`.
pub async fn cancel_session(
    ctx: &ServiceContext,
    principal: &Principal,
    session_id: &SessionId,
    reason: Option<&str>,
) -> ServiceResult<StopOutcome> {
    let cmd = ctx.command(principal, "session.cancel");
    ctx.traced(&cmd, Some(*session_id), async {
        ctx.authorize_session(principal, session_id, Operation::Cancel)
            .await?;
        let cancelled_turns = ctx
            .retry_races(|| async move {
                let session = ctx.ports.sessions.get(session_id).await?;
                if session.value.status == SessionStatus::Cancelled {
                    return Ok(None);
                }
                let mut s = session.value;
                let mut events = Vec::new();
                let mut turns = Vec::new();
                let mut ids = Vec::new();
                for t in all_turns(ctx, session_id).await? {
                    let mut turn = t.value;
                    if matches!(
                        turn.status,
                        TurnStatus::Completed | TurnStatus::Failed | TurnStatus::Cancelled
                    ) {
                        continue;
                    }
                    turn.cancel(ctx.now())?;
                    s.end_turn(turn.id, ctx.now());
                    events.push(turn_event(
                        ctx,
                        &cmd,
                        *session_id,
                        turn.id,
                        EventPayload::TurnCancelled(reason_payload(reason)),
                    )?);
                    ids.push(turn.id);
                    turns.push((turn, t.revision));
                }
                events.extend(move_session(
                    ctx,
                    &cmd,
                    &mut s,
                    SessionStatus::Cancelled,
                    reason,
                )?);
                commit_session_turns(ctx, s, session.revision, turns, events).await?;
                Ok(Some(ids))
            })
            .await?;
        let Some(turn_ids) = cancelled_turns else {
            return Ok(StopOutcome::NothingToDo);
        };
        // Durable state is final; the rest is best-effort clean-up. A stale
        // worker is fenced out by the turn / session state anyway.
        for t in &turn_ids {
            if let Err(e) = ctx.collab.scheduler.withdraw(session_id, t).await {
                warn(&cmd, "withdraw queued turn failed", &e);
            }
        }
        match ctx.ports.approvals.list_pending(session_id).await {
            Ok(pending) => {
                for a in pending {
                    if let Err(e) = ctx.ports.approvals.cancel(&a.id, ctx.now()).await {
                        warn(&cmd, "cancel pending approval failed", &e);
                    }
                }
            }
            Err(e) => warn(&cmd, "list pending approvals failed", &e),
        }
        if let Err(e) = ctx
            .collab
            .runtime_control
            .cancel_work(session_id, reason)
            .await
        {
            warn(&cmd, "runtime cancel notification failed", &e);
        }
        Ok(StopOutcome::Applied)
    })
    .await
}

/// Stop the runtime of `session`; the session parks in `Interrupted`.
pub async fn terminate_session(
    ctx: &ServiceContext,
    principal: &Principal,
    session_id: &SessionId,
    reason: Option<&str>,
) -> ServiceResult<StopOutcome> {
    let cmd = ctx.command(principal, "session.terminate");
    ctx.traced(&cmd, Some(*session_id), async {
        let (session, _) = ctx
            .authorize_session(principal, session_id, Operation::Terminate)
            .await?;
        let runtime = match session.value.current_runtime_id {
            Some(r) => Some(r),
            None => ctx
                .ports
                .runtimes
                .current_for_session(session_id)
                .await?
                .map(|r| r.id),
        };
        let Some(runtime_id) = runtime else {
            return Ok(StopOutcome::NothingToDo);
        };
        let rt = ctx.ports.runtimes.get(&runtime_id).await?;
        if rt.status.is_terminal() {
            return Ok(StopOutcome::NothingToDo);
        }
        ctx.collab
            .runtime_control
            .terminate_runtime(session_id, &runtime_id, reason)
            .await?;
        let reason = reason.unwrap_or("runtime terminated");
        ctx.retry_races(|| async move {
            let session = ctx.ports.sessions.get(session_id).await?;
            let mut s = session.value;
            let mut events = Vec::new();
            let mut turns = Vec::new();
            if let Some(t) = ctx.ports.turns.active_turn(session_id).await? {
                let mut turn = t.value;
                turn.interrupt(ctx.now())?;
                s.end_turn(turn.id, ctx.now());
                events.push(turn_event(
                    ctx,
                    &cmd,
                    *session_id,
                    turn.id,
                    EventPayload::TurnInterrupted(reason_payload(Some(reason))),
                )?);
                turns.push((turn, t.revision));
            }
            if matches!(
                s.status,
                SessionStatus::Running
                    | SessionStatus::WaitingForApproval
                    | SessionStatus::WaitingForInput
            ) {
                events.extend(move_session(
                    ctx,
                    &cmd,
                    &mut s,
                    SessionStatus::Interrupted,
                    Some(reason),
                )?);
            }
            if events.is_empty() {
                return Ok(StopOutcome::Requested);
            }
            commit_session_turns(ctx, s, session.revision, turns, events).await?;
            Ok(StopOutcome::Applied)
        })
        .await
    })
    .await
}

/// Resume an interrupted session: re-queue its interrupted turn.
pub async fn resume_session(
    ctx: &ServiceContext,
    principal: &Principal,
    session_id: &SessionId,
) -> ServiceResult<StopOutcome> {
    let cmd = ctx.command(principal, "session.resume");
    ctx.traced(&cmd, Some(*session_id), async {
        ctx.authorize_session(principal, session_id, Operation::Resume)
            .await?;
        let requeued = ctx
            .retry_races(|| async move {
                let session = ctx.ports.sessions.get(session_id).await?;
                match session.value.status {
                    SessionStatus::Interrupted => {}
                    SessionStatus::Queued
                    | SessionStatus::Running
                    | SessionStatus::WaitingForApproval
                    | SessionStatus::WaitingForInput
                    | SessionStatus::Recovering => return Ok(None),
                    SessionStatus::Cancelled => {
                        return Err(ServiceError::conflict(
                            "session is cancelled and cannot resume",
                        ));
                    }
                    SessionStatus::Created | SessionStatus::Completed | SessionStatus::Failed => {
                        return Err(ServiceError::validation(
                            "session",
                            "nothing to resume; start a new turn",
                        ));
                    }
                }
                let turns = all_turns(ctx, session_id).await?;
                let target = turns
                    .into_iter()
                    .rev()
                    .find(|t| {
                        matches!(t.value.status, TurnStatus::Interrupted | TurnStatus::Queued)
                    })
                    .ok_or_else(|| {
                        ServiceError::validation("session", "no interrupted turn to resume")
                    })?;
                let mut s = session.value;
                let mut events = Vec::new();
                let mut turn = target.value;
                let turn_id = turn.id;
                if turn.status == TurnStatus::Interrupted {
                    turn.queue(ctx.now())?;
                    events.push(turn_event(
                        ctx,
                        &cmd,
                        *session_id,
                        turn_id,
                        EventPayload::TurnQueued(Default::default()),
                    )?);
                }
                events.extend(move_session(
                    ctx,
                    &cmd,
                    &mut s,
                    SessionStatus::Queued,
                    Some("resumed"),
                )?);
                commit_session_turns(
                    ctx,
                    s,
                    session.revision,
                    vec![(turn, target.revision)],
                    events,
                )
                .await?;
                Ok(Some(turn_id))
            })
            .await?;
        let Some(turn_id) = requeued else {
            return Ok(StopOutcome::NothingToDo);
        };
        if let Err(e) = ctx.collab.scheduler.enqueue(session_id, &turn_id).await {
            warn(&cmd, "scheduler enqueue failed after resume", &e);
        }
        Ok(StopOutcome::Applied)
    })
    .await
}

/// Cancel one turn without cancelling the session.
///
/// A `Pending`/`Queued` turn is cancelled durably (and withdrawn from the
/// scheduler). An executing turn is cancelled through the runtime and the
/// session parks in `Interrupted` so the next turn can run. If the cancelled
/// turn was the session's only queued work the session moves `Queued -> Failed`
/// (reason recorded): the session state machine has no edge back to
/// `Created`/`Interrupted` from `Queued`.
pub async fn cancel_turn(
    ctx: &ServiceContext,
    principal: &Principal,
    turn_id: &TurnId,
    reason: Option<&str>,
) -> ServiceResult<StopOutcome> {
    let cmd = ctx.command(principal, "turn.cancel");
    let turn = ctx.ports.turns.get(turn_id).await?;
    let session_id = turn.value.session_id;
    ctx.traced(&cmd, Some(session_id), async {
        ctx.authorize_session(principal, &session_id, Operation::Cancel)
            .await?;
        if turn.value.status.is_executing() {
            let ack = ctx
                .collab
                .runtime_control
                .cancel_work(&session_id, reason)
                .await?;
            tracing::debug!(component = "application", ?ack, "cancel_work acknowledged");
        }
        let (outcome, withdrawn) = ctx
            .retry_races(|| async move {
                let turn = ctx.ports.turns.get(turn_id).await?;
                if turn.value.status.is_terminal() {
                    return Ok((StopOutcome::NothingToDo, false));
                }
                let session = ctx.ports.sessions.get(&session_id).await?;
                let mut s = session.value;
                let mut t = turn.value;
                let was_executing = t.status.is_executing();
                t.cancel(ctx.now())?;
                s.end_turn(*turn_id, ctx.now());
                let mut events = vec![turn_event(
                    ctx,
                    &cmd,
                    session_id,
                    *turn_id,
                    EventPayload::TurnCancelled(reason_payload(reason)),
                )?];
                if was_executing {
                    events.extend(move_session(
                        ctx,
                        &cmd,
                        &mut s,
                        SessionStatus::Interrupted,
                        reason,
                    )?);
                } else if s.status == SessionStatus::Queued {
                    let others = all_turns(ctx, &session_id)
                        .await?
                        .into_iter()
                        .any(|o| o.value.id != *turn_id && o.value.status == TurnStatus::Queued);
                    if !others {
                        events.extend(move_session(
                            ctx,
                            &cmd,
                            &mut s,
                            SessionStatus::Failed,
                            Some("queued turn cancelled before start"),
                        )?);
                    }
                }
                commit_session_turns(ctx, s, session.revision, vec![(t, turn.revision)], events)
                    .await?;
                Ok((StopOutcome::Applied, !was_executing))
            })
            .await?;
        if withdrawn && let Err(e) = ctx.collab.scheduler.withdraw(&session_id, turn_id).await {
            warn(&cmd, "withdraw queued turn failed", &e);
        }
        Ok(outcome)
    })
    .await
}

/// Log a non-fatal out-call failure (sanitized: the error's `Display` only).
pub(crate) fn warn(cmd: &CommandCtx, what: &str, err: &dyn std::fmt::Display) {
    tracing::warn!(
        component = "application",
        operation = cmd.operation,
        correlation_id = %cmd.correlation_id,
        error = %err,
        "{what}"
    );
}
