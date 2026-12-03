//! Agent and session messaging (WP11): `session.peers`,
//! `session.message.send` and `session.notify_when_idle`, over the
//! application's [`MessagingService`](craft_application::services::MessagingService).
//!
//! The rules (delivery, refusals, guards, framing) live in the service; this
//! module only maps DTOs. Refusals arrive as `session_conflict` (or
//! `rate_limited`) errors whose `details.reason` names why
//! (`target_stopped`, `target_cancelled`, `target_archived`, `queue_full`,
//! `loop_detected`, `duplicate`, `too_large`, `rate_limited`); an unknown
//! target is `not_found` with `reason = no_such_target`; an ambiguous one is
//! `validation` with `reason = ambiguous_target` and `details.candidates`.

use craft_application::services::{IdleWatchView, MessageOrigin, PeerEntry, SendMessage};
use craft_domain::ids::{ItemId, SessionId};
use craft_protocol::methods::{
    IdleWatch, PeerSession, Request, Response, SessionMessageSendResult,
    SessionNotifyWhenIdleResult, SessionPeersResult,
};

use super::Call;
use crate::error_map::not_implemented;
use crate::mapping::{HandlerResult, dom, enum_to_wire, wire};

pub(crate) fn handles(request: &Request) -> bool {
    matches!(
        request,
        Request::SessionPeers(_)
            | Request::SessionMessageSend(_)
            | Request::SessionNotifyWhenIdle(_)
    )
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let svc = &call.svc.messaging;
    Ok(match request {
        Request::SessionPeers(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let dir = svc.peers(&call.principal, &sid).await?;
            Response::SessionPeers(SessionPeersResult {
                own: peer(&dir.own)?,
                peers: dir.peers.iter().map(peer).collect::<HandlerResult<_>>()?,
                truncated: dir.truncated,
            })
        }
        Request::SessionMessageSend(p) => {
            let origin = match &p.session_id {
                Some(s) => MessageOrigin::Session(dom(s.as_str(), "session_id")?),
                None => MessageOrigin::User,
            };
            let reply_to: Option<ItemId> = p
                .reply_to
                .as_ref()
                .map(|r| dom(r.as_str(), "reply_to"))
                .transpose()?;
            // Retries are answered by the dispatcher's idempotency cache
            // (`I::Keyed`); the service needs no key of its own here.
            let sent = svc
                .send(
                    &call.principal,
                    SendMessage {
                        origin,
                        to: p.to,
                        body: p.body,
                        reply_to,
                        idempotency_key: None,
                        notify_when_idle: p.notify_when_idle,
                    },
                )
                .await?;
            Response::SessionMessageSend(SessionMessageSendResult {
                message_id: wire(&sent.message_id)?,
                recipient: peer(&sent.recipient)?,
                turn_id: wire(&sent.turn_id)?,
                outcome: enum_to_wire(&sent.outcome)?,
                queue_depth: sent.queue_depth,
                idle_watch: sent.idle_watch.as_ref().map(watch).transpose()?,
            })
        }
        Request::SessionNotifyWhenIdle(p) => {
            let sid: SessionId = dom(p.session_id.as_str(), "session_id")?;
            let w = svc
                .notify_when_idle(&call.principal, &sid, &p.target)
                .await?;
            Response::SessionNotifyWhenIdle(SessionNotifyWhenIdleResult { watch: watch(&w)? })
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not a messaging method").into());
        }
    })
}

fn peer(p: &PeerEntry) -> HandlerResult<PeerSession> {
    Ok(PeerSession {
        session_id: wire(&p.session_id)?,
        short_id: p.short_id.clone(),
        name: p.name.clone(),
        address: p.address(),
        status: enum_to_wire(&p.status)?,
        relation: p.relation.as_ref().map(enum_to_wire).transpose()?,
        parent_session_id: p.parent_session_id.as_ref().map(wire).transpose()?,
        started_at: p.started_at,
        last_activity_at: p.last_activity_at,
    })
}

fn watch(w: &IdleWatchView) -> HandlerResult<IdleWatch> {
    Ok(IdleWatch {
        watch_id: w.watch_id.clone(),
        subscriber_session_id: wire(&w.subscriber_session_id)?,
        target: peer(&w.target)?,
        expires_at: w.expires_at,
        created: w.created,
    })
}
