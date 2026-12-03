//! Protocol versioning and negotiation.
//!
//! craft has three independent version axes:
//!
//! | Axis | Type | Meaning |
//! |---|---|---|
//! | **Protocol version** | [`ProtocolVersion`] | Integer major version of the request/response/notification contract. Bumped only for breaking changes. |
//! | **Schema version** | `schema_version: u32` on DTOs and events | Version of one payload schema (e.g. an event type). Additive changes do not bump it. |
//! | **Capabilities** | [`crate::capabilities`] | Open-ended feature flags for additive evolution without version bumps. |
//!
//! # Compatibility policy (summary)
//!
//! The full policy lives in `docs/api/compatibility.md`.
//!
//! * **Additive changes are not breaking** and do not change the protocol
//!   version: new methods, new optional request fields, new response fields,
//!   new event types, new enum values on `Unknown`-tolerant enums, new
//!   capabilities, new error kinds. Receivers MUST ignore unknown fields and
//!   MUST tolerate unknown event types and enum values.
//! * **Breaking changes** (removing/renaming a method or field, changing a
//!   type, tightening validation, changing semantics) require a new protocol
//!   version. A server SHOULD keep supporting the previous protocol version
//!   for at least **two minor releases / six months** after introducing the
//!   next one, whichever is longer, advertising it in its [`VersionRange`].
//! * **Deprecation**: a feature is first marked deprecated in the docs and in
//!   [`crate::capabilities::ServerCapabilities::deprecations`], keeps working
//!   for the whole deprecation window, and is removed only with a protocol
//!   version bump.
//! * **Negotiation** picks the *highest* version both sides support
//!   ([`negotiate`]).
//!
//! ```
//! use craft_protocol::version::{negotiate, ProtocolVersion, VersionRange, PROTOCOL_VERSION};
//!
//! let server = VersionRange::new(ProtocolVersion::new(1), ProtocolVersion::new(3)).unwrap();
//! let client = VersionRange::new(ProtocolVersion::new(2), ProtocolVersion::new(5)).unwrap();
//! assert_eq!(negotiate(client, server).unwrap(), ProtocolVersion::new(3));
//!
//! let too_new = VersionRange::new(ProtocolVersion::new(4), ProtocolVersion::new(5)).unwrap();
//! assert!(negotiate(too_new, server).is_err());
//! assert_eq!(PROTOCOL_VERSION.get(), 1);
//! ```

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{ErrorData, ErrorKind};
use crate::jsonrpc::RpcError;

/// Integer protocol version, serialized as a bare JSON integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProtocolVersion(u32);

impl ProtocolVersion {
    /// Wraps a version number.
    #[must_use]
    pub const fn new(version: u32) -> Self {
        Self(version)
    }

    /// The numeric value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl std::fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The protocol version implemented by this crate.
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::new(1);

/// The oldest protocol version this crate's server-side helpers still accept.
pub const MIN_SUPPORTED_PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::new(1);

/// Schema version of [`crate::events::EventEnvelope`] payload conventions in this
/// crate release. Individual event types carry their own `schema_version`.
pub const EVENT_SCHEMA_VERSION: u32 = 1;

/// Schema version stamped on DTOs defined in this crate release.
pub const DTO_SCHEMA_VERSION: u32 = 1;

/// Inclusive range of protocol versions supported by one peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "RawRange")]
pub struct VersionRange {
    min: ProtocolVersion,
    max: ProtocolVersion,
}

#[derive(Serialize, Deserialize)]
struct RawRange {
    min: ProtocolVersion,
    max: ProtocolVersion,
}

impl TryFrom<RawRange> for VersionRange {
    type Error = String;
    fn try_from(raw: RawRange) -> Result<Self, Self::Error> {
        Self::new(raw.min, raw.max).map_err(|e| e.to_string())
    }
}

/// `min > max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid version range: min {min} is greater than max {max}")]
pub struct InvalidRange {
    /// The offending minimum.
    pub min: ProtocolVersion,
    /// The offending maximum.
    pub max: ProtocolVersion,
}

impl VersionRange {
    /// Creates a range.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidRange`] if `min > max`.
    pub fn new(min: ProtocolVersion, max: ProtocolVersion) -> Result<Self, InvalidRange> {
        if min > max {
            Err(InvalidRange { min, max })
        } else {
            Ok(Self { min, max })
        }
    }

    /// A range containing exactly one version.
    #[must_use]
    pub const fn exact(version: ProtocolVersion) -> Self {
        Self {
            min: version,
            max: version,
        }
    }

    /// The range supported by this crate: `[MIN_SUPPORTED_PROTOCOL_VERSION, PROTOCOL_VERSION]`.
    #[must_use]
    pub const fn current() -> Self {
        Self {
            min: MIN_SUPPORTED_PROTOCOL_VERSION,
            max: PROTOCOL_VERSION,
        }
    }

    /// Lowest supported version.
    #[must_use]
    pub const fn min(&self) -> ProtocolVersion {
        self.min
    }

    /// Highest supported version.
    #[must_use]
    pub const fn max(&self) -> ProtocolVersion {
        self.max
    }

    /// Whether `version` lies in the range.
    #[must_use]
    pub fn contains(&self, version: ProtocolVersion) -> bool {
        self.min <= version && version <= self.max
    }
}

/// Why negotiation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NegotiationError {
    /// The client's newest version is older than the server's oldest.
    #[error(
        "client protocol versions {client_min}..={client_max} are older than the server's minimum {server_min}; upgrade the client"
    )]
    ClientTooOld {
        /// Client range minimum.
        client_min: ProtocolVersion,
        /// Client range maximum.
        client_max: ProtocolVersion,
        /// Server range minimum.
        server_min: ProtocolVersion,
        /// Server range maximum.
        server_max: ProtocolVersion,
    },
    /// The client's oldest version is newer than the server's newest.
    #[error(
        "client protocol versions {client_min}..={client_max} are newer than the server's maximum {server_max}; upgrade the server"
    )]
    ClientTooNew {
        /// Client range minimum.
        client_min: ProtocolVersion,
        /// Client range maximum.
        client_max: ProtocolVersion,
        /// Server range minimum.
        server_min: ProtocolVersion,
        /// Server range maximum.
        server_max: ProtocolVersion,
    },
}

impl NegotiationError {
    /// Converts into the structured `-32011` error returned by `client.hello`.
    /// `details` lists both ranges so the client can render an actionable message.
    #[must_use]
    pub fn into_rpc_error(self) -> RpcError {
        let (client_min, client_max, server_min, server_max) = match self {
            Self::ClientTooOld {
                client_min,
                client_max,
                server_min,
                server_max,
            }
            | Self::ClientTooNew {
                client_min,
                client_max,
                server_min,
                server_max,
            } => (client_min, client_max, server_min, server_max),
        };
        let hint = match self {
            Self::ClientTooOld { .. } => "upgrade_client",
            Self::ClientTooNew { .. } => "upgrade_server",
        };
        RpcError::from_kind(ErrorKind::UnsupportedProtocolVersion, self.to_string())
            .with_error_data(
                &ErrorData::new(ErrorKind::UnsupportedProtocolVersion)
                    .with_retryable(false)
                    .with_details(json!({
                        "client": { "min": client_min, "max": client_max },
                        "server": { "min": server_min, "max": server_max },
                        "hint": hint,
                    })),
            )
    }
}

/// Picks the highest protocol version supported by both peers.
///
/// # Errors
///
/// [`NegotiationError::ClientTooOld`] / [`NegotiationError::ClientTooNew`] when
/// the ranges do not overlap.
pub fn negotiate(
    client: VersionRange,
    server: VersionRange,
) -> Result<ProtocolVersion, NegotiationError> {
    let lo = client.min.max(server.min);
    let hi = client.max.min(server.max);
    if lo <= hi {
        return Ok(hi);
    }
    let (client_min, client_max, server_min, server_max) =
        (client.min, client.max, server.min, server.max);
    if client_max < server_min {
        Err(NegotiationError::ClientTooOld {
            client_min,
            client_max,
            server_min,
            server_max,
        })
    } else {
        Err(NegotiationError::ClientTooNew {
            client_min,
            client_max,
            server_min,
            server_max,
        })
    }
}
