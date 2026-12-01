//! Explicit checkpoints (`checkpoint.create`, PRD 04 §10.4 "on explicit user
//! request").
//!
//! The control plane builds the checkpoint from **durable** state at the
//! session's event head: transcript position, the execution, incomplete
//! operations (as pending work, classified like recovery does) and the
//! workspace reference. It never captures a runtime's in-memory state: while a
//! runtime is active, its own checkpoints are written through the fenced
//! worker gateway; an explicit checkpoint taken meanwhile records the
//! runtime's in-flight provider and tool operations as pending work, so
//! restoring from it never assumes they finished. The payload is sealed
//! (content hash); the record is stored first and then announced with a
//! `checkpoint.created` event (the unit of work has no checkpoint operation,
//! so a crash in between leaves a valid but unannounced checkpoint, which is
//! still listed by `checkpoint.list`).

use craft_domain::entities::{
    Checkpoint, CheckpointKind, CheckpointPayload, OperationKind, OperationRef, PendingWork,
    WorkspaceRef,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::CheckpointCreatedPayload;
use craft_domain::ids::{CheckpointId, ExecutionId, SessionId};
use craft_domain::state::ProviderInvocationStatus;

use crate::ports::{
    AppendOptions, MAX_PAGE_LIMIT, PageRequest, TranscriptAnchor, TranscriptFilter,
};
use crate::services::context::{CommandCtx, ServiceContext};
use crate::services::error::{ServiceError, ServiceResult};

/// Build, seal, store and announce an explicit checkpoint of `session`.
pub(crate) async fn create_explicit(
    ctx: &ServiceContext,
    cmd: &CommandCtx,
    session: &SessionId,
    execution: Option<ExecutionId>,
    runtime_version: &str,
) -> ServiceResult<Checkpoint> {
    let s = ctx.ports.sessions.get(session).await?.value;
    let head = ctx
        .ports
        .events
        .last_sequence(session)
        .await?
        .ok_or_else(|| ServiceError::conflict("the session has no history to checkpoint"))?;
    let execution = match execution {
        Some(e) => {
            let ex = ctx.ports.executions.get(&e).await?.value;
            if ex.session_id != *session {
                return Err(ServiceError::validation(
                    "execution_id",
                    "the execution belongs to another session",
                ));
            }
            Some(e)
        }
        None => {
            let active = ctx.ports.executions.list_active(session).await?;
            match active.last() {
                Some(a) => Some(a.value.id),
                None => {
                    let p = ctx
                        .ports
                        .executions
                        .list_by_session(session, &PageRequest::first(MAX_PAGE_LIMIT))
                        .await?;
                    // Newest page is not guaranteed; follow the cursor to the end.
                    let mut last = p.items.last().map(|v| v.value.id);
                    let mut next = p.next_cursor;
                    while let Some(c) = next {
                        let p = ctx
                            .ports
                            .executions
                            .list_by_session(session, &PageRequest::after(c, MAX_PAGE_LIMIT))
                            .await?;
                        if let Some(v) = p.items.last() {
                            last = Some(v.value.id);
                        }
                        next = p.next_cursor;
                    }
                    last
                }
            }
        }
    };

    let now = ctx.now();
    let id = CheckpointId::new();
    let mut payload = CheckpointPayload::new(id, *session, head, runtime_version, now);
    payload.execution_id = execution;
    let latest = ctx
        .ports
        .transcript
        .page(
            session,
            TranscriptAnchor::Latest,
            1,
            &TranscriptFilter::default(),
        )
        .await?;
    if let Some(last) = latest.items.last() {
        payload.transcript_position.last_item_id = Some(last.id);
        payload.transcript_position.last_item_ordinal = Some(last.ordinal);
        payload.transcript_position.last_turn_id = Some(last.turn_id);
    }
    for t in ctx.ports.tool_executions.list_incomplete(session).await? {
        payload.pending_work.push(PendingWork {
            kind: OperationKind::ToolExecution,
            operation: OperationRef::ToolExecution(t.id),
            side_effect_class: t.side_effect_class,
            has_recorded_result: t.has_recorded_result(),
        });
    }
    for p in ctx
        .ports
        .provider_invocations
        .list_incomplete(session)
        .await?
    {
        if p.status != ProviderInvocationStatus::Completed {
            payload.pending_work.push(PendingWork {
                kind: OperationKind::ProviderRequest,
                operation: OperationRef::ProviderInvocation(p.id),
                side_effect_class: craft_domain::entities::SideEffectClass::Recordable,
                has_recorded_result: false,
            });
        }
    }
    payload.workspace_refs.push(WorkspaceRef {
        workspace_id: s.workspace_id,
        git_commit: None,
        snapshot_id: None,
        has_uncommitted_changes: false,
    });
    payload.seal()?;
    let checkpoint = Checkpoint::from_payload(CheckpointKind::Explicit, &payload, now)?;
    let mut ev = ctx.event(
        cmd,
        *session,
        EventPayload::CheckpointCreated(CheckpointCreatedPayload {
            checkpoint_id: checkpoint.id,
            event_sequence: head,
            content_hash: payload.content_hash.clone(),
            execution_id: execution,
        }),
    )?;
    if let Some(e) = execution {
        ev = ev.with_execution(e);
    }
    ctx.ports.checkpoints.put(checkpoint.clone()).await?;
    ctx.ports
        .events
        .append(session, vec![ev], AppendOptions::default())
        .await?;
    Ok(checkpoint)
}
