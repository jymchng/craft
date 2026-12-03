//! `notify_when_idle` (MSG-17): one notice when a watched session next goes
//! idle (finishes a turn with nothing queued) or exits (is cancelled).
//!
//! The subscription is durable state of the **watched** session
//! (`Session::idle_watches`), written with the session's revision guard. The
//! settlement reactor calls [`fire`] after every turn end and every
//! cancellation; the reactor is fed from the outbox, so a crash between the
//! turn end and the notice replays the batch after the restart. The notice's
//! delivery is idempotent per watch (`idle-notice:{watch}` in the
//! idempotency store), and the watch is removed only after its notice is
//! durable, so the notice is delivered exactly once.
//!
//! Children and teammates may be watched like any session (Claude Code
//! refuses those; Craft treats every session alike). A watch lapses after
//! `idle_watch_ttl` without a notice.

use chrono::Utc;
use craft_domain::entities::{
    IdleWatch, ItemPayload, MessagePayload, MessageSender, MessageType, SenderKind, Session,
    clean_sender_name,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{IdleWatchEnd, IdleWatchFiredPayload};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{ItemId, SessionId};
use craft_domain::state::{SessionStatus, TurnStatus};
use serde::{Deserialize, Serialize};

use super::MessagingService;
use super::address::relation_of;
use super::deliver::{Delivered, deliver};
use crate::ports::{AppendOptions, IdempotencyScope, IdempotencyState, Precondition, WriteBatch};
use crate::services::control::all_turns;
use crate::services::error::{ErrorKind, ServiceError, ServiceResult};
use crate::services::principal::Principal;

/// Longest status line copied from the watched session's last answer.
const MAX_STATUS_CHARS: usize = 160;

#[derive(Serialize, Deserialize)]
struct StoredNotice {
    message_id: ItemId,
}

/// Fire the due idle watches of `session` (called by the settlement reactor).
pub(crate) async fn fire(svc: &MessagingService, session_id: &SessionId) -> ServiceResult<()> {
    let ctx = &svc.ctx;
    let session = match ctx.ports.sessions.get(session_id).await {
        Ok(s) => s.value,
        Err(crate::ports::PortError::NotFound { .. }) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if session.idle_watches.is_empty() {
        return Ok(());
    }
    let exited = session.status == SessionStatus::Cancelled;
    let turns = all_turns(ctx, session_id).await?;
    if !exited
        && turns
            .iter()
            .any(|t| t.value.status.is_executing() || t.value.status == TurnStatus::Queued)
    {
        return Ok(());
    }
    let now = ctx.now();
    let status = if exited {
        None
    } else {
        Some(last_status(svc, &turns).await?)
    };
    let cmd = ctx.system_command("message.idle_watch.fire");
    let mut ended: Vec<(IdleWatch, IdleWatchEnd, Option<ItemId>)> = Vec::new();
    for watch in session.idle_watches.clone() {
        if watch.expires_at <= now {
            ended.push((watch, IdleWatchEnd::Expired, None));
            continue;
        }
        let body = notice_text(&session, exited, status.as_deref(), now);
        match notify(svc, &session, &watch, body).await {
            Ok(id) => ended.push((
                watch,
                if exited {
                    IdleWatchEnd::Exited
                } else {
                    IdleWatchEnd::Idle
                },
                Some(id),
            )),
            Err(e) if e.details().contains_key("refused") || e.kind() == ErrorKind::NotFound => {
                ended.push((watch, IdleWatchEnd::SubscriberGone, None));
            }
            Err(e) => return Err(e),
        }
    }
    // Remove the ended watches and record why, in one guarded write.
    ctx.retry_races(|| {
        let ended = ended.clone();
        let cmd = &cmd;
        async move {
            let current = ctx.ports.sessions.get(session_id).await?;
            let mut s = current.value;
            let before = s.idle_watches.len();
            s.idle_watches
                .retain(|w| !ended.iter().any(|(e, _, _)| e.id == w.id));
            if s.idle_watches.len() == before {
                return Ok(());
            }
            let mut events = Vec::new();
            for (w, reason, notice) in &ended {
                events.push(ctx.event(
                    cmd,
                    *session_id,
                    EventPayload::MessageIdleWatchFired(IdleWatchFiredPayload {
                        watch_id: w.id.clone(),
                        subscriber_session_id: w.subscriber,
                        target_session_id: *session_id,
                        reason: *reason,
                        notice_message_id: *notice,
                    }),
                )?);
            }
            let batch = WriteBatch::new()
                .session(s, Precondition::Revision(current.revision))
                .append_events(*session_id, events, AppendOptions::default());
            ctx.ports.uow.commit(batch).await?;
            Ok(())
        }
    })
    .await
}

/// Deliver one watch's notice, exactly once.
async fn notify(
    svc: &MessagingService,
    watched: &Session,
    watch: &IdleWatch,
    body: String,
) -> ServiceResult<ItemId> {
    let ctx = &svc.ctx;
    let scope = IdempotencyScope::new("system", "message.idle_notice");
    let key = IdempotencyKey::new(format!("idle-notice:{}", watch.id))?;
    match ctx
        .ports
        .idempotency
        .begin(
            &scope,
            &key,
            &watch.id,
            ctx.now(),
            ctx.limits.messaging.idle_watch_ttl + chrono::Duration::days(1),
        )
        .await?
    {
        IdempotencyState::Started => {}
        IdempotencyState::Replay(v) => {
            let stored: StoredNotice = serde_json::from_value(v).map_err(ServiceError::internal)?;
            return Ok(stored.message_id);
        }
        IdempotencyState::InFlight => {
            return Err(ServiceError::unavailable(
                "the idle notice is being delivered",
            ));
        }
        IdempotencyState::FingerprintMismatch => {
            return Err(ServiceError::internal("idle notice key reused"));
        }
    }
    let subscriber = ctx.ports.sessions.get(&watch.subscriber).await;
    let result = match subscriber {
        Ok(sub) => {
            let payload = MessagePayload {
                from: MessageSender {
                    kind: SenderKind::System,
                    session_id: Some(watched.id),
                    name: clean_sender_name(&watched.title),
                },
                to: watch.subscriber,
                body,
                reply_to: None,
                delivered_at: None,
                relation: Some(relation_of(watched, &sub.value)),
                hops: 0,
                message_type: MessageType::IdleNotice,
            };
            let cmd = ctx.system_command("message.idle_notice");
            deliver(
                ctx,
                &svc.turns,
                &svc.orchestration,
                &cmd,
                &Principal::system(),
                payload,
            )
            .await
        }
        Err(e) => Err(e.into()),
    };
    match result {
        Ok(Delivered { message_id, .. }) => {
            let body = serde_json::to_value(StoredNotice { message_id })
                .map_err(ServiceError::internal)?;
            if let Err(e) = ctx
                .ports
                .idempotency
                .complete(&scope, &key, body, ctx.now())
                .await
            {
                tracing::warn!(error = %e, "idle notice idempotency completion failed");
            }
            Ok(message_id)
        }
        Err(e) => {
            let _ = ctx.ports.idempotency.abandon(&scope, &key).await;
            Err(e)
        }
    }
}

/// First line of the watched session's last completed answer, or how its
/// last turn ended.
async fn last_status(
    svc: &MessagingService,
    turns: &[crate::ports::Versioned<craft_domain::entities::Turn>],
) -> ServiceResult<String> {
    let Some(last) = turns.iter().max_by_key(|t| t.value.ordinal) else {
        return Ok("no turns yet".to_owned());
    };
    let items = svc.ctx.ports.items.list_by_turn(&last.value.id).await?;
    let answer = items
        .iter()
        .rev()
        .find_map(|i| match &i.payload {
            ItemPayload::AssistantMessage(m) if !m.content.text().trim().is_empty() => {
                m.content.text().lines().find(|l| !l.trim().is_empty())
            }
            _ => None,
        })
        .map(str::trim);
    Ok(match (answer, last.value.status) {
        (Some(a), _) => clip(a),
        (None, TurnStatus::Failed) => format!(
            "turn failed{}",
            last.value
                .error
                .as_ref()
                .map(|e| format!(": {}", e.code))
                .unwrap_or_default()
        ),
        (None, s) => format!("turn {s}"),
    })
}

fn clip(s: &str) -> String {
    if s.chars().count() <= MAX_STATUS_CHARS {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(MAX_STATUS_CHARS - 1).collect();
    out.push('…');
    out
}

/// `● <name> is idle — finished a turn at HH:MM · «status»` (UTC).
pub(crate) fn notice_text(
    watched: &Session,
    exited: bool,
    status: Option<&str>,
    now: chrono::DateTime<Utc>,
) -> String {
    let at = now.format("%H:%M");
    let name = clean_sender_name(&watched.title);
    if exited {
        format!("● {name} exited — cancelled at {at} UTC")
    } else {
        format!(
            "● {name} is idle — finished a turn at {at} UTC · «{}»",
            status.unwrap_or("")
        )
    }
}

/// Outcome of [`MessagingService::notify_when_idle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdleWatchView {
    /// Subscription id.
    pub watch_id: String,
    /// The told session.
    pub subscriber_session_id: SessionId,
    /// The watched session.
    pub target: super::PeerEntry,
    /// When it lapses.
    pub expires_at: chrono::DateTime<Utc>,
    /// Whether this call created it (`false`: an identical one existed).
    pub created: bool,
}
