//! [`AttachmentService`]: client registry, capability negotiation, session
//! attachments, acknowledgements and presence.
//!
//! **Presence is informational.** Attaching, detaching, losing a connection or
//! having *no* attachment at all never changes a session's status and never
//! stops, starts or terminates a runtime (PRD 01 §6.5; tested). Attachments
//! only record *who is watching* and *how far each client has read*
//! (`last_acknowledged_sequence`, monotonic and bounded by the session head).
//!
//! ## Capability negotiation
//!
//! A client says which protocol versions it speaks and what it can render
//! ([`ClientCapabilities`]); the server answers with the intersection
//! ([`Negotiated`]). The negotiated render set is stored on the [`Client`]
//! record and is what subscriptions use to skip event kinds a client cannot
//! display. These are generic service types; the protocol layer maps them onto
//! its own `hello` messages.

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use craft_domain::authz::{AccessLevel, Operation};
use craft_domain::entities::{Attachment, CapabilitySet, Client, ClientCapability, ClientType};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{SessionAttachedPayload, SessionDetachedPayload};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{AttachmentId, ClientId, ConnectionId, SessionId};
use craft_domain::sequence::Sequence;

use super::context::ServiceContext;
use super::error::{ErrorKind, ServiceError, ServiceResult};
use super::principal::Principal;
use crate::ports::{AppendOptions, PortError};

/// What a connecting client declares.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClientCapabilities {
    /// Rendering abilities.
    pub render: CapabilitySet,
    /// Named protocol features the client understands (e.g. `event_replay`).
    pub features: BTreeSet<String>,
}

/// What the server offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerCapabilities {
    /// Lowest protocol version served.
    pub protocol_min: u32,
    /// Highest protocol version served.
    pub protocol_max: u32,
    /// Capabilities the server can serve content for.
    pub render: CapabilitySet,
    /// Protocol features offered.
    pub features: BTreeSet<String>,
}

impl Default for ServerCapabilities {
    fn default() -> Self {
        Self {
            protocol_min: 1,
            protocol_max: 1,
            render: [
                ClientCapability::Markdown,
                ClientCapability::Images,
                ClientCapability::Diffs,
                ClientCapability::Terminal,
                ClientCapability::Notifications,
                ClientCapability::Approvals,
                ClientCapability::Streaming,
            ]
            .into_iter()
            .collect(),
            features: ["event_replay", "idempotent_commands", "ephemeral_streams"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        }
    }
}

/// The client's `hello`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientHello {
    /// Kind of client.
    pub client_type: ClientType,
    /// Client software version (1-64 chars).
    pub client_version: String,
    /// Lowest protocol version the client speaks.
    pub protocol_min: u32,
    /// Highest protocol version the client speaks.
    pub protocol_max: u32,
    /// Declared abilities.
    pub capabilities: ClientCapabilities,
    /// Reconnecting client: keep this id (must belong to the caller).
    pub existing_client_id: Option<ClientId>,
}

/// The agreed connection parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Negotiated {
    /// Protocol version both sides will use.
    pub protocol_version: u32,
    /// Render capabilities both sides support.
    pub render: CapabilitySet,
    /// Features both sides support.
    pub features: BTreeSet<String>,
    /// Client capabilities the server cannot serve (informational).
    pub unsupported_by_server: BTreeSet<ClientCapability>,
}

/// Outcome of [`AttachmentService::register_client`].
#[derive(Debug, Clone, PartialEq)]
pub struct Registration {
    /// The stored client record.
    pub client: Client,
    /// Agreed parameters.
    pub negotiated: Negotiated,
}

/// Parameters of [`AttachmentService::attach`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachRequest {
    /// Session to attach to.
    pub session_id: SessionId,
    /// The attaching client (registered earlier).
    pub client_id: ClientId,
    /// Ask for a lower access level than the caller holds (e.g. a read-only
    /// view). Default: the best level the caller holds.
    pub requested_access: Option<AccessLevel>,
    /// Explicit resume cursor; default: the client's last acknowledgement.
    pub resume_from: Option<Sequence>,
}

/// Outcome of [`AttachmentService::attach`].
#[derive(Debug, Clone, PartialEq)]
pub struct AttachResult {
    /// The (new or existing) connected attachment.
    pub attachment: Attachment,
    /// Subscribe `after_sequence` = this to continue without a gap.
    pub resume_after: Option<Sequence>,
    /// `false` when this client was already attached (idempotent re-attach).
    pub created: bool,
}

/// One connected client of a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Presence {
    /// Attachment id.
    pub attachment_id: AttachmentId,
    /// Client id.
    pub client_id: ClientId,
    /// User behind the client.
    pub user_id: craft_domain::ids::UserId,
    /// Access level of the attachment.
    pub access_level: AccessLevel,
    /// When the client attached.
    pub connected_at: DateTime<Utc>,
    /// Last activity.
    pub last_seen_at: DateTime<Utc>,
    /// How far the client has read.
    pub last_acknowledged_sequence: Option<Sequence>,
}

/// Client registry and attachment use cases.
#[derive(Debug, Clone)]
pub struct AttachmentService {
    ctx: Arc<ServiceContext>,
    server: ServerCapabilities,
}

impl AttachmentService {
    /// New service advertising [`ServerCapabilities::default`].
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self::with_capabilities(ctx, ServerCapabilities::default())
    }

    /// New service advertising `server`.
    #[must_use]
    pub fn with_capabilities(ctx: Arc<ServiceContext>, server: ServerCapabilities) -> Self {
        Self { ctx, server }
    }

    /// Negotiate and record a client.
    ///
    /// Fails with `unsupported_capability` when the version ranges do not
    /// overlap. With `existing_client_id` (a reconnect) the id is kept and the
    /// connection id, capabilities and timestamps are refreshed.
    pub async fn register_client(
        &self,
        principal: &Principal,
        hello: ClientHello,
    ) -> ServiceResult<Registration> {
        let cmd = self.ctx.command(principal, "client.hello");
        self.ctx
            .traced(&cmd, None, async {
                let negotiated = self.negotiate(&hello)?;
                let now = self.ctx.now();
                let client = match hello.existing_client_id {
                    Some(id) => {
                        let mut c = self.ctx.ports.clients.get(&id).await?;
                        if c.user_id != principal.user_id {
                            return Err(ServiceError::not_found("client", id));
                        }
                        c.client_type = hello.client_type;
                        c.client_version = hello.client_version;
                        c.protocol_version = negotiated.protocol_version;
                        c.capabilities = negotiated.render.clone();
                        c.connection_id = ConnectionId::new();
                        c.connected_at = now;
                        c.last_seen_at = now;
                        c
                    }
                    None => Client::new(
                        principal.user_id,
                        hello.client_type,
                        hello.client_version,
                        negotiated.protocol_version,
                        negotiated.render.clone(),
                        now,
                    )?,
                };
                self.ctx.ports.clients.put(client.clone()).await?;
                Ok(Registration { client, negotiated })
            })
            .await
    }

    fn negotiate(&self, hello: &ClientHello) -> ServiceResult<Negotiated> {
        let low = hello.protocol_min.max(self.server.protocol_min);
        let high = hello.protocol_max.min(self.server.protocol_max);
        if hello.protocol_min > hello.protocol_max || low > high {
            return Err(ServiceError::unsupported("no common protocol version")
                .with_detail("client_min", hello.protocol_min)
                .with_detail("client_max", hello.protocol_max)
                .with_detail("server_min", self.server.protocol_min)
                .with_detail("server_max", self.server.protocol_max));
        }
        let render: CapabilitySet = hello
            .capabilities
            .render
            .intersection(&self.server.render)
            .copied()
            .collect();
        let unsupported_by_server = hello
            .capabilities
            .render
            .difference(&self.server.render)
            .copied()
            .collect();
        let features = hello
            .capabilities
            .features
            .intersection(&self.server.features)
            .cloned()
            .collect();
        Ok(Negotiated {
            protocol_version: high,
            render,
            features,
            unsupported_by_server,
        })
    }

    /// Record that the client is alive (updates `last_seen_at`).
    pub async fn touch_client(
        &self,
        principal: &Principal,
        client_id: &ClientId,
    ) -> ServiceResult<()> {
        let c = self.ctx.ports.clients.get(client_id).await?;
        if c.user_id != principal.user_id {
            return Err(ServiceError::not_found("client", client_id));
        }
        self.ctx
            .ports
            .clients
            .touch(client_id, self.ctx.now())
            .await?;
        Ok(())
    }

    /// Attach a client to a session. Idempotent per `(session, client)`.
    ///
    /// The attachment never changes the session or its runtime. A
    /// `session.attached` event is appended for audit (idempotent key per
    /// attachment); the attachment row is written first so a crash in between
    /// loses at most the audit event.
    pub async fn attach(
        &self,
        principal: &Principal,
        req: AttachRequest,
    ) -> ServiceResult<AttachResult> {
        let cmd = self.ctx.command(principal, "session.attach");
        self.ctx
            .traced(&cmd, Some(req.session_id), async {
                if principal.client_id.is_some_and(|c| c != req.client_id) {
                    return Err(ServiceError::authorization(
                        Operation::Attach.as_str(),
                        "own client",
                    ));
                }
                let client = self.ctx.ports.clients.get(&req.client_id).await?;
                if client.user_id != principal.user_id {
                    return Err(ServiceError::not_found("client", req.client_id));
                }
                let (_, access) = self
                    .ctx
                    .authorize_session(principal, &req.session_id, Operation::Attach)
                    .await?;
                let level = match req.requested_access {
                    None => access.best_level(),
                    Some(l) if access.holds(l) || l == AccessLevel::Observer => Some(l),
                    Some(_) => {
                        return Err(ServiceError::authorization(
                            Operation::Attach.as_str(),
                            "requested access level",
                        ));
                    }
                }
                .ok_or_else(|| ServiceError::not_found("session", req.session_id))?;

                let history = self
                    .ctx
                    .ports
                    .attachments
                    .list_by_session(&req.session_id, false)
                    .await?;
                let previous_ack = history
                    .iter()
                    .filter(|a| a.client_id == req.client_id)
                    .filter_map(|a| a.last_acknowledged_sequence)
                    .max();
                let resume_after = req.resume_from.or(previous_ack);

                if let Some(existing) = self
                    .ctx
                    .ports
                    .attachments
                    .find_connected(&req.session_id, &req.client_id)
                    .await?
                {
                    return Ok(AttachResult {
                        resume_after: req.resume_from.or(existing.last_acknowledged_sequence),
                        attachment: existing,
                        created: false,
                    });
                }
                let attachment = Attachment::new(
                    req.session_id,
                    req.client_id,
                    principal.user_id,
                    client.connection_id,
                    level,
                    resume_after,
                    self.ctx.now(),
                );
                self.ctx
                    .ports
                    .attachments
                    .create(attachment.clone())
                    .await?;
                let ev = self.ctx.event(
                    &cmd,
                    req.session_id,
                    EventPayload::SessionAttached(SessionAttachedPayload {
                        attachment_id: attachment.id,
                        client_id: attachment.client_id,
                        user_id: attachment.user_id,
                        access_level: attachment.access_level,
                    }),
                )?;
                self.ctx
                    .ports
                    .events
                    .append(
                        &req.session_id,
                        vec![ev],
                        AppendOptions::idempotent(attach_key("attach", &attachment.id)?),
                    )
                    .await?;
                Ok(AttachResult {
                    attachment,
                    resume_after,
                    created: true,
                })
            })
            .await
    }

    /// Detach. Idempotent (`Ok(false)` when already detached). Detaching the
    /// last attachment **does not** stop the runtime or change the session.
    pub async fn detach(
        &self,
        principal: &Principal,
        attachment_id: &AttachmentId,
        reason: Option<&str>,
    ) -> ServiceResult<bool> {
        let att = self.ctx.ports.attachments.get(attachment_id).await?;
        let cmd = self.ctx.command(principal, "session.detach");
        self.ctx
            .traced(&cmd, Some(att.session_id), async {
                let (_, access) = self
                    .ctx
                    .authorize_session(principal, &att.session_id, Operation::Detach)
                    .await
                    .map_err(|e| masked(e, attachment_id))?;
                if att.user_id != principal.user_id && access.level_for(Operation::Delete).is_none()
                {
                    return Err(ServiceError::authorization(
                        Operation::Detach.as_str(),
                        "owner",
                    ));
                }
                let changed = self
                    .ctx
                    .ports
                    .attachments
                    .detach(attachment_id, self.ctx.now())
                    .await?;
                if changed {
                    let ev = self.ctx.event(
                        &cmd,
                        att.session_id,
                        EventPayload::SessionDetached(SessionDetachedPayload {
                            attachment_id: att.id,
                            client_id: att.client_id,
                            reason: reason.map(str::to_owned),
                        }),
                    )?;
                    self.ctx
                        .ports
                        .events
                        .append(
                            &att.session_id,
                            vec![ev],
                            AppendOptions::idempotent(attach_key("detach", &att.id)?),
                        )
                        .await?;
                }
                Ok(changed)
            })
            .await
    }

    /// Record how far a client has read. Monotonic (older acks are no-ops)
    /// and bounded (an ack beyond the session head is a validation error).
    /// Returns the attachment and whether the cursor advanced.
    pub async fn acknowledge(
        &self,
        principal: &Principal,
        attachment_id: &AttachmentId,
        sequence: Sequence,
    ) -> ServiceResult<(Attachment, bool)> {
        let att = self.ctx.ports.attachments.get(attachment_id).await?;
        if att.user_id != principal.user_id {
            return Err(ServiceError::not_found("attachment", attachment_id));
        }
        self.ctx
            .authorize_session(principal, &att.session_id, Operation::Subscribe)
            .await
            .map_err(|e| masked(e, attachment_id))?;
        match self
            .ctx
            .ports
            .attachments
            .acknowledge(attachment_id, sequence, self.ctx.now())
            .await
        {
            Ok(r) => Ok(r),
            Err(PortError::Constraint(m)) => Err(ServiceError::validation("sequence", m)),
            Err(e) => Err(e.into()),
        }
    }

    /// Connected clients of a session (informational).
    pub async fn presence(
        &self,
        principal: &Principal,
        session_id: &SessionId,
    ) -> ServiceResult<Vec<Presence>> {
        self.ctx
            .authorize_session(principal, session_id, Operation::Get)
            .await?;
        Ok(self
            .ctx
            .ports
            .attachments
            .list_by_session(session_id, true)
            .await?
            .into_iter()
            .map(|a| Presence {
                attachment_id: a.id,
                client_id: a.client_id,
                user_id: a.user_id,
                access_level: a.access_level,
                connected_at: a.connected_at,
                last_seen_at: a.last_seen_at,
                last_acknowledged_sequence: a.last_acknowledged_sequence,
            })
            .collect())
    }
}

fn attach_key(kind: &str, id: &AttachmentId) -> ServiceResult<IdempotencyKey> {
    Ok(IdempotencyKey::new(format!("{kind}:{id}"))?)
}

/// A caller without session access must not learn the attachment exists.
fn masked(e: ServiceError, id: &AttachmentId) -> ServiceError {
    if e.kind() == ErrorKind::NotFound {
        ServiceError::not_found("attachment", id)
    } else {
        e
    }
}
