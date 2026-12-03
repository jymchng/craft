//! The single delivery rule (MSG-01, MSG-02, MSG-04, MSG-12).
//!
//! | Recipient | Outcome | What is written |
//! |---|---|---|
//! | a turn executes | `queued` | the `message` item joins the executing turn; the runtime is hinted and reads it at its next tool round or at the final-answer check |
//! | a turn is queued, none executes | `queued` | the item joins the first queued turn and is in context when that turn starts |
//! | idle, completed, failed (or never ran) | `resumed` | a new turn starts with the item as its input; an idle **child** messaged by its parent gets a new delegation, so its report reaches the parent again |
//! | interrupted (stopped by a person), cancelled, archived | refused | nothing |
//!
//! Every accepted message commits in one batch with its `item.created` and
//! `message.sent` events, so it is durable before the sender hears
//! `queued` or `resumed`, and a daemon restart replays it from the
//! transcript (the turn it joined is resumed or started by recovery and the
//! scheduler). If a turn ends before it reads a message it joined, the
//! steering follow-up (`TurnService::follow_up_steers`) starts a new turn for
//! it; whichever of the sender and the settlement reactor notices first
//! creates it, keyed by the item id.

use craft_domain::entities::{
    AgentDelegation, DelegationContext, DeliveryOutcome, Item, ItemPayload, MessagePayload,
    OutputContract, ResultDelivery, Session, Turn,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{
    EmptyPayload, ItemCreatedPayload, MessageSentPayload, TurnCreatedPayload,
};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{ItemId, SessionId, TurnId};
use craft_domain::sequence::Ordinal;
use craft_domain::state::{SessionStatus, TurnStatus};

use super::guards::refused;
use crate::ports::{AppendOptions, Precondition, Versioned, WriteBatch};
use crate::services::context::{CommandCtx, ServiceContext};
use crate::services::control::{all_turns, warn};
use crate::services::error::{ServiceError, ServiceResult};
use crate::services::external::SteerInput;
use crate::services::orchestration::{DelegateTask, OrchestrationService};
use crate::services::principal::Principal;
use crate::services::session::SessionService;
use crate::services::transitions::move_session;
use crate::services::turn::TurnService;

/// What a delivery did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Delivered {
    pub message_id: ItemId,
    pub turn_id: TurnId,
    pub outcome: DeliveryOutcome,
}

enum Placement {
    Joined(Delivered),
    Idle(Box<Versioned<Session>>),
}

/// Refuse a recipient that cannot take messages.
pub(crate) fn check_reachable(session: &Session) -> ServiceResult<()> {
    if session.is_archived() {
        return Err(refused(
            "target_archived",
            format!("`{}` is archived; it does not take messages", session.title),
        ));
    }
    match session.status {
        SessionStatus::Cancelled => Err(refused(
            "target_cancelled",
            format!(
                "`{}` was cancelled; treat its work as stopped and only start new work if the user asks",
                session.title
            ),
        )),
        SessionStatus::Interrupted => Err(refused(
            "target_stopped",
            format!(
                "`{}` was stopped by a person; messages wait until someone resumes it with new input",
                session.title
            ),
        )),
        _ => Ok(()),
    }
}

/// Deliver `payload` (already validated and guarded) to `payload.to`.
pub(crate) async fn deliver(
    ctx: &ServiceContext,
    turns: &TurnService,
    orchestration: &OrchestrationService,
    cmd: &CommandCtx,
    principal: &Principal,
    payload: MessagePayload,
) -> ServiceResult<Delivered> {
    let to = payload.to;
    let attempts = ctx.limits.max_conflict_retries.max(1);
    let mut attempt = 0;
    loop {
        attempt += 1;
        let placed = ctx
            .retry_races(|| {
                let payload = payload.clone();
                async move { place(ctx, cmd, payload).await }
            })
            .await?;
        let session = match placed {
            Placement::Joined(d) => {
                after_join(ctx, turns, cmd, &to, &d).await;
                return Ok(d);
            }
            Placement::Idle(session) => session,
        };
        if is_parent_follow_up(&session.value, &payload)
            && let Some(d) =
                resume_child(ctx, orchestration, cmd, principal, &session, &payload).await?
        {
            return Ok(d);
        }
        // The recipient may become busy (or its record change) between the
        // two steps: a lost race re-decides from the placement.
        match start_turn(ctx, cmd, payload.clone()).await {
            Ok(d) => {
                if let Err(e) = ctx.collab.scheduler.enqueue(&to, &d.turn_id).await {
                    warn(
                        cmd,
                        "scheduler hand-off failed; the message turn stays queued",
                        &e,
                    );
                }
                return Ok(d);
            }
            Err(e) if e.is_race() && attempt < attempts => {}
            Err(e) => return Err(e),
        }
    }
}

/// One attempt: join an executing or queued turn, or report the recipient
/// idle.
async fn place(
    ctx: &ServiceContext,
    cmd: &CommandCtx,
    payload: MessagePayload,
) -> ServiceResult<Placement> {
    let session = ctx.ports.sessions.get(&payload.to).await?;
    check_reachable(&session.value)?;
    let all = all_turns(ctx, &payload.to).await?;
    let target = all
        .iter()
        .find(|t| t.value.status.is_executing())
        .or_else(|| all.iter().find(|t| t.value.status == TurnStatus::Queued));
    let Some(turn) = target else {
        return Ok(Placement::Idle(Box::new(session)));
    };
    let now = ctx.now();
    let ordinal = ctx.ports.items.next_ordinal(&payload.to).await?;
    let mut item = Item::new(
        payload.to,
        turn.value.id,
        ordinal,
        ItemPayload::Message(payload.clone()),
        now,
    );
    item.complete(None, now)?;
    let d = Delivered {
        message_id: item.id,
        turn_id: turn.value.id,
        outcome: DeliveryOutcome::Queued,
    };
    let batch = with_sent_events(ctx, cmd, WriteBatch::new().item(item.clone()), &item, &d)?;
    ctx.ports.uow.commit(batch).await?;
    Ok(Placement::Joined(d))
}

/// `item.created` + `message.sent` in the recipient's log and `message.sent`
/// in the sender's.
fn with_sent_events(
    ctx: &ServiceContext,
    cmd: &CommandCtx,
    batch: WriteBatch,
    item: &Item,
    d: &Delivered,
) -> ServiceResult<WriteBatch> {
    let ItemPayload::Message(m) = &item.payload else {
        return Err(ServiceError::internal("not a message item"));
    };
    let mut recipient = Vec::new();
    recipient.push(
        ctx.event(
            cmd,
            m.to,
            EventPayload::ItemCreated(ItemCreatedPayload {
                item_id: item.id,
                ordinal: item.ordinal,
                kind: item.kind(),
                payload: item.payload.clone(),
            }),
        )?
        .with_turn(d.turn_id),
    );
    let sent = sent_payload(m, d);
    recipient.push(
        ctx.event(cmd, m.to, EventPayload::MessageSent(sent.clone()))?
            .with_turn(d.turn_id),
    );
    let mut batch = batch.append_events(m.to, recipient, AppendOptions::default());
    if let Some(sender) = m.from.session_id
        && sender != m.to
    {
        batch = batch.append_events(
            sender,
            vec![ctx.event(cmd, sender, EventPayload::MessageSent(sent))?],
            AppendOptions::default(),
        );
    }
    Ok(batch)
}

fn sent_payload(m: &MessagePayload, d: &Delivered) -> MessageSentPayload {
    MessageSentPayload {
        message_id: d.message_id,
        from: m.from.clone(),
        to_session_id: m.to,
        turn_id: d.turn_id,
        outcome: d.outcome,
        reply_to: m.reply_to,
    }
}

/// After joining a turn: hint the runtime (an executing turn reads the
/// transcript at its next boundary anyway) and, if the turn ended in the
/// meantime, start the follow-up turn for the unread message.
async fn after_join(
    ctx: &ServiceContext,
    turns: &TurnService,
    cmd: &CommandCtx,
    to: &SessionId,
    d: &Delivered,
) {
    if let Err(e) = ctx
        .collab
        .runtime_control
        .deliver_input(
            to,
            &d.turn_id,
            &SteerInput {
                text: String::new(),
            },
        )
        .await
    {
        warn(cmd, "message hint failed; the message is durable", &e);
    }
    match ctx.ports.turns.get(&d.turn_id).await {
        Ok(t) if !t.value.status.is_executing() && t.value.status != TurnStatus::Queued => {
            if let Err(e) = turns.follow_up_steers(&d.turn_id).await {
                warn(
                    cmd,
                    "message follow-up failed; the turn-end reactor retries it",
                    &e,
                );
            }
        }
        Ok(_) => {}
        Err(e) => warn(cmd, "re-reading the message turn failed", &e),
    }
}

/// A parent writing to its idle child: the child resumes under a new
/// delegation so its report reaches the parent again (Claude Code's
/// "resumed" subagent that notifies when it finishes).
fn is_parent_follow_up(recipient: &Session, payload: &MessagePayload) -> bool {
    payload.from.session_id.is_some()
        && recipient.parent_session_id == payload.from.session_id
        && recipient.config.agent_profile.is_some()
        && payload.from.kind != craft_domain::entities::SenderKind::System
}

async fn resume_child(
    ctx: &ServiceContext,
    orchestration: &OrchestrationService,
    cmd: &CommandCtx,
    principal: &Principal,
    child: &Versioned<Session>,
    payload: &MessagePayload,
) -> ServiceResult<Option<Delivered>> {
    let Some(parent) = payload.from.session_id else {
        return Ok(None);
    };
    let busy = ctx
        .ports
        .delegations
        .list_active_by_parent(&parent)
        .await?
        .into_iter()
        .any(|d| d.child_session_id == child.value.id);
    if busy {
        return Ok(None);
    }
    let contract = last_contract(ctx, &parent, &child.value.id).await?;
    let view = orchestration
        .delegate_existing_with_input(
            principal,
            &parent,
            &child.value.id,
            DelegateTask {
                task_description: payload.body.clone(),
                input_context: DelegationContext::default(),
                output_contract: contract,
                delivery: ResultDelivery::WakeParent,
                timeout_secs: None,
            },
            Some(ItemPayload::Message(payload.clone())),
        )
        .await?;
    let key = IdempotencyKey::new(crate::services::orchestration::report::delegation_turn_key(
        &view.delegation.id,
        view.delegation.attempt,
    ))?;
    let turn = ctx
        .ports
        .turns
        .find_by_idempotency_key(&child.value.id, &key)
        .await?
        .ok_or_else(|| ServiceError::internal("the resumed child has no delegation turn"))?;
    let message_id = turn
        .value
        .input_item_id
        .ok_or_else(|| ServiceError::internal("the resumed child turn has no input"))?;
    let d = Delivered {
        message_id,
        turn_id: turn.value.id,
        outcome: DeliveryOutcome::Resumed,
    };
    // The item and turn are already committed by the delegation; the
    // `message.sent` events follow, keyed so a retry does not repeat them.
    let sent = sent_payload(payload, &d);
    let key = IdempotencyKey::new(format!("message-sent:{message_id}"))?;
    let ev = ctx
        .event(cmd, child.value.id, EventPayload::MessageSent(sent.clone()))?
        .with_turn(d.turn_id);
    ctx.ports
        .events
        .append(
            &child.value.id,
            vec![ev],
            AppendOptions::idempotent(key.clone()),
        )
        .await?;
    let ev = ctx.event(cmd, parent, EventPayload::MessageSent(sent))?;
    ctx.ports
        .events
        .append(&parent, vec![ev], AppendOptions::idempotent(key))
        .await?;
    Ok(Some(d))
}

async fn last_contract(
    ctx: &ServiceContext,
    parent: &SessionId,
    child: &SessionId,
) -> ServiceResult<OutputContract> {
    let all = ctx.ports.delegations.list_by_parent(parent).await?;
    Ok(all
        .into_iter()
        .filter(|d: &AgentDelegation| d.child_session_id == *child)
        .max_by_key(|d| d.created_at)
        .map(|d| d.output_contract)
        .unwrap_or_default())
}

/// One attempt: start a new turn on an idle recipient with the message as
/// its input (bypasses the queue policy: the recipient is idle).
async fn start_turn(
    ctx: &ServiceContext,
    cmd: &CommandCtx,
    payload: MessagePayload,
) -> ServiceResult<Delivered> {
    let session = ctx.ports.sessions.get(&payload.to).await?;
    check_reachable(&session.value)?;
    let all = all_turns(ctx, &payload.to).await?;
    if all
        .iter()
        .any(|t| t.value.status.is_executing() || t.value.status == TurnStatus::Queued)
    {
        // Lost a race with another starter: re-decide.
        return Err(ServiceError::conflict("the recipient became busy").marked_race());
    }
    let ordinal = all
        .iter()
        .map(|t| t.value.ordinal)
        .max()
        .map_or(Ordinal::FIRST, |o| o.next());
    let now = ctx.now();
    let mut turn = Turn::new(payload.to, ordinal, None, None, now);
    let item_ordinal = ctx.ports.items.next_ordinal(&payload.to).await?;
    let mut item = Item::new(
        payload.to,
        turn.id,
        item_ordinal,
        ItemPayload::Message(payload.clone()),
        now,
    );
    item.complete(None, now)?;
    turn.input_item_id = Some(item.id);
    turn.queue(now)?;
    let d = Delivered {
        message_id: item.id,
        turn_id: turn.id,
        outcome: DeliveryOutcome::Resumed,
    };
    let mut s = session.value;
    s.updated_at = now;
    let mut events = vec![
        ctx.event(
            cmd,
            s.id,
            EventPayload::TurnCreated(TurnCreatedPayload {
                ordinal,
                input_item_id: Some(item.id),
            }),
        )?
        .with_turn(turn.id),
        ctx.event(cmd, s.id, EventPayload::TurnQueued(EmptyPayload {}))?
            .with_turn(turn.id),
    ];
    if SessionService::accepts_new_turn(s.status) {
        events.extend(move_session(
            ctx,
            cmd,
            &mut s,
            SessionStatus::Queued,
            Some("message received"),
        )?);
    }
    let sid = s.id;
    let batch = WriteBatch::new()
        .session(s, Precondition::Revision(session.revision))
        .turn(turn, Precondition::MustNotExist)
        .append_events(sid, events, AppendOptions::default());
    let batch = with_sent_events(ctx, cmd, batch.item(item.clone()), &item, &d)?;
    ctx.ports.uow.commit(batch).await?;
    Ok(d)
}

/// Undelivered messages waiting in `session`'s executing and queued turns.
pub(crate) async fn pending_count(ctx: &ServiceContext, session: &SessionId) -> ServiceResult<u32> {
    let all = all_turns(ctx, session).await?;
    let mut n = 0u32;
    for t in all
        .iter()
        .filter(|t| t.value.status.is_executing() || t.value.status == TurnStatus::Queued)
    {
        n += ctx
            .ports
            .items
            .list_by_turn(&t.value.id)
            .await?
            .iter()
            .filter(|i| matches!(&i.payload, ItemPayload::Message(m) if m.is_pending()))
            .count() as u32;
    }
    Ok(n)
}
