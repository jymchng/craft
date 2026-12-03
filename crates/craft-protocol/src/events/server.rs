//! Server-initiated requests and notifications.
//!
//! The server may send JSON-RPC *requests* to a client (PRD §9.1, §9.5). They
//! are an **optimization over durable state, never the source of truth**:
//!
//! * `permission.request` asks the attached client to decide an approval
//!   interactively. The durable approval record is created first and published
//!   as `permission.requested`; any attached approver can decide it with
//!   `permission.approve` / `permission.reject` instead. The first atomic
//!   decision wins; other responses receive a `session_conflict` error.
//! * If the client does not answer, disconnects, or lacks the
//!   `interactive_approval` capability, the approval simply stays `pending`
//!   (and eventually `expired`, never silently approved).
//! * The server cancels an outstanding server request with the
//!   [`METHOD_CANCEL_REQUEST`] notification when it becomes moot.
//!
//! Server requests are only sent to clients whose negotiated capabilities
//! include [`ServerRequest::required_capability`].

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{EventBatch, StreamNotifyParams};
use crate::capabilities::names;
use crate::dto::{ApprovalRequest, ApprovalScope, DecisionKind, Presence};
use crate::ids::{ItemId, SessionId};
use crate::jsonrpc::{Notification, Request, RequestId, RpcError};

/// Server-to-client request: ask for an approval decision.
pub const METHOD_PERMISSION_REQUEST: &str = "permission.request";
/// Server-to-client request: ask the user for free-form input.
pub const METHOD_INPUT_REQUEST: &str = "input.request";
/// Server-to-client request: liveness probe.
pub const METHOD_PING: &str = "client.ping";
/// Notification (either direction): cancel an in-flight request by id.
pub const METHOD_CANCEL_REQUEST: &str = "$/cancelRequest";
/// Server-to-client notification: presence change.
pub const METHOD_PRESENCE_NOTIFY: &str = "presence.notify";

/// Params of `permission.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionRequestParams {
    /// The durable approval request.
    pub approval: ApprovalRequest,
}

/// Result of `permission.request`; equivalent to `permission.approve` /
/// `permission.reject`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRequestResult {
    /// Decision.
    pub decision: DecisionKind,
    /// How long it applies.
    #[serde(default = "default_scope")]
    pub scope: ApprovalScope,
    /// Optional justification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

fn default_scope() -> ApprovalScope {
    ApprovalScope::Once
}

/// Params of `input.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputRequestParams {
    /// Session needing input.
    pub session_id: SessionId,
    /// The question or prompt.
    pub prompt: String,
    /// The item that represents the question in the conversation, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<ItemId>,
}

/// Result of `input.request`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputRequestResult {
    /// The user's answer; absent when `cancelled`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// True when the user dismissed the prompt.
    #[serde(default)]
    pub cancelled: bool,
}

/// Params of [`METHOD_CANCEL_REQUEST`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelRequestParams {
    /// Id of the request to cancel.
    pub id: RequestId,
    /// Optional reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Params of [`METHOD_PRESENCE_NOTIFY`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresenceNotifyParams {
    /// Session whose presence changed, when scoped to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Updated presence record.
    pub presence: Presence,
}

/// A typed server-initiated request.
// Built and consumed immediately, never stored in bulk.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum ServerRequest {
    /// `permission.request`
    PermissionRequest(PermissionRequestParams),
    /// `input.request`
    InputRequest(InputRequestParams),
    /// `client.ping`
    Ping,
}

impl ServerRequest {
    /// The JSON-RPC method name.
    #[must_use]
    pub const fn method(&self) -> &'static str {
        match self {
            Self::PermissionRequest(_) => METHOD_PERMISSION_REQUEST,
            Self::InputRequest(_) => METHOD_INPUT_REQUEST,
            Self::Ping => METHOD_PING,
        }
    }

    /// Capability a client must have negotiated to receive this request.
    #[must_use]
    pub const fn required_capability(&self) -> Option<&'static str> {
        match self {
            Self::PermissionRequest(_) => Some(names::INTERACTIVE_APPROVAL),
            Self::InputRequest(_) => Some(names::MESSAGE_INPUT),
            Self::Ping => None,
        }
    }

    /// Parses a raw server request.
    ///
    /// # Errors
    ///
    /// `-32601` for unknown methods, `-32602` for invalid params.
    pub fn parse(method: &str, params: Option<Value>) -> Result<Self, RpcError> {
        let params = params.unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        let invalid = |e: serde_json::Error| {
            RpcError::invalid_params(format!("invalid params for `{method}`: {e}"))
        };
        match method {
            METHOD_PERMISSION_REQUEST => serde_json::from_value(params)
                .map(Self::PermissionRequest)
                .map_err(invalid),
            METHOD_INPUT_REQUEST => serde_json::from_value(params)
                .map(Self::InputRequest)
                .map_err(invalid),
            METHOD_PING => Ok(Self::Ping),
            other => Err(RpcError::method_not_found(other)),
        }
    }

    /// Builds the JSON-RPC request envelope.
    #[must_use]
    pub fn into_request(self, id: impl Into<RequestId>) -> Request {
        let method = self.method();
        let params = match self {
            Self::PermissionRequest(p) => serde_json::to_value(p).ok(),
            Self::InputRequest(p) => serde_json::to_value(p).ok(),
            Self::Ping => Some(Value::Object(serde_json::Map::new())),
        };
        Request::new(id, method, params)
    }
}

/// A typed server-to-client notification.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerNotification {
    /// `event.notify`
    Event(EventBatch),
    /// `stream.notify`: live-only stream updates (never replayed).
    Stream(StreamNotifyParams),
    /// `presence.notify`
    Presence(PresenceNotifyParams),
    /// `$/cancelRequest`
    CancelRequest(CancelRequestParams),
    /// `feed.notify`: daemon-wide feed batches (only after `feed.subscribe`).
    Feed(super::FeedBatch),
}

impl ServerNotification {
    /// The JSON-RPC method name.
    #[must_use]
    pub const fn method(&self) -> &'static str {
        match self {
            Self::Event(_) => super::METHOD_EVENT_NOTIFY,
            Self::Stream(_) => super::METHOD_STREAM_NOTIFY,
            Self::Presence(_) => METHOD_PRESENCE_NOTIFY,
            Self::CancelRequest(_) => METHOD_CANCEL_REQUEST,
            Self::Feed(_) => super::METHOD_FEED_NOTIFY,
        }
    }

    /// Capability a client must have negotiated to receive this notification.
    #[must_use]
    pub const fn required_capability(&self) -> Option<&'static str> {
        match self {
            Self::Event(_) => Some(names::SESSION_SUBSCRIBE),
            Self::Stream(_) => Some(names::STREAMING),
            Self::Presence(_) | Self::CancelRequest(_) | Self::Feed(_) => None,
        }
    }

    /// Parses a raw notification. Unknown methods return `Ok(None)`: receivers
    /// MUST ignore notifications they do not understand.
    ///
    /// # Errors
    ///
    /// `-32602` when a *known* notification has invalid params.
    pub fn parse(method: &str, params: Option<Value>) -> Result<Option<Self>, RpcError> {
        let params = params.unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        let invalid = |e: serde_json::Error| {
            RpcError::invalid_params(format!("invalid params for `{method}`: {e}"))
        };
        Ok(Some(match method {
            super::METHOD_EVENT_NOTIFY => {
                Self::Event(serde_json::from_value(params).map_err(invalid)?)
            }
            super::METHOD_STREAM_NOTIFY => {
                Self::Stream(serde_json::from_value(params).map_err(invalid)?)
            }
            METHOD_PRESENCE_NOTIFY => {
                Self::Presence(serde_json::from_value(params).map_err(invalid)?)
            }
            METHOD_CANCEL_REQUEST => {
                Self::CancelRequest(serde_json::from_value(params).map_err(invalid)?)
            }
            super::METHOD_FEED_NOTIFY => {
                Self::Feed(serde_json::from_value(params).map_err(invalid)?)
            }
            _ => return Ok(None),
        }))
    }

    /// Builds the JSON-RPC notification envelope.
    #[must_use]
    pub fn into_notification(self) -> Notification {
        let method = self.method();
        let params = match self {
            Self::Event(p) => serde_json::to_value(p).ok(),
            Self::Stream(p) => serde_json::to_value(p).ok(),
            Self::Presence(p) => serde_json::to_value(p).ok(),
            Self::CancelRequest(p) => serde_json::to_value(p).ok(),
            Self::Feed(p) => serde_json::to_value(p).ok(),
        };
        Notification::new(method, params)
    }
}
