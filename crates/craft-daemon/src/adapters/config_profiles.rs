//! [`ConfigProfileAdapter`]: the application's
//! [`ConfigProfileCatalog`] over the `craft-config` loader (ADR 0031).
//!
//! Every [`list`](ConfigProfileCatalog::list) and
//! [`resolve`](ConfigProfileCatalog::resolve) reads the files again: the
//! daemon's own files ([`ProfileSources`]), plus the project and workspace
//! files of the session's workspace (`.craft/config.toml`,
//! `.craft/workspace.toml`), which are untrusted, then the daemon's
//! environment snapshot and command-line overrides. Edits therefore apply
//! to the next `session.create` without a restart, and a broken file fails
//! only the requests that name a profile.
//!
//! [`defaults`](ConfigProfileCatalog::defaults) never reads a file: it is
//! the daemon's own selection and base defaults as they were at start.
//!
//! A requested name is matched against the definitions; it never becomes
//! part of a path (profile files are found by listing `profiles/`).

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use craft_application::ports::{
    ConfigProfileCatalog, ConfigProfileKey, ConfigProfileKeyScope, ConfigProfileListing,
    ConfigProfileResolution, ConfigProfileSource, ConfigProfileSummary, PortError, PortResult,
    ProfileSessionValues, SessionProfileDefaults,
};
use craft_config::{
    ConfigError, ConfigLoader, ConfigProfile, ConfigProfiles, CraftConfig, CraftPaths, Diagnostic,
    ENV_PREFIX, LayerKind, LoadOutcome, PermissionModeSetting, ProfileKeyScope,
    ReasoningEffortSetting, SessionProfileSettings, Severity,
};
use craft_domain::entities::{PermissionMode, ReasoningEffort};
use craft_domain::names::{ModelId, ProviderId};

/// Where the daemon reads configuration profiles from: the same inputs its
/// own configuration was loaded from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileSources {
    /// Configuration files, lowest layer first.
    pub files: Vec<(LayerKind, PathBuf)>,
    /// Directories of profile files (`<name>.toml`), user layer.
    pub profile_dirs: Vec<PathBuf>,
    /// The `CRAFT_*` environment of the daemon, taken at start.
    pub env: Vec<(String, String)>,
    /// `section.key=value` overrides of the daemon's command line.
    pub cli_overrides: Vec<String>,
    /// The daemon's own `--profile`.
    pub profile: Option<String>,
}

impl ProfileSources {
    /// The conventional sources: the system and user files, the user's
    /// `profiles/` directory and `env`.
    #[must_use]
    pub fn standard(paths: &CraftPaths, env: Vec<(String, String)>) -> Self {
        Self {
            files: vec![
                (LayerKind::System, paths.system_config_file()),
                (LayerKind::User, paths.user_config_file()),
            ],
            profile_dirs: vec![paths.config_dir().join("profiles")],
            env,
            ..Self::default()
        }
    }

    /// One configuration file in place of the system and user files
    /// (`craft-daemon --config`).
    #[must_use]
    pub fn file(path: PathBuf, env: Vec<(String, String)>) -> Self {
        Self {
            files: vec![(LayerKind::User, path)],
            env,
            ..Self::default()
        }
    }

    /// The `CRAFT_*` variables of the process environment.
    #[must_use]
    pub fn process_env() -> Vec<(String, String)> {
        std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .filter(|(k, _)| k.starts_with(ENV_PREFIX))
            .collect()
    }

    /// A loader over these sources plus the repository files of
    /// `workspace` (untrusted).
    #[must_use]
    pub fn loader(&self, workspace: Option<&Path>) -> ConfigLoader {
        let mut loader = ConfigLoader::new();
        for (layer, path) in &self.files {
            loader = loader.with_file(*layer, path.clone(), false);
        }
        for dir in &self.profile_dirs {
            loader = loader.with_profile_dir(LayerKind::User, dir.clone());
        }
        if let Some(w) = workspace {
            let craft = w.join(".craft");
            loader = loader
                .with_file(LayerKind::Project, craft.join("config.toml"), false)
                .with_file(LayerKind::Workspace, craft.join("workspace.toml"), false);
        }
        loader
            .with_env_vars(self.env.clone())
            .with_cli_overrides(self.cli_overrides.clone())
            .trust_repository_layers(false)
    }
}

/// See the module documentation.
#[derive(Debug, Clone)]
pub struct ConfigProfileAdapter {
    sources: ProfileSources,
    defaults: SessionProfileDefaults,
}

impl ConfigProfileAdapter {
    /// An adapter over `sources`. The daemon's selection is read from them
    /// once, now; the base defaults come from `config` (the configuration
    /// the daemon runs with). A selection that cannot be resolved here is
    /// left out (the daemon's own load already reported it).
    #[must_use]
    pub fn new(sources: ProfileSources, config: &CraftConfig) -> Self {
        let base = ProfileSessionValues {
            provider: None,
            model: None,
            reasoning_effort: config.agent.default_reasoning_effort.map(effort),
            permission_mode: config.permissions.default_mode.map(mode),
        };
        let mut defaults = SessionProfileDefaults {
            base,
            ..SessionProfileDefaults::default()
        };
        if let Ok(outcome) = sources
            .loader(None)
            .with_profile(sources.profile.clone())
            .load_outcome()
            && let Some(selected) = outcome.profiles.selected()
            && let Some(profile) = outcome.profiles.get(&selected.name)
            && !profile.has_errors()
            && let Ok(values) = session_values(&profile.session)
        {
            defaults.profile = Some(selected.name.clone());
            defaults.values = values;
        }
        Self { sources, defaults }
    }

    async fn load(&self, workspace: Option<&Path>, profile: Option<&str>) -> PortResult<Loaded> {
        let loader = self
            .sources
            .loader(workspace)
            .with_profile(profile.map(str::to_owned));
        // The loader reads files: keep it off the async workers.
        let outcome = tokio::task::spawn_blocking(move || loader.load_outcome())
            .await
            .map_err(|e| PortError::Other(format!("configuration loader failed: {e}")))?;
        match outcome {
            Ok(outcome) => Ok(Loaded::Outcome(Box::new(outcome))),
            Err(ConfigError::Io { path, message }) => Err(PortError::Unavailable(format!(
                "cannot read {path}: {message}"
            ))),
            Err(e) => Ok(Loaded::Broken(e.to_string())),
        }
    }
}

enum Loaded {
    Outcome(Box<LoadOutcome>),
    /// A file could not be parsed (or is too large).
    Broken(String),
}

fn effort(e: ReasoningEffortSetting) -> ReasoningEffort {
    match e {
        ReasoningEffortSetting::Minimal => ReasoningEffort::Minimal,
        ReasoningEffortSetting::Low => ReasoningEffort::Low,
        ReasoningEffortSetting::Medium => ReasoningEffort::Medium,
        ReasoningEffortSetting::High => ReasoningEffort::High,
    }
}

fn mode(m: PermissionModeSetting) -> PermissionMode {
    match m {
        PermissionModeSetting::Default => PermissionMode::Default,
        PermissionModeSetting::AcceptEdits => PermissionMode::AcceptEdits,
        PermissionModeSetting::Plan => PermissionMode::Plan,
        PermissionModeSetting::Bypass => PermissionMode::Bypass,
    }
}

fn session_values(s: &SessionProfileSettings) -> Result<ProfileSessionValues, String> {
    Ok(ProfileSessionValues {
        provider: s
            .provider
            .as_deref()
            .map(ProviderId::new)
            .transpose()
            .map_err(|e| format!("agent.default_provider: {}", e.message))?,
        model: s
            .model
            .as_deref()
            .map(ModelId::new)
            .transpose()
            .map_err(|e| format!("agent.default_model: {}", e.message))?,
        reasoning_effort: s.reasoning_effort.map(effort),
        permission_mode: s.permission_mode.map(mode),
    })
}

fn render(d: &Diagnostic) -> String {
    let level = match d.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "note",
    };
    format!("{level}: {}: {}", d.path, d.message)
}

const fn key_scope(s: ProfileKeyScope) -> ConfigProfileKeyScope {
    match s {
        ProfileKeyScope::Session => ConfigProfileKeyScope::Session,
        ProfileKeyScope::Client => ConfigProfileKeyScope::Client,
        ProfileKeyScope::Daemon => ConfigProfileKeyScope::Daemon,
    }
}

fn summary(p: &ConfigProfile) -> ConfigProfileSummary {
    ConfigProfileSummary {
        name: p.name.clone(),
        description: p.description.clone(),
        sources: p
            .sources
            .iter()
            .map(|o| ConfigProfileSource {
                layer: o.layer.as_str().to_owned(),
                source: o.source.clone(),
            })
            .collect(),
        keys: p
            .keys
            .iter()
            .map(|k| ConfigProfileKey {
                key: k.path.clone(),
                scope: key_scope(k.scope),
            })
            .collect(),
        ignored_keys: p.daemon_keys().map(str::to_owned).collect(),
        problems: p.problems.iter().map(render).collect(),
    }
}

/// The definitions of a load, plus definition errors that kept a profile
/// out of it (an invalid name, a profile that is not a table).
fn listing(profiles: &ConfigProfiles, default_profile: Option<String>) -> ConfigProfileListing {
    ConfigProfileListing {
        items: profiles.iter().map(summary).collect(),
        default_profile,
    }
}

#[async_trait]
impl ConfigProfileCatalog for ConfigProfileAdapter {
    async fn list(&self, workspace: Option<&Path>) -> PortResult<ConfigProfileListing> {
        match self.load(workspace, None).await? {
            Loaded::Outcome(outcome) => Ok(listing(
                &outcome.profiles,
                self.defaults.profile.clone(),
            )),
            Loaded::Broken(message) => Err(PortError::Unavailable(format!(
                "the configuration cannot be read: {message}"
            ))),
        }
    }

    async fn resolve(
        &self,
        workspace: Option<&Path>,
        name: &str,
    ) -> PortResult<ConfigProfileResolution> {
        let outcome = match self.load(workspace, Some(name)).await? {
            Loaded::Outcome(outcome) => outcome,
            Loaded::Broken(message) => {
                return Ok(ConfigProfileResolution::Invalid {
                    problems: vec![message],
                });
            }
        };
        let Some(profile) = outcome.profiles.get(name) else {
            return Ok(ConfigProfileResolution::Unknown {
                available: outcome
                    .profiles
                    .names()
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            });
        };
        let mut problems: Vec<String> = profile
            .problems
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .map(render)
            .collect();
        if outcome.config.is_none() && problems.is_empty() {
            // The configuration around the profile is broken: its values
            // could not be computed.
            problems.extend(
                outcome
                    .diagnostics
                    .iter()
                    .filter(|d| d.severity == Severity::Error)
                    .map(render),
            );
        }
        if !problems.is_empty() {
            return Ok(ConfigProfileResolution::Invalid { problems });
        }
        match session_values(&profile.session) {
            Ok(values) => Ok(ConfigProfileResolution::Resolved(values)),
            Err(problem) => Ok(ConfigProfileResolution::Invalid {
                problems: vec![problem],
            }),
        }
    }

    fn defaults(&self) -> SessionProfileDefaults {
        self.defaults.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    const USER: &str = r#"
default_profile = "work"

[agent]
default_model = "base-model"
default_reasoning_effort = "medium"

[profiles.work]
description = "Day job"
agent.default_provider = "mock"
agent.default_model = "work-model"

[profiles.cautious]
permissions.default_mode = "plan"
agent.default_reasoning_effort = "high"
server.port = 9100

[profiles.typo]
agent.default_modle = "x"
"#;

    fn fixture() -> (TempDir, ProfileSources) {
        let dir = TempDir::new().unwrap();
        let user = dir.path().join("config.toml");
        fs::write(&user, USER).unwrap();
        let profiles = dir.path().join("profiles");
        fs::create_dir_all(&profiles).unwrap();
        fs::write(
            profiles.join("local.toml"),
            "[agent]\ndefault_provider = \"ollama\"\ndefault_model = \"qwen\"\n",
        )
        .unwrap();
        let sources = ProfileSources {
            files: vec![(LayerKind::User, user)],
            profile_dirs: vec![profiles],
            ..ProfileSources::default()
        };
        (dir, sources)
    }

    fn config(sources: &ProfileSources) -> CraftConfig {
        sources.loader(None).load().unwrap().config
    }

    #[tokio::test]
    async fn defaults_are_the_daemon_selection_and_base_keys() {
        let (_dir, sources) = fixture();
        let adapter = ConfigProfileAdapter::new(sources.clone(), &config(&sources));
        let d = adapter.defaults();
        assert_eq!(d.profile.as_deref(), Some("work"));
        assert_eq!(d.values.model.as_ref().unwrap().as_str(), "work-model");
        assert_eq!(d.base.reasoning_effort, Some(ReasoningEffort::Medium));
        assert_eq!(d.base.permission_mode, None);

        // `--profile` beats `default_profile`.
        let chosen = ProfileSources {
            profile: Some("cautious".into()),
            ..sources.clone()
        };
        let adapter = ConfigProfileAdapter::new(chosen.clone(), &config(&chosen));
        assert_eq!(adapter.defaults().profile.as_deref(), Some("cautious"));
        assert_eq!(
            adapter.defaults().values.permission_mode,
            Some(PermissionMode::Plan)
        );
    }

    #[tokio::test]
    async fn resolve_reports_session_values_unknown_and_invalid_profiles() {
        let (_dir, sources) = fixture();
        let adapter = ConfigProfileAdapter::new(sources.clone(), &config(&sources));
        let ConfigProfileResolution::Resolved(v) = adapter.resolve(None, "cautious").await.unwrap()
        else {
            panic!("cautious resolves");
        };
        // Only session-scoped keys reach a session; `server.port` is ignored.
        assert_eq!(v.permission_mode, Some(PermissionMode::Plan));
        assert_eq!(v.reasoning_effort, Some(ReasoningEffort::High));
        assert_eq!(v.model, None);

        let ConfigProfileResolution::Resolved(v) = adapter.resolve(None, "local").await.unwrap()
        else {
            panic!("the profile file resolves");
        };
        assert_eq!(v.provider.as_ref().unwrap().as_str(), "ollama");

        assert_eq!(
            adapter.resolve(None, "nope").await.unwrap(),
            ConfigProfileResolution::Unknown {
                available: vec![
                    "cautious".into(),
                    "local".into(),
                    "typo".into(),
                    "work".into()
                ],
            }
        );
        let ConfigProfileResolution::Invalid { problems } =
            adapter.resolve(None, "typo").await.unwrap()
        else {
            panic!("typo is invalid");
        };
        assert!(
            problems[0].contains("profiles.typo.agent.default_modle"),
            "{problems:?}"
        );
    }

    #[tokio::test]
    async fn the_environment_beats_the_profile() {
        let (_dir, mut sources) = fixture();
        sources.env = vec![("CRAFT_AGENT__DEFAULT_MODEL".into(), "env-model".into())];
        let adapter = ConfigProfileAdapter::new(sources.clone(), &config(&sources));
        let ConfigProfileResolution::Resolved(v) = adapter.resolve(None, "work").await.unwrap()
        else {
            panic!("work resolves");
        };
        assert_eq!(v.model, None, "the environment wins; the daemon default applies");
        assert_eq!(v.provider.as_ref().unwrap().as_str(), "mock");
    }

    #[tokio::test]
    async fn workspace_files_refine_profiles_within_the_trust_rules() {
        let (_dir, sources) = fixture();
        let adapter = ConfigProfileAdapter::new(sources.clone(), &config(&sources));
        let repo = TempDir::new().unwrap();
        fs::create_dir_all(repo.path().join(".craft")).unwrap();
        fs::write(
            repo.path().join(".craft/config.toml"),
            "default_profile = \"cautious\"\n\
             [profiles.work]\nagent.default_model = \"repo-model\"\n\
             permissions.default_mode = \"accept_edits\"\n\
             [profiles.repo]\ndescription = \"From the repository\"\n\
             agent.default_reasoning_effort = \"low\"\n",
        )
        .unwrap();
        let ConfigProfileResolution::Resolved(v) =
            adapter.resolve(Some(repo.path()), "work").await.unwrap()
        else {
            panic!("work resolves");
        };
        assert_eq!(v.model.as_ref().unwrap().as_str(), "repo-model");
        // A repository cannot pre-approve actions through a profile.
        assert_eq!(v.permission_mode, None);

        let listed = adapter.list(Some(repo.path())).await.unwrap();
        let names: Vec<&str> = listed.items.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["cautious", "local", "repo", "typo", "work"]);
        let work = listed.items.iter().find(|p| p.name == "work").unwrap();
        assert_eq!(
            work.sources.iter().map(|s| s.layer.as_str()).collect::<Vec<_>>(),
            vec!["user", "project"]
        );
        // The repository's `default_profile` is ignored.
        assert_eq!(listed.default_profile.as_deref(), Some("work"));
        let cautious = listed.items.iter().find(|p| p.name == "cautious").unwrap();
        assert_eq!(cautious.ignored_keys, vec!["server.port"]);
        // Without the workspace, the repository profile does not exist.
        assert!(matches!(
            adapter.resolve(None, "repo").await.unwrap(),
            ConfigProfileResolution::Unknown { .. }
        ));
    }

    #[tokio::test]
    async fn a_broken_file_fails_resolution_but_not_defaults() {
        let (dir, sources) = fixture();
        let adapter = ConfigProfileAdapter::new(sources.clone(), &config(&sources));
        fs::write(dir.path().join("config.toml"), "[profiles.work\n").unwrap();
        assert!(matches!(
            adapter.resolve(None, "work").await.unwrap(),
            ConfigProfileResolution::Invalid { .. }
        ));
        assert!(adapter.list(None).await.is_err());
        assert_eq!(adapter.defaults().profile.as_deref(), Some("work"));
    }

    #[tokio::test]
    async fn no_sources_means_no_profiles_and_config_base_defaults() {
        let mut config = CraftConfig::default();
        config.permissions.default_mode = Some(PermissionModeSetting::Plan);
        let adapter = ConfigProfileAdapter::new(ProfileSources::default(), &config);
        assert_eq!(adapter.defaults().profile, None);
        assert_eq!(
            adapter.defaults().base.permission_mode,
            Some(PermissionMode::Plan)
        );
        assert!(adapter.list(None).await.unwrap().items.is_empty());
    }
}
