//! [`ConfigProfileCatalog`]: the configuration profiles (ADR 0031) a session
//! can start from, as the control plane sees them (`profile.list`,
//! `profile` on `session.create`, `session.set_profile`). Implemented by the
//! composition root over `craft-config`.
//!
//! A *configuration* profile is a named partial configuration; it is not an
//! *agent* profile (`SessionConfig::agent_profile`). Only its session-scoped
//! values reach a session ([`ProfileSessionValues`]); they are materialised on
//! the session when the profile is applied, so later edits of the profile
//! never change a running session.
//!
//! Workspace paths are local paths of the daemon's host: the project and
//! workspace files of the session's workspace (`.craft/config.toml`,
//! `.craft/workspace.toml`) can refine a profile, under the untrusted
//! repository rules.

use std::fmt::Debug;
use std::path::Path;

use async_trait::async_trait;
use craft_domain::entities::{PermissionMode, ReasoningEffort};
use craft_domain::names::{ModelId, ProviderId};

use super::PortResult;

/// Where a key of a profile takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConfigProfileKeyScope {
    /// Applied to each session that uses the profile.
    Session,
    /// Applied in the client process started with the profile (`tui.*`).
    Client,
    /// Applied only when the daemon itself starts with the profile.
    Daemon,
}

impl ConfigProfileKeyScope {
    /// Stable lowercase name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Client => "client",
            Self::Daemon => "daemon",
        }
    }
}

/// One key a profile sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigProfileKey {
    /// Dotted path, e.g. `agent.default_model`.
    pub key: String,
    /// Where it takes effect.
    pub scope: ConfigProfileKeyScope,
}

/// A configuration layer that contributed to a profile's definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigProfileSource {
    /// Layer name (`system`, `user`, `project`, `workspace`, ...).
    pub layer: String,
    /// File path or another description of the source.
    pub source: String,
}

/// One defined profile, as listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigProfileSummary {
    /// Name (`[A-Za-z0-9_-]{1,64}`).
    pub name: String,
    /// The profile's `description`.
    pub description: Option<String>,
    /// Every layer that contributed, lowest first.
    pub sources: Vec<ConfigProfileSource>,
    /// The keys it sets, sorted.
    pub keys: Vec<ConfigProfileKey>,
    /// Daemon-scoped keys: ignored when the profile is used for one session.
    pub ignored_keys: Vec<String>,
    /// Validation findings, rendered for people (`path: message`). A profile
    /// with problems cannot be applied.
    pub problems: Vec<String>,
}

/// Result of [`ConfigProfileCatalog::list`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigProfileListing {
    /// Profiles, sorted by name.
    pub items: Vec<ConfigProfileSummary>,
    /// The daemon's own selection (`craft-daemon --profile`, its
    /// `CRAFT_PROFILE`, then `default_profile`): what a session that names no
    /// profile gets.
    pub default_profile: Option<String>,
}

/// The session-scoped values a profile contributes: those it sets and that
/// no environment variable or command-line override of the daemon beats.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileSessionValues {
    /// `agent.default_provider`.
    pub provider: Option<ProviderId>,
    /// `agent.default_model`.
    pub model: Option<ModelId>,
    /// `agent.default_reasoning_effort`.
    pub reasoning_effort: Option<ReasoningEffort>,
    /// `permissions.default_mode`.
    pub permission_mode: Option<PermissionMode>,
}

impl ProfileSessionValues {
    /// Whether nothing is set.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Result of [`ConfigProfileCatalog::resolve`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigProfileResolution {
    /// The profile exists and can be applied.
    Resolved(ProfileSessionValues),
    /// No profile of that name is defined.
    Unknown {
        /// The names that exist, sorted.
        available: Vec<String>,
    },
    /// The profile exists but has problems (rendered for people).
    Invalid {
        /// The findings.
        problems: Vec<String>,
    },
}

/// What a session that names no profile starts with. Taken from the daemon's
/// configuration as it was loaded at start, so a broken profile file never
/// affects such sessions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionProfileDefaults {
    /// The daemon's own selection, recorded as the session's profile.
    pub profile: Option<String>,
    /// The session-scoped values of that profile.
    pub values: ProfileSessionValues,
    /// The daemon configuration's `agent.default_reasoning_effort` and
    /// `permissions.default_mode`: used for sessions (with or without a
    /// profile) that end up without a value of their own. Provider and model
    /// are never set here: the daemon's defaults for those apply when a turn
    /// runs, as they always did.
    pub base: ProfileSessionValues,
}

/// The configuration profiles.
#[async_trait]
pub trait ConfigProfileCatalog: Send + Sync + Debug {
    /// Every profile defined for `workspace` (the daemon's own files only
    /// when `None`). Reads the files again, so edits show up without a
    /// restart.
    async fn list(&self, workspace: Option<&Path>) -> PortResult<ConfigProfileListing>;

    /// Resolve the profile `name` for a session in `workspace`. `name` has
    /// been validated against the name pattern; implementations never join it
    /// into a path. A file that cannot be read or parsed is an error.
    async fn resolve(
        &self,
        workspace: Option<&Path>,
        name: &str,
    ) -> PortResult<ConfigProfileResolution>;

    /// What a session that names no profile gets (no I/O).
    fn defaults(&self) -> SessionProfileDefaults;
}
