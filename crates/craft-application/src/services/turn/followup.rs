//! Follow-up turns for steering input a completed turn never consumed.
//!
//! Steering input is a durable `UserMessage` item of the active turn (or a
//! `message` item from another session or agent, WP11). The agent
//! loop merges it at a safe boundary; the model has *seen* it once a completed
//! assistant message or tool call of the same turn has a higher ordinal. Input
//! recorded after the last of those (for example while the final answer was
//! streaming, after the loop's last transcript re-read) is **unconsumed**.
//!
//! | Turn ended as | What happens to unconsumed steering input |
//! |---|---|
//! | `completed` | a follow-up turn is queued with the last such item as its input |
//! | `interrupted` | nothing here: resuming the turn reloads the transcript and sees it |
//! | `failed`, `cancelled` | nothing: the item stays in the transcript and the next turn sees it |
//!
//! No follow-up is created when the session already has an executing or
//! queued turn (that turn sees the input), or is cancelled or archived. The
//! follow-up bypasses the configured queue policy: it is the continuation of
//! input the session already accepted.

use craft_domain::entities::{ItemPayload, Turn};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{EmptyPayload, TurnCreatedPayload};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::TurnId;
use craft_domain::state::{ItemStatus, SessionStatus, TurnStatus};

use super::TurnService;
use crate::ports::{AppendOptions, Precondition, WriteBatch};
use crate::services::control::{all_turns, warn};
use crate::services::error::ServiceResult;
use crate::services::session::SessionService;
use crate::services::transitions::move_session;

impl TurnService {
    /// Queue a follow-up turn for steering input that the completed turn
    /// `turn_id` never consumed (see the module docs). A system operation: the
    /// input was authorized when it was recorded.
    ///
    /// Returns the follow-up turn (also when an earlier call created it), or
    /// `None` when no follow-up is needed. Idempotent: the follow-up's
    /// idempotency key is derived from the input item, so concurrent callers
    /// (the steering command and the turn-end reactor) create one turn.
    pub async fn follow_up_steers(&self, turn_id: &TurnId) -> ServiceResult<Option<TurnId>> {
        let cmd = self.ctx.system_command("turn.steer_follow_up");
        let ctx = &self.ctx;
        let turn = ctx.ports.turns.get(turn_id).await?.value;
        if turn.status != TurnStatus::Completed {
            return Ok(None);
        }
        let session_id = turn.session_id;
        let items = ctx.ports.items.list_by_turn(turn_id).await?;
        let seen_through = items
            .iter()
            .filter(|i| {
                i.status == ItemStatus::Completed
                    && matches!(
                        i.payload,
                        ItemPayload::AssistantMessage(_) | ItemPayload::ToolCall(_)
                    )
            })
            .map(|i| i.ordinal)
            .max();
        let Some(input) = items
            .iter()
            .filter(|i| {
                matches!(
                    i.payload,
                    ItemPayload::UserMessage(_) | ItemPayload::Message(_)
                ) && Some(i.id) != turn.input_item_id
                    && seen_through.is_none_or(|s| i.ordinal > s)
            })
            .max_by_key(|i| i.ordinal)
        else {
            return Ok(None);
        };
        let input_id = input.id;
        let key = IdempotencyKey::new(format!("steer-followup:{input_id}"))?;
        let created = ctx
            .retry_races(|| {
                let key = key.clone();
                let cmd = &cmd;
                async move {
                    if let Some(existing) = ctx
                        .ports
                        .turns
                        .find_by_idempotency_key(&session_id, &key)
                        .await?
                    {
                        return Ok(Some((existing.value.id, false)));
                    }
                    let session = ctx.ports.sessions.get(&session_id).await?;
                    if session.value.status == SessionStatus::Cancelled
                        || session.value.is_archived()
                    {
                        return Ok(None);
                    }
                    let turns = all_turns(ctx, &session_id).await?;
                    if turns.iter().any(|t| {
                        t.value.status.is_executing() || t.value.status == TurnStatus::Queued
                    }) {
                        return Ok(None);
                    }
                    let ordinal = turns
                        .iter()
                        .map(|t| t.value.ordinal)
                        .max()
                        .map_or(craft_domain::sequence::Ordinal::FIRST, |o| o.next());
                    let now = ctx.now();
                    let mut next = Turn::new(session_id, ordinal, Some(input_id), Some(key), now);
                    next.queue(now)?;
                    let mut s = session.value.clone();
                    s.updated_at = now;
                    let mut events = vec![
                        ctx.event(
                            cmd,
                            session_id,
                            EventPayload::TurnCreated(TurnCreatedPayload {
                                ordinal,
                                input_item_id: Some(input_id),
                            }),
                        )?
                        .with_turn(next.id),
                        ctx.event(cmd, session_id, EventPayload::TurnQueued(EmptyPayload {}))?
                            .with_turn(next.id),
                    ];
                    if SessionService::accepts_new_turn(s.status) {
                        events.extend(move_session(
                            ctx,
                            cmd,
                            &mut s,
                            SessionStatus::Queued,
                            Some("steering input follow-up"),
                        )?);
                    }
                    let batch = WriteBatch::new()
                        .session(s, Precondition::Revision(session.revision))
                        .turn(next.clone(), Precondition::MustNotExist)
                        .append_events(session_id, events, AppendOptions::default());
                    ctx.ports.uow.commit(batch).await?;
                    Ok(Some((next.id, true)))
                }
            })
            .await?;
        let Some((follow_up, fresh)) = created else {
            return Ok(None);
        };
        if fresh && let Err(e) = ctx.collab.scheduler.enqueue(&session_id, &follow_up).await {
            warn(
                &cmd,
                "scheduler hand-off of a steering follow-up failed; it stays queued",
                &e,
            );
        }
        Ok(Some(follow_up))
    }
}
