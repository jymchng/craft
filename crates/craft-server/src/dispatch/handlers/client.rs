//! `client.*`: hello, bye, presence.
//!
//! `client.hello` is callable before authentication, but a client entry
//! belongs to a user. A hello on an unauthenticated connection therefore
//! answers with the client id the entry **will** have (the id in
//! `resume_client_id`, or a fresh one) and the registration is completed by
//! [`register_pending_client`] as soon as `auth.authenticate` succeeds. A
//! hello on an already authenticated connection (bearer header) registers
//! immediately. Presence is informational: nothing here touches sessions,
//! attachments, turns or runtimes.

use std::collections::BTreeSet;

use craft_application::services::ServiceError;
use craft_domain::entities::{Client, ClientCapability, ClientType as DomainClientType};
use craft_domain::ids::{ClientId, UserId};
use craft_protocol::capabilities::{CapabilitySet, names};
use craft_protocol::dto::{ClientInfo, Presence, PresenceStatus};
use craft_protocol::ids::{
    ClientId as WireClientId, ConnectionId as WireConnectionId, SessionId as WireSessionId,
};
use craft_protocol::methods::{
    AuthRequirement, ClientHelloParams, ClientHelloResult, ClientListParams, ClientListResult,
    ClientUpdatePresenceResult, EmptyResult, Request, Response,
};
use craft_protocol::pagination::PageInfo;
use craft_protocol::version::{VersionRange, negotiate};
use serde_json::json;

use super::Call;
use crate::auth::AuthContext;
use crate::connection::{ClientEntry, ConnectionCtx, HelloState};
use crate::error_map::{authentication_error, not_implemented};
use crate::mapping::{HandlerResult, dom, enum_to_domain, wire};
use crate::state::{ServerShared, offered_features};

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    match request {
        Request::ClientHello(p) => hello(call, p).await,
        Request::ClientBye(_) => bye(call),
        Request::ClientList(p) => list(call, p).await,
        Request::ClientUpdatePresence(p) => {
            let hello = call.conn.hello().ok_or_else(|| {
                crate::error_map::validation_error("client", "send client.hello first")
            })?;
            let presence = call
                .shared
                .registry
                .set_status(call.conn.id(), p.status, call.shared.now())
                .ok_or_else(|| {
                    crate::error_map::validation_error(
                        "client",
                        &format!(
                            "client {} is not registered yet; authenticate first",
                            hello.client_id
                        ),
                    )
                })?;
            Ok(Response::ClientUpdatePresence(ClientUpdatePresenceResult {
                presence,
            }))
        }
        other => Err(not_implemented(other.method().as_str(), "not a client method").into()),
    }
}

/// Protocol capability names to the domain render capabilities.
fn render_capabilities(caps: &CapabilitySet) -> BTreeSet<ClientCapability> {
    let mut out = BTreeSet::new();
    for (name, cap) in [
        (names::MARKDOWN, ClientCapability::Markdown),
        (names::IMAGES, ClientCapability::Images),
        (names::RICH_DIFF, ClientCapability::Diffs),
        (names::TERMINAL, ClientCapability::Terminal),
        (names::NOTIFICATIONS, ClientCapability::Notifications),
        (names::INTERACTIVE_APPROVAL, ClientCapability::Approvals),
        (names::STREAMING, ClientCapability::Streaming),
    ] {
        if caps.contains(name) {
            out.insert(cap);
        }
    }
    out
}

/// The domain render capabilities of a connection's negotiated set.
pub(crate) fn domain_render_capabilities(caps: &CapabilitySet) -> BTreeSet<ClientCapability> {
    render_capabilities(caps)
}

async fn hello(call: &Call<'_>, p: ClientHelloParams) -> HandlerResult<Response> {
    let shared = call.shared;
    // 1. protocol version
    let version = negotiate(p.protocol, VersionRange::current())
        .map_err(craft_protocol::version::NegotiationError::into_rpc_error)?;
    // 2. capabilities
    let offered = offered_features();
    let missing: Vec<String> = p
        .required_server_capabilities
        .iter()
        .filter(|c| !offered.contains(c.as_str()))
        .map(|c| c.as_str().to_owned())
        .collect();
    if !missing.is_empty() {
        return Err(craft_protocol::jsonrpc::RpcError::from_kind(
            craft_protocol::error::ErrorKind::UnsupportedCapability,
            "the server does not offer a capability the client requires",
        )
        .with_details(json!({ "capability": missing[0], "missing": missing }))
        .into());
    }
    let negotiated = p.capabilities.intersection(&offered);
    // 3. identity of the entry
    let client_id: ClientId = match &p.resume_client_id {
        Some(id) => dom(id.as_str(), "resume_client_id")?,
        None => ClientId::new(),
    };
    let state = HelloState {
        client_id,
        connection_id: call.conn.id().to_owned(),
        protocol: version,
        capabilities: negotiated.clone(),
        info: p.client.clone(),
        registered: false,
        resume: p.resume_client_id.is_some(),
    };
    call.conn.set_hello(Some(state));
    if let Some(auth) = call.conn.auth() {
        register_pending_client(shared, call.conn, &auth).await?;
    }
    let credential_types: Vec<String> = [
        call.conn
            .peer()
            .local_owner_eligible
            .then_some("local_owner"),
        Some("api_token"),
    ]
    .into_iter()
    .flatten()
    .map(str::to_owned)
    .collect();
    Ok(Response::ClientHello(ClientHelloResult {
        client_id: wire::<WireClientId>(&client_id)?,
        connection_id: wire::<WireConnectionId>(&call.conn.id())?,
        protocol_version: version,
        capabilities: negotiated,
        server: shared.server_capabilities(),
        auth: AuthRequirement {
            required: true,
            credential_types,
        },
    }))
}

/// Completes the registration of a client whose hello preceded authentication
/// (or registers a hello on an authenticated connection). Idempotent.
pub(crate) async fn register_pending_client(
    shared: &ServerShared,
    conn: &ConnectionCtx,
    auth: &AuthContext,
) -> HandlerResult<()> {
    let Some(mut hello) = conn.hello() else {
        return Ok(());
    };
    if hello.registered {
        return Ok(());
    }
    let ports = &shared.services.ctx.ports;
    let now = shared.now();
    let client_type: DomainClientType =
        enum_to_domain(&hello.info.client_type, "client_type").unwrap_or(DomainClientType::Sdk);
    let render = render_capabilities(&hello.capabilities);
    let existing = if hello.resume {
        ports.clients.get(&hello.client_id).await.ok()
    } else {
        None
    };
    let mut client = match existing {
        // Resuming: only the owner may take over an entry.
        Some(c) if c.user_id == auth.user_id => c,
        Some(_) => {
            return Err(ServiceError::not_found("client", hello.client_id).into());
        }
        None => Client::new(
            auth.user_id,
            client_type,
            hello.info.version.clone(),
            hello.protocol.get(),
            render.clone(),
            now,
        )?,
    };
    client.id = hello.client_id;
    client.client_type = client_type;
    client.client_version = hello.info.version.clone();
    client.protocol_version = hello.protocol.get();
    client.capabilities = render;
    client.last_seen_at = now;
    ports.clients.put(client.clone()).await?;
    hello.registered = true;
    conn.set_hello(Some(hello.clone()));
    shared.registry.register(ClientEntry {
        ctx: conn.clone(),
        client_id: hello.client_id,
        user_id: auth.user_id,
        info: hello.info,
        status: PresenceStatus::Active,
        connected_at: now,
        last_seen: now,
        attached: BTreeSet::new(),
        token_id: auth.token_id.clone(),
    });
    Ok(())
}

fn bye(call: &Call<'_>) -> HandlerResult<Response> {
    // Deregister presence. Sessions, attachments, turns and runtimes are
    // untouched: a client leaving never stops anything (PRD 6.5).
    call.shared.registry.remove(call.conn.id());
    call.conn.set_hello(None);
    Ok(Response::ClientBye(EmptyResult {}))
}

async fn list(call: &Call<'_>, p: ClientListParams) -> HandlerResult<Response> {
    let shared = call.shared;
    let Some(auth) = &call.auth else {
        return Err(authentication_error("not_authenticated").into());
    };
    let mut items: Vec<Presence> = Vec::new();
    match p.session_id {
        Some(session) => {
            let sid = dom(session.as_str(), "session_id")?;
            let presence = call.svc.attachments.presence(&call.principal, &sid).await?;
            for pr in presence {
                let live = shared
                    .registry
                    .of_user(&pr.user_id)
                    .into_iter()
                    .find(|e| e.client_id == pr.client_id);
                let connected = live.is_some();
                if !connected && !p.include_disconnected {
                    continue;
                }
                let info = match &live {
                    Some(e) => e.info.clone(),
                    None => {
                        let c = shared
                            .services
                            .ctx
                            .ports
                            .clients
                            .get(&pr.client_id)
                            .await
                            .ok();
                        ClientInfo {
                            client_type: c
                                .as_ref()
                                .and_then(|c| crate::mapping::enum_to_wire(&c.client_type).ok())
                                .unwrap_or(craft_protocol::dto::ClientType::Unknown),
                            name: None,
                            version: c.map(|c| c.client_version).unwrap_or_default(),
                        }
                    }
                };
                items.push(Presence {
                    client_id: wire::<WireClientId>(&pr.client_id)?,
                    user_id: wire::<craft_protocol::ids::UserId>(&pr.user_id).ok(),
                    info,
                    status: if connected {
                        live.map_or(PresenceStatus::Active, |e| e.status)
                    } else {
                        PresenceStatus::Disconnected
                    },
                    attached_session_ids: vec![wire::<WireSessionId>(&sid)?],
                    last_seen_at: pr.last_seen_at,
                });
            }
        }
        None => {
            items = shared
                .registry
                .of_user(&auth.user_id)
                .iter()
                .filter_map(ClientEntry::presence)
                .collect();
        }
    }
    let _ = UserId::new; // keep the domain id import used on all cfgs
    Ok(Response::ClientList(ClientListResult {
        items,
        page: PageInfo::default(),
    }))
}
