//! The `craft-daemon` command line.
//!
//! The daemon always runs in the foreground; backgrounding, service
//! installation and log tailing belong to the `craft` CLI, which starts this
//! binary and relies on the contract below.
//!
//! | Flag | Meaning |
//! |---|---|
//! | `--config <path>` | Use this configuration file instead of the system and user files. `CRAFT_*` environment variables still apply. |
//! | `--socket <path>` | Unix socket to listen on (default: `[server] unix_socket`, else the runtime directory). |
//! | `--listen <host:port>` | TCP address to listen on (default: `[server] host` / `port`). Port `0` picks a free port. |
//! | `--no-tcp` | Do not open a TCP listener at all (unix socket only). |
//! | `--log-level <level>` | Override `[observability] log_level`. |
//! | `--log-file <path>` | Write logs to exactly this file (appending) instead of stderr. |
//! | `--profile <name>` | Start with this configuration profile (ADR 0031); beats `CRAFT_PROFILE` and `default_profile`. Sessions created without a profile get it. |
//! | `--check` | Load and validate the configuration, print diagnostics, exit `0` (usable) or `1` (errors). Starts nothing, takes no lock. |
//!
//! Exit codes: see [`ExitCode`].

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use clap::Parser;
use craft_config::{
    ConfigError, ConfigLoader, CraftConfig, CraftPaths, Diagnostic, LayerKind, Severity,
};
use craft_domain::ids::UserId;
use craft_observability::{InitOptions, Redactor, TracingGuard};

use crate::adapters::{ProfileSources, configured_rules};
use crate::compose::server::Listen;
use crate::daemon::Daemon;
use crate::error::{DaemonError, ExitCode};

/// Command-line arguments of `craft-daemon`.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "craft-daemon",
    version,
    about = "The craft daemon: durable sessions, agent runtime and the client protocol server.",
    long_about = None
)]
pub struct Cli {
    /// Configuration file (replaces the system and user files).
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Unix socket to listen on.
    #[arg(long, value_name = "PATH")]
    pub socket: Option<PathBuf>,
    /// TCP address to listen on, as host:port (port 0 picks a free port).
    #[arg(long, value_name = "HOST:PORT", conflicts_with = "no_tcp")]
    pub listen: Option<SocketAddr>,
    /// Do not open a TCP listener.
    #[arg(long)]
    pub no_tcp: bool,
    /// Log level (trace, debug, info, warn, error) or a filter directive.
    #[arg(long, value_name = "LEVEL")]
    pub log_level: Option<String>,
    /// Write logs to this file instead of stderr.
    #[arg(long, value_name = "PATH")]
    pub log_file: Option<PathBuf>,
    /// Validate the configuration and exit.
    #[arg(long)]
    pub check: bool,
    /// Configuration profile to start with (beats `CRAFT_PROFILE` and
    /// `default_profile`).
    #[arg(long, value_name = "NAME")]
    pub profile: Option<String>,
    /// Trust the project skills (`.agents/skills/`) of every workspace, so
    /// they appear in the model's skill catalog and agent profiles can use
    /// them. Without it, project skills are only used when the user
    /// activates one for a turn.
    #[arg(long)]
    pub trust_project_skills: bool,
}

impl Cli {
    const fn listen(&self) -> Listen {
        if self.no_tcp {
            Listen::Disabled
        } else if let Some(addr) = self.listen {
            Listen::Addr(addr)
        } else {
            Listen::FromConfig
        }
    }
}

/// A loaded configuration with everything `--check` reports.
#[derive(Debug)]
pub struct Loaded {
    /// Resolved directories.
    pub paths: CraftPaths,
    /// The configuration; `None` when it has errors.
    pub config: Option<CraftConfig>,
    /// Errors, warnings and notes, in the loader's order.
    pub diagnostics: Vec<Diagnostic>,
    /// Where configuration profiles are read from: the same files,
    /// environment, overrides and `--profile`.
    pub profile_sources: ProfileSources,
}

/// Load the configuration the way the daemon will use it.
///
/// # Errors
///
/// When the directories cannot be resolved or a file cannot be read or
/// parsed. Validation findings are returned in [`Loaded::diagnostics`].
pub fn load(cli: &Cli) -> Result<Loaded, ConfigError> {
    let paths = CraftPaths::detect()?;
    let env = ProfileSources::process_env();
    let mut loader = match &cli.config {
        Some(path) => ConfigLoader::new()
            .with_file(LayerKind::User, path.clone(), true)
            .with_env_vars(env.clone()),
        None => ConfigLoader::standard(&paths, None, None),
    };
    let mut profile_sources = match &cli.config {
        Some(path) => ProfileSources::file(path.clone(), env),
        None => ProfileSources::standard(&paths, env),
    };
    if let Some(level) = &cli.log_level {
        let set = format!("observability.log_level={level}");
        loader = loader.with_cli_overrides([set.clone()]);
        profile_sources.cli_overrides.push(set);
    }
    profile_sources.profile.clone_from(&cli.profile);
    let outcome = loader.with_profile(cli.profile.clone()).load_outcome()?;
    Ok(Loaded {
        paths,
        config: outcome.config,
        diagnostics: outcome.diagnostics,
        profile_sources,
    })
}

/// Findings of the composition root that the configuration schema cannot
/// express: listeners, permission rules and providers.
async fn composition_diagnostics(
    cli: &Cli,
    config: &CraftConfig,
    paths: &CraftPaths,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let socket = crate::compose::server::socket_path(config, paths, cli.socket.as_ref());
    if let Err(e) = crate::compose::server::config(config, socket, cli.listen()) {
        out.push(Diagnostic::error("server", e.to_string()));
    }
    if let Err(e) = configured_rules(&config.permissions, UserId::new(), chrono::Utc::now()) {
        out.push(Diagnostic::error("permissions.rules", e));
    }
    match Redactor::from_config(&config.observability.redaction) {
        Err(e) => out.push(Diagnostic::error("observability.redaction", e.to_string())),
        Ok(redactor) => {
            match crate::compose::providers::build(config, &Arc::new(redactor), None).await {
                Err(e) => out.push(Diagnostic::error("providers", e.to_string())),
                Ok(stack) => {
                    for skipped in &stack.skipped {
                        out.push(
                            Diagnostic::warning(
                                format!("providers[{}]", skipped.name),
                                format!("provider is not usable: {}", skipped.reason),
                            )
                            .with_hint("the daemon starts without it; turns bound to it will fail"),
                        );
                    }
                    if !stack.is_configured() {
                        out.push(
                            Diagnostic::warning(
                                "providers",
                                "no usable provider: the daemon starts, but every turn fails with a configuration error",
                            )
                            .with_hint("add a [[providers]] entry and set agent.default_model"),
                        );
                    }
                }
            }
        }
    }
    out
}

fn print_diagnostics(diagnostics: &[Diagnostic]) {
    for d in diagnostics {
        let level = match d.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "note",
        };
        match &d.hint {
            Some(hint) => eprintln!("{level}: {}: {} (hint: {hint})", d.path, d.message),
            None => eprintln!("{level}: {}: {}", d.path, d.message),
        }
    }
}

/// `--check`: print what is wrong with the configuration and say whether the
/// daemon could start with it.
async fn check(cli: &Cli, loaded: Loaded) -> ExitCode {
    let mut diagnostics = loaded.diagnostics;
    if let Some(config) = &loaded.config {
        diagnostics.extend(composition_diagnostics(cli, config, &loaded.paths).await);
    }
    print_diagnostics(&diagnostics);
    let errors = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();
    let warnings = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Warning)
        .count();
    if errors == 0 && loaded.config.is_some() {
        println!("configuration ok ({warnings} warning(s))");
        ExitCode::Ok
    } else {
        println!("configuration invalid ({errors} error(s), {warnings} warning(s))");
        ExitCode::Config
    }
}

/// Keeps the log pipeline alive for the lifetime of the process: dropping the
/// guard flushes the rotating file writer. `--log-file` writes synchronously
/// and needs no guard.
#[derive(Debug)]
struct Logging {
    _guard: Option<TracingGuard>,
}

fn init_logging(
    cli: &Cli,
    config: &CraftConfig,
    paths: &CraftPaths,
    redactor: &Arc<Redactor>,
) -> Result<Logging, DaemonError> {
    let failed = |e: &dyn std::fmt::Display| DaemonError::compose("logging", e);
    match &cli.log_file {
        Some(path) => {
            let file = open_log_file(path).map_err(|e| failed(&e))?;
            let subscriber = craft_observability::build_subscriber(
                &config.observability,
                Arc::clone(redactor),
                Mutex::new(file),
                None,
            )
            .map_err(|e| failed(&e))?;
            tracing::subscriber::set_global_default(subscriber).map_err(|e| failed(&e))?;
            Ok(Logging { _guard: None })
        }
        None => craft_observability::init_tracing_with(
            &config.observability,
            InitOptions {
                redactor: Some(Arc::clone(redactor)),
                default_log_dir: Some(config.resolved_log_dir(paths)),
                ..InitOptions::default()
            },
        )
        .map(|guard| Logging {
            _guard: Some(guard),
        })
        .map_err(|e| failed(&e)),
    }
}

fn open_log_file(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Logs may name sessions and paths: owner-only.
        options.mode(0o600);
    }
    options.open(path)
}

/// The binary reads the user's agent definitions from the conventional
/// directories (`~/.agents/agents`, `~/.claude/agents`) unless the
/// configuration names its own; the library default reads none.
fn default_agent_dirs(config: &mut CraftConfig) {
    let defs = &mut config.agent.definitions;
    if defs.enabled
        && defs.user_dirs.is_empty()
        && let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty())
    {
        defs.user_dirs = crate::agent_definitions::AgentCatalogConfig::default_user_dirs(
            std::path::Path::new(&home),
        );
    }
}

async fn serve(
    cli: &Cli,
    config: CraftConfig,
    paths: CraftPaths,
    profile_sources: ProfileSources,
) -> Result<ExitCode, DaemonError> {
    let mut config = config;
    default_agent_dirs(&mut config);
    let redactor = Arc::new(
        Redactor::from_config(&config.observability.redaction)
            .map_err(|e| DaemonError::Config(format!("observability.redaction: {e}")))?,
    );
    let _logging = init_logging(cli, &config, &paths, &redactor)?;
    let trust = if cli.trust_project_skills {
        craft_skills::SkillTrust::AllProjects
    } else {
        craft_skills::SkillTrust::UntrustedProjects
    };
    let skills = craft_skills::SkillsConfig::default()
        .with_user_roots(craft_skills::user_roots_from_process_env())
        .with_user_lock(craft_skills::user_lock_from_process_env())
        .with_trust(trust);
    let instruction_sources =
        crate::adapters::operator_sources_from_process_env(&config.instructions);
    let mut builder = Daemon::builder(config, paths)
        .listen(cli.listen())
        .handle_signals(true)
        .redactor(redactor)
        .skills(skills)
        .instruction_sources(instruction_sources)
        .config_profiles(profile_sources);
    if let Some(socket) = &cli.socket {
        builder = builder.socket(socket.clone());
    }
    let report = builder.build().await?.run().await?;
    Ok(if report.clean {
        ExitCode::Ok
    } else {
        ExitCode::UncleanShutdown
    })
}

/// Run the daemon (or `--check`) for parsed arguments. Returns the process
/// exit code; errors are printed to stderr (and logged once logging is up).
pub async fn run(cli: Cli) -> ExitCode {
    let loaded = match load(&cli) {
        Ok(loaded) => loaded,
        Err(ConfigError::Invalid(diagnostics)) => {
            print_diagnostics(&diagnostics);
            eprintln!("craft-daemon: configuration is invalid");
            return ExitCode::Config;
        }
        Err(e) => {
            eprintln!("craft-daemon: {e}");
            return ExitCode::Config;
        }
    };
    if cli.check {
        return check(&cli, loaded).await;
    }
    let Some(config) = loaded.config else {
        print_diagnostics(&loaded.diagnostics);
        eprintln!("craft-daemon: configuration is invalid (run with --check for details)");
        return ExitCode::Config;
    };
    match serve(&cli, config, loaded.paths, loaded.profile_sources).await {
        Ok(code) => code,
        Err(e) => {
            tracing::error!(component = "daemon", error = %e, "daemon failed");
            eprintln!("craft-daemon: {e}");
            e.exit_code()
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn command_line_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn flags_parse() {
        let cli = Cli::try_parse_from([
            "craft-daemon",
            "--config",
            "/etc/craft.toml",
            "--socket",
            "/run/craft.sock",
            "--listen",
            "127.0.0.1:0",
            "--log-level",
            "debug",
            "--log-file",
            "/var/log/craft.log",
        ])
        .unwrap();
        assert_eq!(cli.config.as_deref(), Some(Path::new("/etc/craft.toml")));
        assert_eq!(cli.socket.as_deref(), Some(Path::new("/run/craft.sock")));
        assert_eq!(cli.listen(), Listen::Addr("127.0.0.1:0".parse().unwrap()));
        assert_eq!(cli.log_level.as_deref(), Some("debug"));
        assert!(!cli.check);
        assert_eq!(cli.profile, None);
        let cli = Cli::try_parse_from(["craft-daemon", "--profile", "work"]).unwrap();
        assert_eq!(cli.profile.as_deref(), Some("work"));

        let cli = Cli::try_parse_from(["craft-daemon", "--check", "--no-tcp"]).unwrap();
        assert!(cli.check);
        assert_eq!(cli.listen(), Listen::Disabled);
        assert_eq!(
            Cli::try_parse_from(["craft-daemon"]).unwrap().listen(),
            Listen::FromConfig
        );
    }

    #[test]
    fn bad_usage_is_rejected() {
        assert!(Cli::try_parse_from(["craft-daemon", "--listen", "nowhere"]).is_err());
        assert!(
            Cli::try_parse_from(["craft-daemon", "--listen", "127.0.0.1:1", "--no-tcp"]).is_err()
        );
        assert!(Cli::try_parse_from(["craft-daemon", "--frobnicate"]).is_err());
    }
}
