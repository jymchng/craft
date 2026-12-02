//! [`MessagingService`]: messages between sessions and agents (WP11,
//! `docs/architecture/messaging.md`).
//!
//! One entry point serves every sender: a session's model through the
//! `send_message` tool, a client acting for a session
//! (`session.message.send`), a person without a session, and the daemon's
//! own idle notices. A parent writing to its child, a child to its parent,
//! siblings and unrelated sessions all take the same path; only the
//! `relation` label differs.
//!
//! Rules (owner decisions):
//!
//! * every session is equivalent: messages never narrow or widen what a
//!   session may do, and the guards are the same for every sender;
//! * a message is never the user's consent: it is stored as a `message`
//!   item (never a user message), rendered to the model in an envelope that
//!   says so, and cannot decide an approval (approvals are decided only by
//!   client principals through `permission.approve` / `permission.deny`);
//! * a message is durable before the sender is told it was accepted, and is
//!   kept as history after delivery.

mod address;
mod deliver;
mod guards;
mod idle;

use std::sync::Arc;
use std::time::Instant;

use craft_domain::authz::Operation;
use craft_domain::entities::{
    DeliveryOutcome, IdleWatch, ItemPayload, MessagePayload, MessageRelation, MessageSender,
    MessageType, SenderKind, Session, clean_sender_name,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::IdleWatchSubscribedPayload;
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{ItemId, SessionId, TurnId};
use serde::{Deserialize, Serialize};

pub use address::{PeerDirectory, PeerEntry, relation_of};
pub use guards::MessagingLimits;
pub use idle::IdleWatchView;

use self::guards::{SendWindows, SenderKey, body_hash, refused};
use super::context::ServiceContext;
use super::control::warn;
use super::error::{ServiceError, ServiceResult};
use super::orchestration::OrchestrationService;
use super::principal::Principal;
use super::session::SessionService;
use super::turn::TurnService;
use crate::ports::{AppendOptions, IdempotencyScope, IdempotencyState, Precondition, WriteBatch};

/// Who is sending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageOrigin {
    /// A person through a client, not acting for any session. Cannot be
    /// replied to.
    User,
    /// A client acting for this session (`session.message.send`).
    Session(SessionId),
    /// This session's model, from a tool call in `turn_id`.
    Agent {
        /// The sending session.
        session_id: SessionId,
        /// The turn that made the call (loop guard).
        turn_id: TurnId,
    },
}

impl MessageOrigin {
    fn session(self) -> Option<SessionId> {
        match self {
            Self::User => None,
            Self::Session(s) | Self::Agent { session_id: s, .. } => Some(s),
        }
    }

    fn kind(self) -> SenderKind {
        match self {
            Self::User => SenderKind::User,
            Self::Session(_) => SenderKind::Session,
            Self::Agent { .. } => SenderKind::Agent,
        }
    }
}

/// A send request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendMessage {
    /// The sender.
    pub origin: MessageOrigin,
    /// Recipient address (id, short id, `name [shortid]`, name, `parent`).
    /// May be omitted when `reply_to` names the message being answered.
    pub to: Option<String>,
    /// Plain text.
    pub body: String,
    /// A message in the sender's transcript this one answers; the reply
    /// goes to that message's sender.
    pub reply_to: Option<ItemId>,
    /// Duplicate-command protection.
    pub idempotency_key: Option<IdempotencyKey>,
    /// Also subscribe the sender to one notice when the recipient is next
    /// idle.
    pub notify_when_idle: bool,
}

/// What a send did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentMessage {
    /// The message (its item id in the recipient's transcript).
    pub message_id: ItemId,
    /// The recipient.
    pub recipient: PeerEntry,
    /// The recipient turn carrying the message.
    pub turn_id: TurnId,
    /// `queued` or `resumed`.
    pub outcome: DeliveryOutcome,
    /// Undelivered messages now waiting at the recipient (this one
    /// included while it waits).
    pub queue_depth: u32,
    /// The idempotency key replayed an earlier send; nothing was written.
    pub duplicate: bool,
    /// The idle subscription, when one was requested.
    pub idle_watch: Option<IdleWatchView>,
}

#[derive(Serialize, Deserialize)]
struct StoredSend {
    message_id: ItemId,
    recipient: SessionId,
    turn_id: TurnId,
    outcome: DeliveryOutcome,
}

/// Messaging use cases.
#[derive(Debug, Clone)]
pub struct MessagingService {
    pub(crate) ctx: Arc<ServiceContext>,
    pub(crate) turns: TurnService,
    pub(crate) orchestration: OrchestrationService,
    sessions: SessionService,
    windows: Arc<SendWindows>,
}

impl MessagingService {
    /// New service over `ctx`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self {
            turns: TurnService::new(Arc::clone(&ctx)),
            orchestration: OrchestrationService::new(Arc::clone(&ctx)),
            sessions: SessionService::new(Arc::clone(&ctx)),
            windows: Arc::new(SendWindows::default()),
            ctx,
        }
    }

    /// The shared service environment.
    #[must_use]
    pub fn context(&self) -> Arc<ServiceContext> {
        Arc::clone(&self.ctx)
    }

    fn limits(&self) -> &MessagingLimits {
        &self.ctx.limits.messaging
    }

    /// Send a message (see the module docs and `deliver.rs` for the rules).
    pub async fn send(
        &self,
        principal: &Principal,
        req: SendMessage,
    ) -> ServiceResult<SentMessage> {
        let cmd = self.ctx.command(principal, "message.send");
        let sender_session = req.origin.session();
        self.ctx
            .traced(&cmd, sender_session, async {
                let sender = match sender_session {
                    Some(id) => Some(
                        self.ctx
                            .authorize_session(principal, &id, Operation::SubmitInput)
                            .await?
                            .0
                            .value,
                    ),
                    None => None,
                };
                let body = req.body.trim_end().to_owned();
                if body.trim().is_empty() {
                    return Err(ServiceError::validation("body", "must not be blank"));
                }
                let cap = self.limits().body_cap();
                if body.len() > cap {
                    return Err(refused(
                        "too_large",
                        format!(
                            "the message is {} bytes; the limit is {cap} bytes",
                            body.len()
                        ),
                    )
                    .with_detail("max_bytes", cap));
                }
                let recipient = self
                    .recipient(principal, sender.as_ref(), req.to.as_deref(), req.reply_to)
                    .await?;
                self.ctx
                    .authorize_session(principal, &recipient.id, Operation::SubmitInput)
                    .await?;
                let scope = IdempotencyScope::new(
                    principal.user_id.to_string(),
                    format!("message.send:{}", sender_label(req.origin, principal)),
                );
                if let Some(key) = &req.idempotency_key {
                    let fp = super::turn::fingerprint(&[
                        recipient.id.to_string().as_bytes(),
                        body.as_bytes(),
                        req.reply_to
                            .map(|r| r.to_string())
                            .unwrap_or_default()
                            .as_bytes(),
                    ]);
                    match self
                        .ctx
                        .ports
                        .idempotency
                        .begin(
                            &scope,
                            key,
                            &fp,
                            self.ctx.now(),
                            self.ctx.limits.idempotency_ttl,
                        )
                        .await?
                    {
                        IdempotencyState::Started => {}
                        IdempotencyState::Replay(v) => {
                            let stored: StoredSend =
                                serde_json::from_value(v).map_err(ServiceError::internal)?;
                            return self.replayed(stored, &recipient).await;
                        }
                        IdempotencyState::InFlight => {
                            return Err(ServiceError::conflict(
                                "a send with this idempotency key is still in flight",
                            )
                            .with_retry_after(std::time::Duration::from_millis(100)));
                        }
                        IdempotencyState::FingerprintMismatch => {
                            return Err(ServiceError::idempotency_conflict(key.as_str()));
                        }
                    }
                }
                let result = self
                    .send_checked(principal, &cmd, &req, sender.as_ref(), &recipient, body)
                    .await;
                if let Some(key) = &req.idempotency_key {
                    match &result {
                        Ok(sent) => {
                            let stored = serde_json::to_value(StoredSend {
                                message_id: sent.message_id,
                                recipient: recipient.id,
                                turn_id: sent.turn_id,
                                outcome: sent.outcome,
                            })
                            .map_err(ServiceError::internal)?;
                            if let Err(e) = self
                                .ctx
                                .ports
                                .idempotency
                                .complete(&scope, key, stored, self.ctx.now())
                                .await
                            {
                                warn(&cmd, "idempotency completion failed", &e);
                            }
                        }
                        Err(_) => {
                            if let Err(e) = self.ctx.ports.idempotency.abandon(&scope, key).await {
                                warn(&cmd, "idempotency abandon failed", &e);
                            }
                        }
                    }
                }
                let mut sent = result?;
                if req.notify_when_idle {
                    let Some(sub) = sender_session else {
                        return Err(ServiceError::validation(
                            "notify_when_idle",
                            "only a session can be notified",
                        ));
                    };
                    sent.idle_watch = Some(self.watch(&cmd, &sub, &recipient).await?);
                }
                Ok(sent)
            })
            .await
    }

    async fn send_checked(
        &self,
        principal: &Principal,
        cmd: &super::CommandCtx,
        req: &SendMessage,
        sender: Option<&Session>,
        recipient: &Session,
        body: String,
    ) -> ServiceResult<SentMessage> {
        deliver::check_reachable(recipient)?;
        let limits = self.limits().clone();
        let pending = deliver::pending_count(&self.ctx, &recipient.id).await?;
        if pending >= limits.queue_cap {
            return Err(refused(
                "queue_full",
                format!(
                    "`{}` already has {pending} unread messages; wait for it to read them",
                    recipient.title
                ),
            ));
        }
        let hops = self.hops(req.origin).await?;
        if hops > limits.max_hops {
            return Err(refused(
                "loop_detected",
                format!(
                    "this exchange between agents has run {} messages without user input; \
                     stop and report to the user instead of sending more",
                    limits.max_hops
                ),
            ));
        }
        let key = match req.origin.session() {
            Some(s) => SenderKey::Session(s),
            None => SenderKey::User(principal.user_id.to_string()),
        };
        self.windows.admit(
            &limits,
            &key,
            &recipient.id,
            body_hash(&body),
            Instant::now(),
        )?;
        let from = MessageSender {
            kind: req.origin.kind(),
            session_id: sender.map(|s| s.id),
            name: clean_sender_name(sender.map_or("user", |s| s.title.as_str())),
        };
        let payload = MessagePayload {
            from,
            to: recipient.id,
            body,
            reply_to: req.reply_to,
            delivered_at: None,
            relation: sender.map(|s| relation_of(s, recipient)),
            hops,
            message_type: MessageType::Message,
        };
        payload.validate()?;
        let d = deliver::deliver(
            &self.ctx,
            &self.turns,
            &self.orchestration,
            cmd,
            principal,
            payload,
        )
        .await?;
        let after = self.ctx.ports.sessions.get(&recipient.id).await?.value;
        Ok(SentMessage {
            message_id: d.message_id,
            recipient: PeerEntry::of(&after, sender.map(|s| invert(relation_of(s, &after)))),
            turn_id: d.turn_id,
            outcome: d.outcome,
            queue_depth: deliver::pending_count(&self.ctx, &recipient.id).await?,
            duplicate: false,
            idle_watch: None,
        })
    }

    async fn replayed(
        &self,
        stored: StoredSend,
        recipient: &Session,
    ) -> ServiceResult<SentMessage> {
        Ok(SentMessage {
            message_id: stored.message_id,
            recipient: PeerEntry::of(recipient, None),
            turn_id: stored.turn_id,
            outcome: stored.outcome,
            queue_depth: deliver::pending_count(&self.ctx, &stored.recipient).await?,
            duplicate: true,
            idle_watch: None,
        })
    }

    /// The recipient: the sender of `reply_to`, else the resolved address.
    async fn recipient(
        &self,
        principal: &Principal,
        sender: Option<&Session>,
        to: Option<&str>,
        reply_to: Option<ItemId>,
    ) -> ServiceResult<Session> {
        let replied = match reply_to {
            Some(id) => Some(self.replied_sender(sender, &id).await?),
            None => None,
        };
        let addressed = match to.map(str::trim).filter(|t| !t.is_empty()) {
            Some(to) => {
                let (pool, _) = address::visible_sessions(
                    &self.sessions,
                    principal,
                    self.limits().max_directory,
                )
                .await?;
                Some(address::resolve(to, sender, &pool)?)
            }
            None => None,
        };
        let id = match (addressed, replied) {
            (Some(a), Some(r)) if a != r => {
                return Err(ServiceError::validation(
                    "to",
                    "`to` names a different session than the sender of `reply_to`",
                ));
            }
            (Some(a), _) => a,
            (None, Some(r)) => r,
            (None, None) => {
                return Err(ServiceError::validation(
                    "to",
                    "name a recipient, or answer a message with `reply_to`",
                ));
            }
        };
        if sender.is_some_and(|s| s.id == id) {
            return Err(ServiceError::validation(
                "to",
                "a session cannot message itself",
            ));
        }
        let session = self.ctx.ports.sessions.get(&id).await.map_err(|e| {
            let e: ServiceError = e.into();
            e.with_detail("reason", "no_such_target")
        })?;
        Ok(session.value)
    }

    /// The session that wrote message `id`, which must be in the sender's
    /// own transcript.
    async fn replied_sender(
        &self,
        sender: Option<&Session>,
        id: &ItemId,
    ) -> ServiceResult<SessionId> {
        let Some(me) = sender else {
            return Err(ServiceError::validation(
                "reply_to",
                "only a session can reply to a message",
            ));
        };
        let item = self
            .ctx
            .ports
            .items
            .get(id)
            .await
            .map_err(|_| ServiceError::not_found("message", id))?
            .value;
        if item.session_id != me.id {
            return Err(ServiceError::not_found("message", id));
        }
        let ItemPayload::Message(m) = item.payload else {
            return Err(ServiceError::validation("reply_to", "is not a message"));
        };
        m.from.session_id.ok_or_else(|| {
            refused(
                "no_reply_address",
                "that message came from a person without a session; it cannot be answered by message",
            )
        })
    }

    /// Loop guard: hops of a new message sent from `origin`.
    async fn hops(&self, origin: MessageOrigin) -> ServiceResult<u32> {
        let MessageOrigin::Agent { turn_id, .. } = origin else {
            return Ok(0);
        };
        let turn = self.ctx.ports.turns.get(&turn_id).await?.value;
        let items = self.ctx.ports.items.list_by_turn(&turn_id).await?;
        let input_is_user = items.iter().any(|i| {
            Some(i.id) == turn.input_item_id && matches!(i.payload, ItemPayload::UserMessage(_))
        });
        if input_is_user {
            return Ok(1);
        }
        let base = items
            .iter()
            .filter_map(|i| match &i.payload {
                ItemPayload::Message(m) => Some(m.hops),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        Ok(base.saturating_add(1))
    }

    /// Discovery: every session the caller may see, with the asking session
    /// first (MSG-11).
    pub async fn peers(
        &self,
        principal: &Principal,
        session_id: &SessionId,
    ) -> ServiceResult<PeerDirectory> {
        let me = self
            .ctx
            .authorize_session(principal, session_id, Operation::Get)
            .await?
            .0
            .value;
        let (pool, truncated) =
            address::visible_sessions(&self.sessions, principal, self.limits().max_directory)
                .await?;
        let peers = pool
            .iter()
            .map(|v| &v.value)
            .filter(|s| s.id != me.id)
            .map(|s| PeerEntry::of(s, Some(relation_of(&me, s)).map(invert)))
            .collect();
        Ok(PeerDirectory {
            own: PeerEntry::of(&me, None),
            peers,
            truncated,
        })
    }

    /// Subscribe `subscriber` to one notice when `target` is next idle or
    /// exits (MSG-17).
    pub async fn notify_when_idle(
        &self,
        principal: &Principal,
        subscriber: &SessionId,
        target: &str,
    ) -> ServiceResult<IdleWatchView> {
        let cmd = self.ctx.command(principal, "message.notify_when_idle");
        self.ctx
            .traced(&cmd, Some(*subscriber), async {
                let me = self
                    .ctx
                    .authorize_session(principal, subscriber, Operation::SubmitInput)
                    .await?
                    .0
                    .value;
                let (pool, _) = address::visible_sessions(
                    &self.sessions,
                    principal,
                    self.limits().max_directory,
                )
                .await?;
                let id = address::resolve(target, Some(&me), &pool)?;
                let watched = self
                    .ctx
                    .authorize_session(principal, &id, Operation::Get)
                    .await?
                    .0
                    .value;
                self.watch(&cmd, subscriber, &watched).await
            })
            .await
    }

    async fn watch(
        &self,
        cmd: &super::CommandCtx,
        subscriber: &SessionId,
        watched: &Session,
    ) -> ServiceResult<IdleWatchView> {
        let ctx = &self.ctx;
        let limits = self.limits().clone();
        ctx.retry_races(|| {
            let limits = limits.clone();
            async move {
                let current = ctx.ports.sessions.get(&watched.id).await?;
                let mut s = current.value;
                if s.status == craft_domain::state::SessionStatus::Cancelled || s.is_archived() {
                    return Err(refused(
                        "target_cancelled",
                        format!("`{}` has exited; there is nothing to wait for", s.title),
                    ));
                }
                let now = ctx.now();
                s.idle_watches.retain(|w| w.expires_at > now);
                if let Some(w) = s.idle_watches.iter().find(|w| w.subscriber == *subscriber) {
                    return Ok(IdleWatchView {
                        watch_id: w.id.clone(),
                        subscriber_session_id: *subscriber,
                        target: PeerEntry::of(&s, None),
                        expires_at: w.expires_at,
                        created: false,
                    });
                }
                if s.idle_watches.len() >= limits.max_idle_watches {
                    return Err(refused(
                        "queue_full",
                        format!("`{}` already has too many idle subscriptions", s.title),
                    ));
                }
                let watch = IdleWatch {
                    id: ctx.ids.correlation_id().to_string(),
                    subscriber: *subscriber,
                    created_at: now,
                    expires_at: now + limits.idle_watch_ttl,
                };
                s.idle_watches.push(watch.clone());
                let payload = IdleWatchSubscribedPayload {
                    watch_id: watch.id.clone(),
                    subscriber_session_id: *subscriber,
                    target_session_id: s.id,
                    expires_at: watch.expires_at,
                };
                let target_ev = ctx.event(
                    cmd,
                    s.id,
                    EventPayload::MessageIdleWatchSubscribed(payload.clone()),
                )?;
                let sub_ev = ctx.event(
                    cmd,
                    *subscriber,
                    EventPayload::MessageIdleWatchSubscribed(payload),
                )?;
                let view = IdleWatchView {
                    watch_id: watch.id.clone(),
                    subscriber_session_id: *subscriber,
                    target: PeerEntry::of(&s, None),
                    expires_at: watch.expires_at,
                    created: true,
                };
                let sid = s.id;
                let batch = WriteBatch::new()
                    .session(s, Precondition::Revision(current.revision))
                    .append_events(sid, vec![target_ev], AppendOptions::default())
                    .append_events(*subscriber, vec![sub_ev], AppendOptions::default());
                ctx.ports.uow.commit(batch).await?;
                Ok(view)
            }
        })
        .await
    }

    /// Fire the idle watches of `session` that are due (settlement reactor).
    pub async fn session_settled(&self, session: &SessionId) -> ServiceResult<()> {
        idle::fire(self, session).await
    }

    /// Undelivered messages waiting at `session`.
    pub async fn pending(&self, principal: &Principal, session: &SessionId) -> ServiceResult<u32> {
        self.ctx
            .authorize_session(principal, session, Operation::Get)
            .await?;
        deliver::pending_count(&self.ctx, session).await
    }
}

/// `relation_of(me, other)` says how *me* relates to *other*; a directory
/// entry says how *other* relates to me.
fn invert(r: MessageRelation) -> MessageRelation {
    match r {
        MessageRelation::Parent => MessageRelation::Child,
        MessageRelation::Child => MessageRelation::Parent,
        other => other,
    }
}

fn sender_label(origin: MessageOrigin, principal: &Principal) -> String {
    match origin.session() {
        Some(s) => s.to_string(),
        None => format!("user:{}", principal.user_id),
    }
}
