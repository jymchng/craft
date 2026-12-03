//! Configuration profiles (ADR 0031): named partial configurations a session
//! can start from (`profile.list`, `profile` on `session.create`,
//! `session.set_profile`).
//!
//! A *configuration* profile is not an *agent* profile
//! (`configuration.agent_profile`). A session records the configuration
//! profile it was started from as `configuration.profile`; the profile's
//! values are copied into the session when it is applied.

use serde::{Deserialize, Serialize};

wire_enum!(
    /// Where a key of a configuration profile takes effect.
    ConfigProfileKeyScope {
        /// Applied to each session that uses the profile
        /// (`agent.default_provider`, `agent.default_model`,
        /// `agent.default_reasoning_effort`, `permissions.default_mode`).
        Session => "session",
        /// Applied in the client process started with the profile (`tui.*`).
        Client => "client",
        /// Applied only when the daemon itself starts with the profile;
        /// ignored for a session.
        Daemon => "daemon",
    }
);

/// One key a configuration profile sets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigProfileKeyInfo {
    /// Dotted path, for example `agent.default_model`.
    pub key: String,
    /// Where it takes effect.
    pub scope: ConfigProfileKeyScope,
}

/// A configuration layer that contributed to a profile's definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigProfileSourceInfo {
    /// Layer: `system`, `user`, `project`, `workspace`, ... Clients must
    /// accept unknown values.
    pub layer: String,
    /// File path on the daemon's host, or another description of the source.
    pub source: String,
}

/// A configuration profile, as listed by `profile.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigProfileInfo {
    /// Name (`[A-Za-z0-9_-]{1,64}`).
    pub name: String,
    /// The profile's `description`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Every layer that contributed, lowest first.
    #[serde(default)]
    pub sources: Vec<ConfigProfileSourceInfo>,
    /// The keys it sets, sorted.
    #[serde(default)]
    pub keys: Vec<ConfigProfileKeyInfo>,
    /// Daemon-scoped keys, ignored when the profile is used for one session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored_keys: Vec<String>,
    /// Validation findings. A profile with problems cannot be applied.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
}
