//! Configuration profiles (ADR 0031): named partial configurations,
//! `[profiles.<name>]`, that a user switches between.
//!
//! A *configuration* profile is not an *agent* profile. An agent profile
//! defines one agent type (prompt, tools, model) and lives in the runtime; a
//! configuration profile is a bundle of configuration keys and lives here.
//!
//! The [`crate::ConfigLoader`] collects the definitions from every layer,
//! picks the selected one, overlays it between the file layers and the
//! overrides, and reports the result as [`ConfigProfiles`].

use std::collections::BTreeMap;

use serde::Serialize;
use toml::{Table, Value};

use crate::diagnostic::{Diagnostic, Severity};
use crate::merge::Origin;
use crate::model::{PermissionModeSetting, ReasoningEffortSetting};

/// Environment variable naming the configuration profile of a process.
pub const PROFILE_ENV_VAR: &str = "CRAFT_PROFILE";

/// Top-level key naming the profile used when nothing else selects one.
pub const DEFAULT_PROFILE_KEY: &str = "default_profile";

/// Top-level table holding the definitions.
pub const PROFILES_KEY: &str = "profiles";

/// The one key that exists only inside a profile.
pub const PROFILE_DESCRIPTION_KEY: &str = "description";

/// Top-level keys that may not appear inside a profile.
pub const PROFILE_FORBIDDEN_KEYS: &[&str] = &["config_version", DEFAULT_PROFILE_KEY, PROFILES_KEY];

/// Keys a profile applies to each session that uses it. Every other key is
/// client-scoped (`tui.*`) or daemon-scoped.
pub const SESSION_SCOPED_KEYS: &[&str] = &[
    "agent.default_provider",
    "agent.default_model",
    "agent.default_reasoning_effort",
    "permissions.default_mode",
];

/// Longest profile name.
pub const MAX_PROFILE_NAME_LEN: usize = 64;

/// Whether `name` is a valid profile name (`[A-Za-z0-9_-]{1,64}`).
#[must_use]
pub fn is_valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_PROFILE_NAME_LEN
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Where a key of a profile takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileKeyScope {
    /// Applied to each session that uses the profile.
    Session,
    /// Applied in the client process started with the profile (`tui.*`).
    Client,
    /// Applied only when the daemon itself starts with the profile.
    Daemon,
}

impl ProfileKeyScope {
    /// Stable lowercase name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Client => "client",
            Self::Daemon => "daemon",
        }
    }

    /// The scope of the dotted key `path`.
    #[must_use]
    pub fn of(path: &str) -> Self {
        if SESSION_SCOPED_KEYS.contains(&path) {
            Self::Session
        } else if path == "tui" || path.starts_with("tui.") {
            Self::Client
        } else {
            Self::Daemon
        }
    }
}

/// One key a profile sets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProfileKey {
    /// Dotted path, e.g. `agent.default_model`.
    pub path: String,
    /// Where it takes effect.
    pub scope: ProfileKeyScope,
}

/// The session-scoped values a profile contributes: those it sets and that no
/// environment variable or command-line override beats.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SessionProfileSettings {
    /// `agent.default_provider`.
    pub provider: Option<String>,
    /// `agent.default_model`.
    pub model: Option<String>,
    /// `agent.default_reasoning_effort`.
    pub reasoning_effort: Option<ReasoningEffortSetting>,
    /// `permissions.default_mode`.
    pub permission_mode: Option<PermissionModeSetting>,
}

impl SessionProfileSettings {
    /// Whether nothing is set.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// One defined configuration profile.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConfigProfile {
    /// Name.
    pub name: String,
    /// The profile's `description`.
    pub description: Option<String>,
    /// Every layer that contributed to the definition, lowest first.
    pub sources: Vec<Origin>,
    /// The keys it sets, sorted.
    pub keys: Vec<ProfileKey>,
    /// The session-scoped values it contributes (empty when it has errors).
    pub session: SessionProfileSettings,
    /// Findings of validating the configuration with this profile applied
    /// that the configuration without it does not have.
    pub problems: Vec<Diagnostic>,
}

impl ConfigProfile {
    /// Daemon-scoped keys: ignored when the profile is used for one session.
    pub fn daemon_keys(&self) -> impl Iterator<Item = &str> {
        self.keys
            .iter()
            .filter(|k| k.scope == ProfileKeyScope::Daemon)
            .map(|k| k.path.as_str())
    }

    /// Whether the profile cannot be used.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.problems.iter().any(|d| d.severity == Severity::Error)
    }
}

/// What selected the active profile, highest precedence first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileSelector {
    /// The caller ([`crate::ConfigLoader::with_profile`], `--profile`).
    Explicit,
    /// The `CRAFT_PROFILE` environment variable.
    Env,
    /// The `default_profile` key.
    DefaultKey,
}

impl ProfileSelector {
    /// How the selector is named in messages.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Explicit => "--profile",
            Self::Env => PROFILE_ENV_VAR,
            Self::DefaultKey => DEFAULT_PROFILE_KEY,
        }
    }
}

/// The profile in effect for a load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelectedProfile {
    /// Name.
    pub name: String,
    /// What selected it.
    pub by: ProfileSelector,
}

/// Every defined profile and the selected one.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ConfigProfiles {
    pub(crate) profiles: BTreeMap<String, ConfigProfile>,
    pub(crate) selected: Option<SelectedProfile>,
}

impl ConfigProfiles {
    /// The profile named `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&ConfigProfile> {
        self.profiles.get(name)
    }

    /// All profiles, by name.
    pub fn iter(&self) -> impl Iterator<Item = &ConfigProfile> {
        self.profiles.values()
    }

    /// The names, sorted.
    #[must_use]
    pub fn names(&self) -> Vec<&str> {
        self.profiles.keys().map(String::as_str).collect()
    }

    /// Number of profiles.
    #[must_use]
    pub fn len(&self) -> usize {
        self.profiles.len()
    }

    /// Whether none is defined.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    /// The profile in effect, when one was selected and exists.
    #[must_use]
    pub fn selected(&self) -> Option<&SelectedProfile> {
        self.selected.as_ref()
    }

    /// The message for an unknown profile name, listing what exists.
    #[must_use]
    pub fn unknown_message(&self, name: &str) -> String {
        unknown_message(name, &self.names())
    }
}

pub(crate) fn unknown_message(name: &str, available: &[&str]) -> String {
    if available.is_empty() {
        format!("unknown configuration profile `{name}`: no profiles are defined")
    } else {
        format!(
            "unknown configuration profile `{name}`; available: {}",
            available.join(", ")
        )
    }
}

/// The leaf keys of a profile table as dotted paths (arrays are leaves).
pub(crate) fn leaf_keys(table: &Table) -> Vec<ProfileKey> {
    fn walk(table: &Table, prefix: &str, out: &mut Vec<String>) {
        for (key, value) in table {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            match value {
                Value::Table(t) if !t.is_empty() => walk(t, &path, out),
                _ => out.push(path),
            }
        }
    }
    let mut paths = Vec::new();
    walk(table, "", &mut paths);
    paths.sort();
    paths
        .into_iter()
        .map(|path| ProfileKey {
            scope: ProfileKeyScope::of(&path),
            path,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_validated() {
        assert!(is_valid_profile_name("work"));
        assert!(is_valid_profile_name("local-models_2"));
        assert!(!is_valid_profile_name(""));
        assert!(!is_valid_profile_name("a b"));
        assert!(!is_valid_profile_name("../x"));
        assert!(!is_valid_profile_name(&"x".repeat(65)));
    }

    #[test]
    fn scopes() {
        assert_eq!(
            ProfileKeyScope::of("agent.default_model"),
            ProfileKeyScope::Session
        );
        assert_eq!(
            ProfileKeyScope::of("permissions.default_mode"),
            ProfileKeyScope::Session
        );
        assert_eq!(ProfileKeyScope::of("tui.theme"), ProfileKeyScope::Client);
        assert_eq!(ProfileKeyScope::of("server.port"), ProfileKeyScope::Daemon);
        assert_eq!(
            ProfileKeyScope::of("agent.delegation.max_depth"),
            ProfileKeyScope::Daemon
        );
    }

    #[test]
    fn leaf_keys_flatten_tables_and_keep_arrays() {
        let t: Table = toml::from_str(
            "[agent]\ndefault_model = \"m\"\n[execution]\nenv_passthrough = [\"A\"]\n[tui]\ntheme = \"dark\"\n",
        )
        .unwrap();
        let keys: Vec<(String, ProfileKeyScope)> = leaf_keys(&t)
            .into_iter()
            .map(|k| (k.path, k.scope))
            .collect();
        assert_eq!(
            keys,
            vec![
                ("agent.default_model".to_owned(), ProfileKeyScope::Session),
                (
                    "execution.env_passthrough".to_owned(),
                    ProfileKeyScope::Daemon
                ),
                ("tui.theme".to_owned(), ProfileKeyScope::Client),
            ]
        );
    }

    #[test]
    fn unknown_message_lists_names() {
        assert_eq!(
            unknown_message("x", &["fast", "work"]),
            "unknown configuration profile `x`; available: fast, work"
        );
        assert!(unknown_message("x", &[]).contains("no profiles are defined"));
    }
}
