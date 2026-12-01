use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::default_schema_version;
use crate::capabilities::CapabilitySet;
use crate::ids::{ClientId, ConnectionId, SessionId, UserId};
use crate::version::ProtocolVersion;

wire_enum!(
    /// Kind of client (PRD §10.2).
    ClientType {
        /// Terminal UI.
        Tui => "tui",
        /// Web application.
        Web => "web",
        /// Mobile application.
        Mobile => "mobile",
        /// Desktop application.
        Desktop => "desktop",
        /// IDE integration.
        Ide => "ide",
        /// Command-line interface.
        Cli => "cli",
        /// Third-party SDK consumer.
        Sdk => "sdk",
        /// Automation or CI.
        Automation => "automation",
    }
);

/// Self-description a client sends in `client.hello`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientInfo {
    /// Kind of client.
    pub client_type: ClientType,
    /// Product name, for example `craft-tui`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Client software version.
    pub version: String,
}

/// A registered client (PRD §10.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Client {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Client id (`cli_...`).
    pub id: ClientId,
    /// Authenticated user, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<UserId>,
    /// Client self-description.
    pub info: ClientInfo,
    /// Negotiated protocol version.
    pub protocol_version: ProtocolVersion,
    /// Negotiated capabilities.
    pub capabilities: CapabilitySet,
    /// Current connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<ConnectionId>,
    /// Connection time.
    pub connected_at: DateTime<Utc>,
    /// Last activity.
    pub last_seen_at: DateTime<Utc>,
}

wire_enum!(
    /// Informational presence state. Presence never controls execution lifecycle.
    PresenceStatus {
        /// Connected and recently active.
        Active => "active",
        /// Connected but idle.
        Idle => "idle",
        /// Not currently connected.
        Disconnected => "disconnected",
    }
);

/// Presence of one client (PRD §10.5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Presence {
    /// Client.
    pub client_id: ClientId,
    /// User, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<UserId>,
    /// Client self-description.
    pub info: ClientInfo,
    /// State.
    pub status: PresenceStatus,
    /// Sessions this client is attached to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attached_session_ids: Vec<SessionId>,
    /// Last activity.
    pub last_seen_at: DateTime<Utc>,
}
