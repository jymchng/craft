//! Namespace handlers.
//!
//! One module per protocol namespace. Every module exposes
//! `pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response>`
//! and answers only the methods of its namespace; the dispatcher has already
//! authenticated the caller, checked the access requirement and the negotiated
//! capability, and resolved the idempotency key. Handlers translate between the
//! wire DTOs and the application services (through [`crate::mapping`]) and
//! must not contain business rules: those live in `craft-application`.
//!
//! Handlers must be cancel-safe: the dispatcher drops the future when the
//! client sends `$/cancelRequest`.

use std::sync::Arc;

use craft_application::services::{Principal, Services};
use craft_domain::ids::CorrelationId;
use craft_protocol::jsonrpc::{RequestId, RequestMeta};
use craft_protocol::methods::{Request, Response};

use crate::auth::AuthContext;
use crate::connection::ConnectionCtx;
use crate::mapping::HandlerResult;
use crate::state::ServerShared;

mod agent;
mod auth;
mod background;
mod checkpoint;
mod client;
mod controls;
mod diagnostics;
mod event;
mod execution;
mod hub;
mod instructions;
mod invocation;
mod item;
mod memory;
mod messaging;
mod permission;
mod process;
mod profile;
mod project;
mod replay;
mod rewind;
mod runtime;
mod session;
mod skill;
mod system;
mod trace;
mod transcript;
mod turn;
mod unsupported;
mod workspace;

pub(crate) use client::domain_render_capabilities;

/// Everything a handler may use for one request.
#[derive(Debug)]
pub struct Call<'a> {
    /// Shared server state.
    pub shared: &'a Arc<ServerShared>,
    /// The application services.
    pub svc: &'a Services,
    /// The connection the request arrived on.
    pub conn: &'a ConnectionCtx,
    /// The application principal for this request (user, client, grants).
    pub principal: Principal,
    /// The authenticated identity (`None` only for public methods).
    pub auth: Option<AuthContext>,
    /// Request metadata (idempotency key, correlation id).
    pub meta: &'a RequestMeta,
    /// The correlation id events caused by this request carry.
    pub correlation: CorrelationId,
    /// The JSON-RPC request id.
    pub request_id: &'a RequestId,
}

/// Routes a typed request to its namespace handler.
pub(crate) async fn route(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    // Session controls, catalog and workspace views share one module across
    // the `session`, `workspace`, `provider` and `model` namespaces.
    if controls::handles(&request) {
        return controls::handle(call, request).await;
    }
    // Agent-hub capabilities span the `feed`, `hub` and `session` namespaces.
    if hub::handles(&request) {
        return hub::handle(call, request).await;
    }
    if matches!(
        request,
        Request::MonitorList(_) | Request::MonitorStop(_) | Request::ToolBackground(_)
    ) {
        return background::handle(call, request).await;
    }
    if messaging::handles(&request) {
        return messaging::handle(call, request).await;
    }
    // Configuration profiles span the `profile` and `session` namespaces.
    if profile::handles(&request) {
        return profile::handle(call, request).await;
    }
    match request.method().namespace() {
        "system" => system::handle(call, request).await,
        "auth" => auth::handle(call, request).await,
        "client" => client::handle(call, request).await,
        "project" => project::handle(call, request).await,
        "workspace" => workspace::handle(call, request).await,
        "session"
            if matches!(
                request,
                Request::SessionRewind(_) | Request::SessionCheckpointsList(_)
            ) =>
        {
            rewind::handle(call, request).await
        }
        "session" => session::handle(call, request).await,
        "files" => rewind::handle(call, request).await,
        "turn" => turn::handle(call, request).await,
        "item" => item::handle(call, request).await,
        "permission" => permission::handle(call, request).await,
        "runtime" => runtime::handle(call, request).await,
        "agent" => agent::handle(call, request).await,
        "process" => process::handle(call, request).await,
        "event" => event::handle(call, request).await,
        "diagnostics" => diagnostics::handle(call, request).await,
        "transcript" => transcript::handle(call, request).await,
        "execution" => execution::handle(call, request).await,
        "provider_invocation" | "tool_invocation" => invocation::handle(call, request).await,
        "checkpoint" => checkpoint::handle(call, request).await,
        "skill" => skill::handle(call, request).await,
        "instructions" => instructions::handle(call, request).await,
        "replay" => replay::handle(call, request).await,
        "trace" | "span" => trace::handle(call, request).await,
        "memory" => memory::handle(call, request).await,
        _ => unsupported::handle(call, request).await,
    }
}
