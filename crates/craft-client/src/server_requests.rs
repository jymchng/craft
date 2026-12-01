//! Handlers for server-initiated requests.
//!
//! The server may call the client (`docs/api/events.md`, "Server-initiated
//! requests"):
//!
//! | Method | Needs capability | Handler method |
//! |---|---|---|
//! | `permission.request` | `interactive_approval` | [`ServerRequestHandler::permission_request`] |
//! | `input.request` | `message.input` | [`ServerRequestHandler::input_request`] |
//! | `client.ping` | none | answered by the SDK itself |
//!
//! Rules enforced by the SDK:
//!
//! * A handler is **never invoked** for a request whose capability was not
//!   negotiated; the SDK answers `-32009 unsupported_capability` itself.
//! * Requests without a registered handler are answered with an error; an
//!   approval is never implied.
//! * A handler that runs longer than `server_request_timeout`, or whose
//!   request the server cancels with `$/cancelRequest`, is dropped and the
//!   request is answered with a `cancelled` error.
//! * At most `max_server_requests` handlers run concurrently; extra requests
//!   get `-32013 unavailable`.
//!
//! Presence notifications (`presence.notify`) are informational and exposed as
//! a stream by [`Client::presence`](crate::Client::presence).

use async_trait::async_trait;
use craft_protocol::error::ErrorKind;
use craft_protocol::events::{
    InputRequestParams, InputRequestResult, METHOD_INPUT_REQUEST, METHOD_PERMISSION_REQUEST,
    PermissionRequestParams, PermissionRequestResult,
};
use craft_protocol::jsonrpc::{RequestId, RpcError};
use tokio_util::sync::CancellationToken;

/// Context passed to every handler invocation.
#[derive(Debug, Clone)]
pub struct ServerRequestContext {
    id: RequestId,
    cancelled: CancellationToken,
}

impl ServerRequestContext {
    pub(crate) fn new(id: RequestId, cancelled: CancellationToken) -> Self {
        Self { id, cancelled }
    }

    /// The server's request id.
    #[must_use]
    pub fn request_id(&self) -> &RequestId {
        &self.id
    }

    /// Resolves when the server cancelled the request, the deadline passed or
    /// the connection closed. Long-running handlers should select on it.
    pub async fn cancelled(&self) {
        self.cancelled.cancelled().await;
    }

    /// Non-blocking check of [`Self::cancelled`].
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.is_cancelled()
    }
}

/// Answers server-initiated requests. Every method has a default that rejects
/// the request, so implement only what the client supports.
///
/// ```
/// use async_trait::async_trait;
/// use craft_client::{ServerRequestContext, ServerRequestHandler};
/// use craft_protocol::dto::{ApprovalScope, DecisionKind};
/// use craft_protocol::events::{PermissionRequestParams, PermissionRequestResult};
/// use craft_protocol::jsonrpc::RpcError;
///
/// struct AlwaysReject;
///
/// #[async_trait]
/// impl ServerRequestHandler for AlwaysReject {
///     async fn permission_request(
///         &self,
///         _params: PermissionRequestParams,
///         _ctx: &ServerRequestContext,
///     ) -> Result<PermissionRequestResult, RpcError> {
///         Ok(PermissionRequestResult {
///             decision: DecisionKind::Reject,
///             scope: ApprovalScope::Once,
///             comment: Some("not interactive".into()),
///         })
///     }
/// }
/// ```
#[async_trait]
pub trait ServerRequestHandler: Send + Sync + 'static {
    /// Decide an approval interactively (`permission.request`).
    ///
    /// Return the decision, or an error to leave the durable approval pending.
    async fn permission_request(
        &self,
        params: PermissionRequestParams,
        ctx: &ServerRequestContext,
    ) -> Result<PermissionRequestResult, RpcError> {
        let _ = (params, ctx);
        Err(RpcError::method_not_found(METHOD_PERMISSION_REQUEST))
    }

    /// Ask the user for free-form input (`input.request`).
    async fn input_request(
        &self,
        params: InputRequestParams,
        ctx: &ServerRequestContext,
    ) -> Result<InputRequestResult, RpcError> {
        let _ = (params, ctx);
        Err(RpcError::method_not_found(METHOD_INPUT_REQUEST))
    }
}

pub(crate) fn no_handler_error(method: &str) -> RpcError {
    RpcError::method_not_found(method)
}

pub(crate) fn capability_not_negotiated(method: &str, capability: &str) -> RpcError {
    RpcError::from_kind(
        ErrorKind::UnsupportedCapability,
        format!(
            "`{method}` needs the `{capability}` capability, which this client did not negotiate"
        ),
    )
    .with_details(serde_json::json!({ "capability": capability, "missing": [capability] }))
}

pub(crate) fn overloaded_error() -> RpcError {
    RpcError::from_kind(
        ErrorKind::Unavailable,
        "too many concurrent server requests",
    )
}

pub(crate) fn cancelled_error(reason: &str) -> RpcError {
    RpcError::from_kind(ErrorKind::Cancelled, reason.to_owned())
}
