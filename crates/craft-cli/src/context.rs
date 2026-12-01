//! The per-invocation context: global flags, resolved paths, environment and
//! output. Everything a command needs is passed in here, so commands can be
//! run in-process by tests against temporary directories.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use craft_config::{ConfigLoader, CraftConfig, CraftPaths, LayerKind};

use crate::cli::GlobalArgs;
use crate::error::CliError;
use crate::output::{Output, color_enabled};

/// Default deadline of a request to the daemon.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Environment lookup, injectable for tests.
pub type EnvFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Everything a command needs besides its own arguments.
pub struct Ctx {
    /// Global flags.
    pub global: GlobalArgs,
    /// Resolved craft directories.
    pub paths: CraftPaths,
    /// Where results and messages are printed.
    pub out: Output,
    /// Environment lookup (`CRAFT_TOKEN`, `CRAFT_SOCKET`, credential references).
    pub env: EnvFn,
    /// `CRAFT_<SECTION>__<KEY>` variables forming the environment config layer.
    pub config_env: Vec<(String, String)>,
    /// Directory searched for a project configuration layer (`.craft/config.toml`).
    pub project_dir: Option<PathBuf>,
}

impl std::fmt::Debug for Ctx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ctx")
            .field("global", &self.global)
            .field("paths", &self.paths)
            .field("out", &self.out)
            .finish_non_exhaustive()
    }
}

impl Ctx {
    /// The context of the running process: platform directories (with the
    /// `CRAFT_*_DIR` overrides), the process environment, stdout and stderr.
    pub fn from_process(global: GlobalArgs) -> Result<Self, CliError> {
        use std::io::IsTerminal;

        let paths = CraftPaths::detect().map_err(|e| {
            CliError::generic(format!("cannot resolve craft directories: {e}"))
                .with_hint("set HOME, or CRAFT_CONFIG_DIR / CRAFT_DATA_DIR / CRAFT_STATE_DIR")
        })?;
        let no_color_env = std::env::var("NO_COLOR").ok();
        let color = color_enabled(
            global.no_color,
            no_color_env.as_deref(),
            global.json,
            std::io::stdout().is_terminal(),
        );
        let out = Output::stdio(global.json, global.quiet, color);
        let config_env = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .filter(|(k, _)| k.starts_with(craft_config::ENV_PREFIX))
            .collect();
        Ok(Self {
            global,
            paths,
            out,
            env: Arc::new(|name| std::env::var(name).ok()),
            config_env,
            project_dir: std::env::current_dir().ok(),
        })
    }

    /// A context over explicit directories and output, with an empty
    /// environment. Used by tests and embedding.
    #[must_use]
    pub fn new(global: GlobalArgs, paths: CraftPaths, out: Output) -> Self {
        Self {
            global,
            paths,
            out,
            env: Arc::new(|_| None),
            config_env: Vec::new(),
            project_dir: None,
        }
    }

    /// Replaces the environment lookup.
    #[must_use]
    pub fn with_env(mut self, env: EnvFn) -> Self {
        self.env = env;
        self
    }

    /// Looks up an environment variable; empty values count as unset.
    #[must_use]
    pub fn env_var(&self, name: &str) -> Option<String> {
        (self.env)(name).filter(|v| !v.is_empty())
    }

    /// The user configuration file in effect (`--config` or the default).
    #[must_use]
    pub fn user_config_file(&self) -> PathBuf {
        self.global
            .config
            .clone()
            .unwrap_or_else(|| self.paths.user_config_file())
    }

    /// The configuration loader: system file, user file (`--config` replaces
    /// it and must exist), project layer of the current directory, then the
    /// `CRAFT_<SECTION>__<KEY>` environment layer.
    #[must_use]
    pub fn config_loader(&self) -> ConfigLoader {
        let mut loader = ConfigLoader::new().with_file(
            LayerKind::System,
            self.paths.system_config_file(),
            false,
        );
        loader = match &self.global.config {
            Some(file) => loader.with_file(LayerKind::User, file, true),
            None => loader.with_file(LayerKind::User, self.paths.user_config_file(), false),
        };
        if let Some(dir) = &self.project_dir {
            loader = loader.with_file(LayerKind::Project, project_config_file(dir), false);
        }
        loader.with_env_vars(self.config_env.clone())
    }

    /// Loads the configuration for commands that only need connection
    /// settings: an unusable configuration falls back to the defaults with a
    /// note, so `craft --socket ... session list` keeps working while
    /// `craft config validate` explains what is wrong.
    pub fn config_or_default(&mut self) -> CraftConfig {
        match self.config_loader().load() {
            Ok(resolved) => resolved.config,
            Err(error) => {
                self.out.note(&format!(
                    "warning: configuration ignored ({error}); run `craft config validate`"
                ));
                CraftConfig::default()
            }
        }
    }

    /// The deadline of each request (`--timeout`, default 30 s).
    #[must_use]
    pub fn request_timeout(&self) -> Duration {
        self.global
            .timeout
            .map_or(DEFAULT_TIMEOUT, |secs| Duration::from_secs(secs.max(1)))
    }
}

fn project_config_file(dir: &Path) -> PathBuf {
    dir.join(".craft").join("config.toml")
}
