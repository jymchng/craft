//! JSON-RPC request dispatch.
//!
//! [`Dispatcher::handle`] is the single entry point of every transport. For one
//! request it:
//!
//! 1. refuses new work while the server drains (`unavailable`,
//!    `details.reason = "serverShuttingDown"`);
//! 2. applies the per-connection rate limit and concurrency limit;
//! 3. parses the typed request (`-32601`, `-32602`) and checks the negotiated
//!    protocol version in `meta`;
//! 4. enforces authentication, the method's access requirement (admin, and
//!    session access for session-addressed methods, before any service runs),
//!    the negotiated capability and the matching principal grant;
//! 5. answers methods without a backing service with the structured
//!    not-implemented error ([`crate::status`]);
//! 6. applies idempotency to `keyed` methods;
//! 7. runs the namespace handler, racing it against `$/cancelRequest`;
//! 8. maps failures to protocol errors, echoes the correlation id, records
//!    metrics and a tracing span.

pub mod handlers;
mod idempotency;

use std::sync::Arc;
use std::time::Instant;

use craft_application::services::Principal;
use craft_domain::authz::Operation;
use craft_domain::ids::{CorrelationId as DomainCorrelationId, SessionId as DomainSessionId};
use craft_protocol::capabilities::require_capability;
use craft_protocol::ids::CorrelationId;
use craft_protocol::jsonrpc::{
    self, RequestId, RequestMeta, Response, ResponseMeta, RpcError,
};
use craft_protocol::methods::{AccessRequirement, Idempotency, Method, Request};
use craft_protocol::version::{ProtocolVersion, VersionRange};
use serde_json::Value;
use tracing::Instrument;

use crate::auth::AuthContext;
use crate::connection::ConnectionCtx;
use crate::error_map::{
    ErrorContext, authentication_error, authorization_error, internal_error, not_implemented,
    rate_limited_error, service_error_to_rpc, unavailable_error,
};
use crate::mapping::HandlerError;
use crate::state::ServerShared;
use crate::status::{Status, method_status};

pub use handlers::Call;
use idempotency::{IdemOutcome, begin as idem_begin};

/// Dispatches JSON-RPC requests to the namespace handlers.
#[derive(Debug, Clone)]
pub struct Dispatcher {
    shared: Arc<ServerShared>,
}

impl Dispatcher {
    /// A dispatcher over `shared`.
    #[must_use]
    pub fn new(shared: Arc<ServerShared>) -> Self {
        Self { shared }
    }

    /// The shared server state.
    #[must_use]
    pub fn shared(&self) -> &Arc<ServerShared> {
        &self.shared
    }

    /// Handles one request on `conn` and returns the response to send.
    ///
    /// Never panics on malformed input and never returns without a response.
    pub async fn handle(&self, conn: &ConnectionCtx, request: jsonrpc::Request) -> Response {
        let started = Instant::now();
        let id = request.id.clone();
        let meta = request.meta.clone().unwrap_or_default();
        let correlation = Correlation::new(&meta);
        let method_name = request.method.clone();
        let metric_method = Method::ALL
            .iter()
            .find(|m| m.as_str() == method_name)
            .map_or("unknown", |m| m.as_str());
        let session_hint = request
            .params
            .as_ref()
            .and_then(|p| p.get("session_id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let span = tracing::info_span!(
            "request",
            component = "server",
            method = metric_method,
            session_id = session_hint.as_deref().unwrap_or(""),
            correlation_id = %correlation.wire,
            connection_id = conn.id(),
        );
        let _guard = self.shared.lifecycle.enter();
        let outcome = self
            .run(conn, &request, &meta, &correlation, session_hint.as_deref())
            .instrument(span)
            .await;
        let (response, status) = match outcome {
            Ok((value, replay)) => {
                let meta = ResponseMeta {
                    correlation_id: correlation.wire_id(),
                    idempotent_replay: replay,
                };
                (Response::success(id, value).with_meta(meta), "ok".to_owned())
            }
            Err(err) => {
                let status = err.kind().default_code_label();
                let err = ensure_correlation(err, &correlation);
                let meta = ResponseMeta {
                    correlation_id: correlation.wire_id(),
                    idempotent_replay: false,
                };
                (Response::failure(id, err).with_meta(meta), status)
            }
        };
        self.shared
            .metrics
            .request(metric_method, &status, started.elapsed());
        response
    }

    async fn run(
        &self,
        conn: &ConnectionCtx,
        request: &jsonrpc::Request,
        meta: &RequestMeta,
        correlation: &Correlation,
        session_hint: Option<&str>,
    ) -> Result<(Value, bool), RpcError> {
        let shared = &self.shared;
        if shared.lifecycle.is_draining() {
            return Err(unavailable_error("serverShuttingDown", 1000));
        }
        if let Err(wait) = conn.check_rate() {
            return Err(rate_limited_error(
                "requests_per_second",
                u64::try_from(wait.as_millis()).unwrap_or(u64::MAX).max(1),
            ));
        }
        let Some(_slot) = conn.try_acquire_slot() else {
            return Err(rate_limited_error("concurrent_requests", 50));
        };
        let Some(cancel) = conn.begin_request(&request.id) else {
            return Err(RpcError::invalid_request(
                "a request with this id is already in flight",
            ));
        };
        let result = tokio::select! {
            r = self.run_checked(conn, request, meta, correlation, session_hint) => r,
            () = cancel.cancelled() => Err(cancelled_error()),
        };
        conn.finish_request(&request.id);
        result
    }

    async fn run_checked(
        &self,
        conn: &ConnectionCtx,
        request: &jsonrpc::Request,
        meta: &RequestMeta,
        correlation: &Correlation,
        session_hint: Option<&str>,
    ) -> Result<(Value, bool), RpcError> {
        let shared = &self.shared;
        // The method is resolved from its name first so that authentication
        // is decided before the params are looked at: an unauthenticated
        // caller learns nothing about parameter schemas.
        let method: Method = request.method.parse()?;
        check_protocol_version(conn, meta)?;

        // ---- authentication ------------------------------------------------
        let spec = method.spec();
        let auth = self.authenticated(conn, spec.requires_auth()).await?;
        let typed = Request::from_jsonrpc(request)?;
        // ---- access requirement (admin) ---------------------------------------
        if spec.access == AccessRequirement::Admin && !auth.as_ref().is_some_and(AuthContext::is_admin) {
            return Err(authorization_error("admin"));
        }
        // ---- backing service ----------------------------------------------------
        if let Status::NotYet(reason) = method_status(method) {
            return Err(not_implemented(method.as_str(), reason));
        }
        // ---- capability and grant ---------------------------------------------------
        if let Some(cap) = method.required_capability() {
            if conn.hello().is_none() {
                return Err(RpcError::from_kind(
                    craft_protocol::error::ErrorKind::UnsupportedCapability,
                    format!("`{method}` needs a client.hello that negotiates `{cap}`"),
                )
                .with_details(serde_json::json!({
                    "capability": cap, "missing": [cap], "method": method.as_str()
                })));
            }
            require_capability(method, &conn.capabilities())?;
            if !auth.as_ref().is_some_and(|a| a.has_grant(cap)) {
                return Err(authorization_error(cap));
            }
        }

        // ---- principal ------------------------------------------------------------
        let hello = conn.hello();
        let client = hello.as_ref().map(|h| h.client_id);
        let principal: Principal = match &auth {
            Some(a) => a.principal(client, Some(correlation.domain)),
            None => Principal::user(craft_domain::ids::UserId::new())
                .with_correlation(correlation.domain),
        };
        // Session-addressed methods: check access before any service runs.
        if let (Some(op), Some(sid)) = (required_operation(spec.access), session_hint)
            && auth.is_some()
            && let Ok(sid) = sid.parse::<DomainSessionId>()
        {
            shared
                .services
                .ctx
                .authorize_session(&principal, &sid, op)
                .await
                .map_err(|e| service_error_to_rpc(&e, error_ctx(correlation, session_hint)))?;
        }

        let call = Call {
            shared,
            svc: &shared.services,
            conn,
            principal,
            auth: auth.clone(),
            meta,
            correlation: correlation.domain,
            request_id: &request.id,
        };

        // ---- idempotency + handler ---------------------------------------------------
        let run_handler = || async {
            let response = handlers::route(&call, typed.clone())
                .await
                .map_err(|e| handler_error(e, correlation, session_hint))?;
            response
                .to_value()
                .map_err(|e| internal_error(&e.to_string(), Some(&correlation.wire)))
        };
        let keyed = spec.idempotency == Idempotency::Keyed;
        match (keyed, meta.idempotency_key.as_ref(), auth.as_ref()) {
            (true, Some(key), Some(auth)) => {
                let params = request.params.clone().unwrap_or(Value::Null);
                match idem_begin(shared, auth, method, key.as_str(), &params).await? {
                    IdemOutcome::Replay(value) => Ok((value, true)),
                    IdemOutcome::Proceed(claim) => match run_handler().await {
                        Ok(value) => {
                            claim.complete(shared, &value).await;
                            Ok((value, false))
                        }
                        Err(e) => {
                            claim.abandon(shared).await;
                            Err(e)
                        }
                    },
                }
            }
            _ => run_handler().await.map(|v| (v, false)),
        }
    }

    /// Resolves the identity for a request: the connection's authenticated
    /// identity (re-validated against revocation) or, for public methods,
    /// none.
    async fn authenticated(
        &self,
        conn: &ConnectionCtx,
        required: bool,
    ) -> Result<Option<AuthContext>, RpcError> {
        let shared = &self.shared;
        let Some(auth) = conn.auth() else {
            if required {
                return Err(authentication_error("not_authenticated"));
            }
            return Ok(None);
        };
        if let Some(token_id) = &auth.token_id
            && !shared.tokens.is_active(token_id, shared.now()).await
        {
            conn.set_auth(None);
            conn.close(crate::connection::CloseReason::CredentialRevoked);
            shared.audit.failure(
                &format!("{:?}", conn.transport()),
                &conn.peer().description,
                "token_inactive",
            );
            shared.metrics.auth_failure("token_inactive");
            if required {
                return Err(authentication_error("credential_revoked"));
            }
            return Ok(None);
        }
        Ok(Some(auth))
    }
}

fn error_ctx<'a>(c: &'a Correlation, session: Option<&'a str>) -> ErrorContext<'a> {
    ErrorContext {
        session_id: session,
        correlation_id: Some(&c.wire),
    }
}

fn handler_error(err: HandlerError, c: &Correlation, session: Option<&str>) -> RpcError {
    match err {
        HandlerError::Service(e) => service_error_to_rpc(&e, error_ctx(c, session)),
        HandlerError::Rpc(e) => e,
    }
}

fn ensure_correlation(err: RpcError, c: &Correlation) -> RpcError {
    match err.error_data() {
        Some(d) if d.correlation_id.is_some() => err,
        _ => match c.wire_id() {
            Some(id) => err.with_correlation_id(id),
            None => err,
        },
    }
}

fn cancelled_error() -> RpcError {
    RpcError::from_kind(
        craft_protocol::error::ErrorKind::Cancelled,
        "the request was cancelled",
    )
}

/// The session operation a method's access requirement maps to.
fn required_operation(access: AccessRequirement) -> Option<Operation> {
    match access {
        AccessRequirement::Observer => Some(Operation::Get),
        AccessRequirement::Editor => Some(Operation::SubmitInput),
        AccessRequirement::Approver => Some(Operation::ResolveApproval),
        AccessRequirement::Owner => Some(Operation::Delete),
        AccessRequirement::Public | AccessRequirement::Authenticated | AccessRequirement::Admin => None,
    }
}

fn check_protocol_version(conn: &ConnectionCtx, meta: &RequestMeta) -> Result<(), RpcError> {
    let Some(claimed) = meta.protocol_version else {
        return Ok(());
    };
    let expected: Option<ProtocolVersion> = conn.hello().map(|h| h.protocol);
    let ok = match expected {
        Some(v) => v == claimed,
        None => VersionRange::current().contains(claimed),
    };
    if ok {
        return Ok(());
    }
    Err(RpcError::from_kind(
        craft_protocol::error::ErrorKind::UnsupportedProtocolVersion,
        format!(
            "request claims protocol version {} but the connection speaks {}",
            claimed.get(),
            expected.map_or_else(|| "none yet".to_owned(), |v| v.get().to_string())
        ),
    )
    .with_details(serde_json::json!({
        "claimed": claimed.get(),
        "negotiated": expected.map(ProtocolVersion::get),
        "server": { "min": VersionRange::current().min().get(), "max": VersionRange::current().max().get() },
        "hint": "send client.hello and use the negotiated protocol version",
    })))
}

/// The correlation id of one request: the client's token (echoed verbatim) and
/// the domain id attached to events.
#[derive(Debug, Clone)]
pub(crate) struct Correlation {
    pub wire: String,
    pub domain: DomainCorrelationId,
}

impl Correlation {
    fn new(meta: &RequestMeta) -> Self {
        let client = meta.correlation_id.as_ref().map(|c| c.as_str().to_owned());
        let parsed = client
            .as_deref()
            .and_then(|c| c.parse::<DomainCorrelationId>().ok());
        let domain = parsed.unwrap_or_default();
        Self {
            wire: client.unwrap_or_else(|| domain.to_string()),
            domain,
        }
    }

    fn wire_id(&self) -> Option<CorrelationId> {
        CorrelationId::new(self.wire.clone()).ok()
    }
}

trait KindLabel {
    fn default_code_label(self) -> String;
}

impl KindLabel for craft_protocol::error::ErrorKind {
    fn default_code_label(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown".to_owned())
    }
}

/// Helper for handlers that need the request id type.
pub(crate) type RequestIdRef<'a> = &'a RequestId;
