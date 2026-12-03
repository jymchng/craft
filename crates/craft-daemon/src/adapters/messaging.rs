//! [`MessagingAdapter`]: the messaging tools (`send_message`, `list_agents`)
//! over the application's `MessagingService` (WP11).
//!
//! The tools run in the execution plane; this adapter is their only way to
//! reach other sessions, and it goes through the same service (the same
//! authorization, guards and durable writes) as `session.message.send` and
//! `session.peers`. The calling agent acts with the authority of its
//! session's owner, as the delegation tools do. A send is keyed by the tool
//! call, so a re-executed call does not send twice.

use std::sync::Arc;

use async_trait::async_trait;
use craft_application::services::{
    ErrorKind, MessageOrigin, MessagingService, PeerEntry, Principal, SendMessage, ServiceContext,
    ServiceError,
};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::ItemId;
use craft_tools::ToolError;
use craft_tools::delegation::DelegationCaller;
use craft_tools::messaging::{
    AgentEntry, AgentListing, MessageReceipt, MessagingBackend, OutgoingMessage,
};

/// [`MessagingBackend`] over the application services.
#[derive(Clone)]
pub struct MessagingAdapter {
    ctx: Arc<ServiceContext>,
    messaging: MessagingService,
}

impl std::fmt::Debug for MessagingAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MessagingAdapter").finish_non_exhaustive()
    }
}

impl MessagingAdapter {
    /// An adapter over the services of `ctx`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self::with_service(MessagingService::new(ctx))
    }

    /// An adapter over an existing service (shares its guard windows).
    #[must_use]
    pub fn with_service(messaging: MessagingService) -> Self {
        Self {
            ctx: messaging.context(),
            messaging,
        }
    }

    async fn principal(&self, caller: &DelegationCaller) -> Result<Principal, ToolError> {
        let session = self
            .ctx
            .ports
            .sessions
            .get(&caller.session_id)
            .await
            .map_err(|e| tool_error(&e.into()))?
            .value;
        Ok(Principal::user(session.owner_id))
    }
}

#[async_trait]
impl MessagingBackend for MessagingAdapter {
    async fn send(
        &self,
        caller: &DelegationCaller,
        message: OutgoingMessage,
    ) -> Result<MessageReceipt, ToolError> {
        let principal = self.principal(caller).await?;
        let reply_to = message
            .reply_to
            .as_deref()
            .map(|r| {
                r.parse::<ItemId>()
                    .map_err(|_| ToolError::invalid("reply_to is not a message id"))
            })
            .transpose()?;
        let key = IdempotencyKey::new(format!("tool:{}", caller.tool_execution_id))
            .map_err(|e| ToolError::invalid(e.to_string()))?;
        let sent = self
            .messaging
            .send(
                &principal,
                SendMessage {
                    origin: MessageOrigin::Agent {
                        session_id: caller.session_id,
                        turn_id: caller.turn_id,
                    },
                    to: message.to,
                    body: message.message,
                    reply_to,
                    idempotency_key: Some(key),
                    notify_when_idle: message.notify_when_idle,
                },
            )
            .await
            .map_err(|e| tool_error(&e))?;
        Ok(MessageReceipt {
            message_id: sent.message_id.to_string(),
            recipient_session_id: sent.recipient.session_id.to_string(),
            recipient: sent.recipient.address(),
            outcome: sent.outcome.as_str().to_owned(),
            queue_depth: sent.queue_depth,
            idle_watch_id: sent.idle_watch.map(|w| w.watch_id),
            duplicate: sent.duplicate,
        })
    }

    async fn list(&self, caller: &DelegationCaller) -> Result<AgentListing, ToolError> {
        let principal = self.principal(caller).await?;
        let dir = self
            .messaging
            .peers(&principal, &caller.session_id)
            .await
            .map_err(|e| tool_error(&e))?;
        Ok(AgentListing {
            own: entry(&dir.own),
            entries: dir.peers.iter().map(entry).collect(),
            truncated: dir.truncated,
        })
    }
}

fn entry(p: &PeerEntry) -> AgentEntry {
    AgentEntry {
        session_id: p.session_id.to_string(),
        short_id: p.short_id.clone(),
        name: p.name.clone(),
        status: p.status.to_string(),
        relation: p.relation.map(|r| r.as_str().to_owned()),
        started_at: p.started_at.to_rfc3339(),
    }
}

/// A model-visible error: `Not sent: <reason>` with the refusal reason as
/// the code.
pub(crate) fn tool_error(e: &ServiceError) -> ToolError {
    let reason = e
        .details()
        .get("reason")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let code = match (e.kind(), reason.as_deref()) {
        (_, Some(r)) => format!("message.{r}"),
        (ErrorKind::Validation, None) => "message.invalid".to_owned(),
        (ErrorKind::NotFound, None) => "message.no_such_target".to_owned(),
        (ErrorKind::Authorization | ErrorKind::Authentication, None) => {
            "message.forbidden".to_owned()
        }
        (ErrorKind::RateLimited, None) => "message.rate_limited".to_owned(),
        _ => "message.failed".to_owned(),
    };
    ToolError::failed(
        code,
        format!(
            "Not sent: {}. Use list_agents to see who you can message.",
            e.message()
        ),
    )
}
