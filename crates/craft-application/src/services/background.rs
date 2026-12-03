//! [`NoticeDispatcher`]: wake-up turns for background work (WP5).
//!
//! Background work (a shell started with `run_in_background`, a promoted
//! foreground call, a monitor) records a [`BackgroundNotice`] whenever its
//! session must hear about it: a shell finished, a monitor delivered a batch
//! or ended, a task was lost by a restart. Following Claude Code, the session
//! is then **woken with a new turn** whose input quotes the notices, so the
//! model reacts without a user prompt.
//!
//! The notice table is the outbox of those turns; this service is its
//! reactor. For one session:
//!
//! 1. A batch already `Claimed` (a previous attempt crashed after claiming)
//!    is finished first: its turn is created (or found) and the batch marked
//!    delivered.
//! 2. A cancelled or archived session drops its notices.
//! 3. A session with an executing or queued turn is **busy**: notices wait and
//!    are delivered together once it is idle (Claude Code answered three
//!    monitor ticks that arrived during one turn in a single follow-up turn).
//! 4. At most `max_wakes_per_minute` wake turns start per session; extra
//!    notices wait for the window and are delivered together.
//! 5. Otherwise every pending notice is claimed as one batch, one turn is
//!    created with the idempotency key `bg-wake:<batch>` and the batch is
//!    marked delivered.
//!
//! # Exactly one wake per notice
//!
//! Claim, turn creation and delivery are three writes; the claim pins the
//! batch's membership and the batch id determines the turn's idempotency
//! key, so replaying any prefix (after a crash, or from two dispatchers)
//! converges on the same single turn. A notice is never delivered twice and
//! never silently lost: undelivered notices stay `Pending`/`Claimed` until a
//! dispatch succeeds or the session is cancelled.
//!
//! The wake turn's input is a `UserMessage` item wrapped in
//! `<background-notices>`; it bypasses the configured queue policy (it is a
//! system continuation, like a steering follow-up) but is only created when
//! the session is idle, so it never queues behind another turn.

use std::sync::Arc;

use craft_domain::entities::{Item, ItemPayload, MessageAuthor, Turn, UserMessage};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{EmptyPayload, ItemCreatedPayload, TurnCreatedPayload};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{SessionId, TurnId};
use craft_domain::sequence::Ordinal;
use craft_domain::state::{SessionStatus, TurnStatus};

use super::context::{CommandCtx, ServiceContext};
use super::control::{all_turns, warn};
use super::error::{ServiceError, ServiceResult};
use super::session::SessionService;
use super::transitions::move_session;
use crate::ports::{
    AppendOptions, BackgroundNotice, BackgroundStore, NoticeState, Precondition, WriteBatch,
};

/// Opening tag of a wake turn's input. Clients may render such input as a
/// system notice rather than as something the user typed.
pub const BACKGROUND_NOTICES_OPEN: &str = "<background-notices>";
/// Closing tag of a wake turn's input.
pub const BACKGROUND_NOTICES_CLOSE: &str = "</background-notices>";

/// Dispatcher settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoticeConfig {
    /// Wake turns per session per minute.
    pub max_wakes_per_minute: u32,
    /// Largest wake input; notices beyond it are summarised by count (they
    /// stay readable through the monitor and process tools).
    pub max_input_bytes: usize,
}

impl Default for NoticeConfig {
    fn default() -> Self {
        Self {
            max_wakes_per_minute: 6,
            max_input_bytes: 64 * 1024,
        }
    }
}

/// What one [`NoticeDispatcher::dispatch`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchOutcome {
    /// Nothing pending.
    Nothing,
    /// The session has an executing or queued turn; notices wait.
    Busy,
    /// The wake rate limit is reached; notices wait.
    RateLimited,
    /// The session can no longer run turns; its notices were dropped.
    Dropped(u64),
    /// A wake turn now carries the notices.
    Woke {
        /// The wake turn.
        turn_id: TurnId,
        /// Notices it delivered.
        notices: u64,
        /// The turn was created by this call (not found from an earlier one).
        created: bool,
    },
}

/// The reactor of the background notice outbox (module docs).
#[derive(Debug, Clone)]
pub struct NoticeDispatcher {
    ctx: Arc<ServiceContext>,
    store: Arc<dyn BackgroundStore>,
    config: NoticeConfig,
}

impl NoticeDispatcher {
    /// A dispatcher over `store`.
    #[must_use]
    pub fn new(
        ctx: Arc<ServiceContext>,
        store: Arc<dyn BackgroundStore>,
        config: NoticeConfig,
    ) -> Self {
        Self { ctx, store, config }
    }

    /// The notice store.
    #[must_use]
    pub fn store(&self) -> &Arc<dyn BackgroundStore> {
        &self.store
    }

    /// Dispatch every session with pending notices (at most `limit`
    /// sessions). Per-session failures are logged and skipped; they are
    /// retried on the next call.
    pub async fn dispatch_all(
        &self,
        limit: u32,
    ) -> ServiceResult<Vec<(SessionId, DispatchOutcome)>> {
        let sessions = self.store.sessions_with_pending_notices(limit).await?;
        let mut out = Vec::with_capacity(sessions.len());
        for session in sessions {
            match self.dispatch(&session).await {
                Ok(outcome) => out.push((session, outcome)),
                Err(e) => tracing::warn!(
                    component = "application",
                    operation = "background.dispatch",
                    session_id = %session,
                    error = %e,
                    "background notices could not be dispatched; will retry"
                ),
            }
        }
        Ok(out)
    }

    /// Deliver the pending notices of `session` (module docs). Idempotent.
    pub async fn dispatch(&self, session: &SessionId) -> ServiceResult<DispatchOutcome> {
        let cmd = self.ctx.system_command("background.wake");
        let pending = self.store.pending_notices(session).await?;
        if pending.is_empty() {
            return Ok(DispatchOutcome::Nothing);
        }
        // 1. Finish a claimed batch first.
        if let Some(batch) = pending
            .iter()
            .find(|n| n.state == NoticeState::Claimed)
            .and_then(|n| n.batch_id.clone())
        {
            let members: Vec<&BackgroundNotice> = pending
                .iter()
                .filter(|n| n.batch_id.as_deref() == Some(batch.as_str()))
                .collect();
            return self.deliver(&cmd, session, &batch, &members).await;
        }
        // 2. Sessions that cannot run turns drop their notices.
        let stored = self.ctx.ports.sessions.get(session).await?;
        if stored.value.status == SessionStatus::Cancelled || stored.value.is_archived() {
            let dropped = self.store.drop_notices(session, self.ctx.now()).await?;
            return Ok(DispatchOutcome::Dropped(dropped));
        }
        // 3. Busy sessions wait.
        if busy(&self.ctx, session).await? {
            return Ok(DispatchOutcome::Busy);
        }
        // 4. Wake rate.
        let window_start = self.ctx.now() - chrono::Duration::seconds(60);
        let recent = self.store.count_wakes_since(session, window_start).await?;
        if recent >= u64::from(self.config.max_wakes_per_minute.max(1)) {
            return Ok(DispatchOutcome::RateLimited);
        }
        // 5. Claim everything pending as one batch.
        let first = &pending[0];
        let batch = format!("bgw:{}", first.id);
        let ids: Vec<String> = pending.iter().map(|n| n.id.clone()).collect();
        self.store.claim_notices(session, &ids, &batch).await?;
        let claimed: Vec<BackgroundNotice> = self
            .store
            .pending_notices(session)
            .await?
            .into_iter()
            .filter(|n| n.batch_id.as_deref() == Some(batch.as_str()))
            .collect();
        let members: Vec<&BackgroundNotice> = claimed.iter().collect();
        self.deliver(&cmd, session, &batch, &members).await
    }

    async fn deliver(
        &self,
        cmd: &CommandCtx,
        session: &SessionId,
        batch: &str,
        members: &[&BackgroundNotice],
    ) -> ServiceResult<DispatchOutcome> {
        if members.is_empty() {
            return Ok(DispatchOutcome::Nothing);
        }
        let text = wake_input(members, self.config.max_input_bytes);
        let key = IdempotencyKey::new(format!("bg-wake:{batch}"))?;
        let (turn_id, created) = self.wake_turn(cmd, session, &text, key).await?;
        // Hand off before marking delivered: a replay after a failure in
        // between finds the turn again and hands it off again (the scheduler
        // ignores turns that are no longer queued or already enqueued).
        let still_queued = created
            || self
                .ctx
                .ports
                .turns
                .get(&turn_id)
                .await
                .is_ok_and(|t| t.value.status == TurnStatus::Queued);
        if still_queued && let Err(e) = self.ctx.collab.scheduler.enqueue(session, &turn_id).await {
            warn(
                cmd,
                "scheduler hand-off of a wake turn failed; it stays queued",
                &e,
            );
        }
        let delivered = self
            .store
            .mark_delivered(batch, &turn_id, self.ctx.now())
            .await?;
        Ok(DispatchOutcome::Woke {
            turn_id,
            notices: delivered.max(members.len() as u64),
            created,
        })
    }

    /// Create (or find) the wake turn keyed by `key`.
    async fn wake_turn(
        &self,
        cmd: &CommandCtx,
        session_id: &SessionId,
        text: &str,
        key: IdempotencyKey,
    ) -> ServiceResult<(TurnId, bool)> {
        let ctx = &self.ctx;
        let session_id = *session_id;
        ctx.retry_races(|| {
            let key = key.clone();
            async move {
                if let Some(existing) = ctx
                    .ports
                    .turns
                    .find_by_idempotency_key(&session_id, &key)
                    .await?
                {
                    return Ok((existing.value.id, false));
                }
                let session = ctx.ports.sessions.get(&session_id).await?;
                if session.value.status == SessionStatus::Cancelled || session.value.is_archived() {
                    return Err(ServiceError::conflict(
                        "the session can no longer run turns",
                    ));
                }
                let turns = all_turns(ctx, &session_id).await?;
                let ordinal = turns
                    .iter()
                    .map(|t| t.value.ordinal)
                    .max()
                    .map_or(Ordinal::FIRST, |o| o.next());
                let now = ctx.now();
                let mut turn = Turn::new(session_id, ordinal, None, Some(key), now);
                let item_ordinal = ctx.ports.items.next_ordinal(&session_id).await?;
                let mut item = Item::new(
                    session_id,
                    turn.id,
                    item_ordinal,
                    // The control plane wrote it, not the user (a client can
                    // render it as a system notice).
                    ItemPayload::UserMessage(UserMessage {
                        text: text.to_owned(),
                        author: Some(MessageAuthor::System),
                        file_references: Vec::new(),
                    }),
                    now,
                );
                item.complete(None, now)?;
                turn.input_item_id = Some(item.id);
                turn.queue(now)?;
                let mut s = session.value.clone();
                s.updated_at = now;
                let mut events = vec![
                    ctx.event(
                        cmd,
                        session_id,
                        EventPayload::TurnCreated(TurnCreatedPayload {
                            ordinal,
                            input_item_id: Some(item.id),
                        }),
                    )?
                    .with_turn(turn.id),
                    ctx.event(
                        cmd,
                        session_id,
                        EventPayload::ItemCreated(ItemCreatedPayload {
                            item_id: item.id,
                            ordinal: item.ordinal,
                            kind: item.kind(),
                            payload: item.payload.clone(),
                        }),
                    )?
                    .with_turn(turn.id),
                    ctx.event(cmd, session_id, EventPayload::TurnQueued(EmptyPayload {}))?
                        .with_turn(turn.id),
                ];
                if SessionService::accepts_new_turn(s.status) {
                    events.extend(move_session(
                        ctx,
                        cmd,
                        &mut s,
                        SessionStatus::Queued,
                        Some("background work notice"),
                    )?);
                }
                let batch = WriteBatch::new()
                    .session(s, Precondition::Revision(session.revision))
                    .turn(turn.clone(), Precondition::MustNotExist)
                    .item(item)
                    .append_events(session_id, events, AppendOptions::default());
                ctx.ports.uow.commit(batch).await?;
                Ok((turn.id, true))
            }
        })
        .await
    }
}

/// Whether `session` has an executing or queued turn.
async fn busy(ctx: &ServiceContext, session: &SessionId) -> ServiceResult<bool> {
    Ok(all_turns(ctx, session)
        .await?
        .iter()
        .any(|t| t.value.status.is_executing() || t.value.status == TurnStatus::Queued))
}

/// The input of a wake turn: the notices in order, bounded by `max_bytes`.
#[must_use]
pub fn wake_input(notices: &[&BackgroundNotice], max_bytes: usize) -> String {
    let mut body = String::new();
    let mut omitted = 0usize;
    for n in notices {
        let entry = n.text.trim_end();
        if body.len() + entry.len() + 2 > max_bytes {
            omitted += 1;
            continue;
        }
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str(entry);
    }
    if omitted > 0 {
        body.push_str(&format!(
            "\n\n[{omitted} more background notices were omitted to bound this message; \
             use the monitor and process_output tools to inspect background work]"
        ));
    }
    format!("{BACKGROUND_NOTICES_OPEN}\n{body}\n{BACKGROUND_NOTICES_CLOSE}")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use craft_domain::ids::ProcessId;

    #[test]
    fn wake_input_is_bounded_and_ordered() {
        let s = SessionId::new();
        let mk = |id: &str, text: &str| {
            BackgroundNotice::pending(
                id,
                s,
                ProcessId::new(),
                crate::ports::NoticeKind::Exit,
                text,
                chrono::Utc::now(),
            )
        };
        let a = mk("a", "first\n");
        let b = mk("b", "second");
        let big = mk("c", &"x".repeat(500));
        let text = wake_input(&[&a, &b, &big], 100);
        assert!(text.starts_with(BACKGROUND_NOTICES_OPEN));
        assert!(text.ends_with(BACKGROUND_NOTICES_CLOSE));
        let first = text.find("first").unwrap();
        let second = text.find("second").unwrap();
        assert!(first < second);
        assert!(text.contains("1 more background notices were omitted"));
        assert!(!text.contains("xxxx"));
    }
}
