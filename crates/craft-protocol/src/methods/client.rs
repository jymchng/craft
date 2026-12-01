//! `client.*` methods: registration, capability negotiation and presence.

use serde::{Deserialize, Serialize};

use crate::capabilities::{CapabilitySet, ServerCapabilities};
use crate::dto::{ClientInfo, Presence, PresenceStatus};
use crate::ids::{ClientId, ConnectionId, SessionId};
use crate::pagination::{PageInfo, PageRequest};
use crate::version::{ProtocolVersion, VersionRange};

/// Params of `client.hello`: the first call on every connection.
///
/// The server negotiates the protocol version ([`crate::version::negotiate`])
/// and the capability set (intersection), registers the client in the client
/// registry and answers with [`ClientHelloResult`]. Failure to negotiate yields
/// `-32011 unsupported_protocol_version` or `-32009 unsupported_capability`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientHelloParams {
    /// Client self-description.
    pub client: ClientInfo,
    /// Protocol versions the client can speak.
    pub protocol: VersionRange,
    /// Capabilities the client supports.
    #[serde(default)]
    pub capabilities: CapabilitySet,
    /// Server capabilities the client cannot work without; the server fails
    /// the hello with `unsupported_capability` if any is missing.
    #[serde(default, skip_serializing_if = "CapabilitySet::is_empty")]
    pub required_server_capabilities: CapabilitySet,
    /// Reuse the identity of a previous registration after a reconnect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_client_id: Option<ClientId>,
}

/// How the client must authenticate next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthRequirement {
    /// Whether `auth.authenticate` must succeed before other methods work.
    pub required: bool,
    /// Accepted credential types (`local_owner`, `api_token`, `session`).
    #[serde(default)]
    pub credential_types: Vec<String>,
}

/// Result of `client.hello`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientHelloResult {
    /// Registered client id.
    pub client_id: ClientId,
    /// Transport connection id.
    pub connection_id: ConnectionId,
    /// The agreed protocol version; the client SHOULD stamp it into
    /// `meta.protocol_version` of later requests.
    pub protocol_version: ProtocolVersion,
    /// The negotiated capability set: client ∩ server. The server only sends
    /// rich content and server-initiated requests this set covers.
    pub capabilities: CapabilitySet,
    /// Full server capabilities and limits.
    pub server: ServerCapabilities,
    /// Authentication requirements.
    pub auth: AuthRequirement,
}

/// Params of `client.bye`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientByeParams {
    /// Optional reason, for diagnostics only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Params of `client.list` (presence).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientListParams {
    /// Restrict to clients attached to this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Include recently disconnected clients.
    #[serde(default)]
    pub include_disconnected: bool,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `client.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientListResult {
    /// Presence records.
    pub items: Vec<Presence>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `client.update_presence`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientUpdatePresenceParams {
    /// New status for the calling client. Informational only: presence never
    /// controls execution lifecycle.
    pub status: PresenceStatus,
}

/// Result of `client.update_presence`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientUpdatePresenceResult {
    /// Updated presence.
    pub presence: Presence,
}
