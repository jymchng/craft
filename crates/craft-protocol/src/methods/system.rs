//! `system.*` methods.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::capabilities::ServerCapabilities;
use crate::dto::Health;
use crate::version::{ProtocolVersion, VersionRange};

/// Result of `system.health`. Intentionally minimal: it is callable before
/// authentication and must not leak internal detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemHealthResult {
    /// Coarse health.
    pub status: Health,
    /// Seconds since the daemon started.
    pub uptime_secs: u64,
}

/// Result of `system.info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemInfoResult {
    /// Product name, normally `craft`.
    pub server_name: String,
    /// Server software version.
    pub server_version: String,
    /// Stable identifier of this daemon instance (changes on restart).
    pub instance_id: String,
    /// Daemon start time.
    pub started_at: DateTime<Utc>,
    /// Operating system and architecture, for example `linux-x86_64`.
    pub platform: String,
    /// Supported protocol versions.
    pub protocol: VersionRange,
}

/// Result of `system.version`. Callable before authentication so a client can
/// check compatibility early; `client.hello` performs the binding negotiation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemVersionResult {
    /// Server software version.
    pub server_version: String,
    /// Supported protocol versions.
    pub protocol: VersionRange,
    /// The server's preferred (newest) protocol version.
    pub current_protocol_version: ProtocolVersion,
}

/// Result of `system.capabilities`.
pub type SystemCapabilitiesResult = ServerCapabilities;

wire_enum!(
    /// How `system.shutdown` treats running work.
    ShutdownMode {
        /// Stop accepting new work, let active turns reach a safe point, persist
        /// state, then exit within the grace period.
        Graceful => "graceful",
        /// Persist state and exit immediately; active runtimes are recovered on
        /// the next start.
        Immediate => "immediate",
    }
);

/// Params of `system.shutdown`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemShutdownParams {
    /// Shutdown mode (default `graceful`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ShutdownMode>,
    /// Deadline for graceful completion in milliseconds; the server enforces
    /// an upper bound and never waits forever.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_period_ms: Option<u64>,
}

/// Result of `system.shutdown`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemShutdownResult {
    /// True when shutdown has been initiated.
    pub accepted: bool,
    /// The grace period that will be enforced, in milliseconds.
    pub grace_period_ms: u64,
}
