//! Layered configuration loading.
//!
//! Precedence, lowest to highest:
//!
//! 1. built-in defaults
//! 2. system file (`/etc/craft/config.toml`)
//! 3. user file (`$XDG_CONFIG_HOME/craft/config.toml`)
//! 4. project file (`<project>/.craft/config.toml`)
//! 5. workspace file (`<workspace>/.craft/workspace.toml`)
//! 6. session overrides
//! 7. environment variables (`CRAFT_SECTION__KEY`)
//! 8. command-line overrides (`--set section.key=value`)
//!
//! Sources are an explicit list, so tests never touch the real home directory.
//! Project and workspace files live in (potentially untrusted) repositories and
//! may therefore only set a small allow-list of sections unless the caller opts
//! in with [`ConfigLoader::trust_repository_layers`].

use std::path::{Path, PathBuf};

use toml::{Table, Value};

use crate::diagnostic::{Diagnostic, Severity, has_errors};
use crate::error::ConfigError;
use crate::merge::{LayerKind, Origin, Provenance, merge_layer};
use crate::migrate::{MigrationError, MigrationRegistry};
use crate::model::{CURRENT_CONFIG_VERSION, CraftConfig};
use crate::paths::{CraftPaths, expand_tilde};
use crate::schema::{ValidationRules, check_structure, find_type_errors};

/// Maximum size of a configuration file.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Top-level sections that untrusted (repository) layers may set.
pub const UNTRUSTED_LAYER_ALLOWED_SECTIONS: &[&str] = &["config_version", "agent", "session"];

/// Environment variable prefix for configuration overrides.
pub const ENV_PREFIX: &str = "CRAFT_";

/// One input to the loader.
#[derive(Debug, Clone)]
pub enum ConfigSource {
    /// A TOML file.
    File {
        /// Layer the file belongs to.
        layer: LayerKind,
        /// File path.
        path: PathBuf,
        /// Whether a missing file is an error.
        required: bool,
    },
    /// An in-memory table (session overrides, tests).
    Table {
        /// Layer the table belongs to.
        layer: LayerKind,
        /// Display name used in provenance.
        name: String,
        /// Contents.
        table: Table,
    },
    /// Environment variable snapshot (`CRAFT_SERVER__PORT=9000`).
    Env {
        /// `(name, value)` pairs; only names with the prefix and a `__` separator are used.
        vars: Vec<(String, String)>,
    },
    /// Command-line overrides in `section.key=value` form.
    Cli {
        /// Raw overrides.
        overrides: Vec<String>,
    },
}

impl ConfigSource {
    fn layer(&self) -> LayerKind {
        match self {
            ConfigSource::File { layer, .. } | ConfigSource::Table { layer, .. } => *layer,
            ConfigSource::Env { .. } => LayerKind::Env,
            ConfigSource::Cli { .. } => LayerKind::Cli,
        }
    }
}

/// Description of a processed source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerInfo {
    /// Where the layer came from.
    pub origin: Origin,
    /// Whether it contributed values (false for missing optional files).
    pub loaded: bool,
}

/// Everything produced by a load, including partial results when invalid.
#[derive(Debug)]
pub struct LoadOutcome {
    /// The typed configuration, if the merged table could be deserialised.
    pub config: Option<CraftConfig>,
    /// Which layer set which key.
    pub provenance: Provenance,
    /// All findings, including infos and warnings.
    pub diagnostics: Vec<Diagnostic>,
    /// The merged raw table.
    pub merged: Table,
    /// Processed layers in precedence order.
    pub layers: Vec<LayerInfo>,
}

impl LoadOutcome {
    /// Whether any diagnostic is an error.
    pub fn has_errors(&self) -> bool {
        has_errors(&self.diagnostics)
    }
}

/// A valid configuration plus how it was assembled.
#[derive(Debug, Clone)]
pub struct ResolvedConfig {
    /// The configuration.
    pub config: CraftConfig,
    /// Which layer set which key.
    pub provenance: Provenance,
    /// Non-error findings (warnings, infos).
    pub diagnostics: Vec<Diagnostic>,
    /// Processed layers in precedence order.
    pub layers: Vec<LayerInfo>,
}

impl ResolvedConfig {
    /// Renders the provenance report (`key  layer (source)`).
    pub fn provenance_report(&self) -> String {
        self.provenance.report()
    }
}

/// Builder and executor for layered configuration loading.
#[derive(Debug)]
pub struct ConfigLoader {
    sources: Vec<ConfigSource>,
    migrations: MigrationRegistry,
    rules: ValidationRules,
    trust_repository_layers: bool,
    target_version: u32,
}

impl Default for ConfigLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl ConfigLoader {
    /// A loader with only the built-in defaults.
    pub fn new() -> Self {
        Self {
            sources: Vec::new(),
            migrations: MigrationRegistry::builtin(),
            rules: ValidationRules::default(),
            trust_repository_layers: false,
            target_version: CURRENT_CONFIG_VERSION,
        }
    }

    /// The conventional source list: system, user, project, workspace files
    /// (all optional) and the process environment. CLI and session overrides are
    /// added by the caller.
    pub fn standard(
        paths: &CraftPaths,
        project_root: Option<&Path>,
        workspace_root: Option<&Path>,
    ) -> Self {
        let mut l = Self::new()
            .with_file(LayerKind::System, paths.system_config_file(), false)
            .with_file(LayerKind::User, paths.user_config_file(), false);
        if let Some(p) = project_root {
            l = l.with_file(
                LayerKind::Project,
                p.join(".craft").join("config.toml"),
                false,
            );
        }
        if let Some(w) = workspace_root {
            l = l.with_file(
                LayerKind::Workspace,
                w.join(".craft").join("workspace.toml"),
                false,
            );
        }
        l.with_process_env()
    }

    /// Adds a file source.
    #[must_use]
    pub fn with_file(mut self, layer: LayerKind, path: impl Into<PathBuf>, required: bool) -> Self {
        self.sources.push(ConfigSource::File {
            layer,
            path: path.into(),
            required,
        });
        self
    }

    /// Adds an in-memory table (e.g. session overrides).
    #[must_use]
    pub fn with_table(mut self, layer: LayerKind, name: impl Into<String>, table: Table) -> Self {
        self.sources.push(ConfigSource::Table {
            layer,
            name: name.into(),
            table,
        });
        self
    }

    /// Adds TOML text as an in-memory layer.
    pub fn with_toml_str(
        self,
        layer: LayerKind,
        name: impl Into<String>,
        text: &str,
    ) -> Result<Self, ConfigError> {
        let name = name.into();
        let table: Table = toml::from_str(text).map_err(|e| ConfigError::Parse {
            source_name: name.clone(),
            message: e.to_string(),
        })?;
        Ok(self.with_table(layer, name, table))
    }

    /// Adds session-level overrides.
    #[must_use]
    pub fn with_session_overrides(self, table: Table) -> Self {
        self.with_table(LayerKind::Session, "session overrides", table)
    }

    /// Adds an explicit environment snapshot.
    #[must_use]
    pub fn with_env_vars<I, K, V>(mut self, vars: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        self.sources.push(ConfigSource::Env {
            vars: vars
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        });
        self
    }

    /// Adds the real process environment.
    #[must_use]
    pub fn with_process_env(self) -> Self {
        let vars: Vec<(String, String)> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .filter(|(k, _)| k.starts_with(ENV_PREFIX))
            .collect();
        self.with_env_vars(vars)
    }

    /// Adds command-line overrides, each `section.key=value`.
    #[must_use]
    pub fn with_cli_overrides<I, S>(mut self, overrides: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.sources.push(ConfigSource::Cli {
            overrides: overrides.into_iter().map(Into::into).collect(),
        });
        self
    }

    /// Allows project and workspace files to set any key. Only enable this for
    /// repositories the user has explicitly trusted.
    #[must_use]
    pub fn trust_repository_layers(mut self, trust: bool) -> Self {
        self.trust_repository_layers = trust;
        self
    }

    /// Replaces the migration registry.
    #[must_use]
    pub fn with_migrations(mut self, migrations: MigrationRegistry) -> Self {
        self.migrations = migrations;
        self
    }

    /// Replaces the deprecation rules.
    #[must_use]
    pub fn with_rules(mut self, rules: ValidationRules) -> Self {
        self.rules = rules;
        self
    }

    /// Overrides the target schema version (testing migrations).
    #[must_use]
    pub fn with_target_version(mut self, version: u32) -> Self {
        self.target_version = version;
        self
    }

    /// Loads and merges all layers, returning a typed, validated configuration
    /// or [`ConfigError::Invalid`] carrying every diagnostic.
    pub fn load(&self) -> Result<ResolvedConfig, ConfigError> {
        let outcome = self.load_outcome()?;
        match outcome.config {
            Some(config) if !has_errors(&outcome.diagnostics) => Ok(ResolvedConfig {
                config,
                provenance: outcome.provenance,
                diagnostics: outcome.diagnostics,
                layers: outcome.layers,
            }),
            _ => Err(ConfigError::Invalid(outcome.diagnostics)),
        }
    }

    /// Loads and merges all layers and reports every finding (the engine behind
    /// `craft config validate`). Fails only on unreadable or unparsable input.
    pub fn load_outcome(&self) -> Result<LoadOutcome, ConfigError> {
        let mut diagnostics = Vec::new();
        let mut provenance = Provenance::default();
        let mut layers = Vec::new();

        let defaults = Table::try_from(CraftConfig::default())
            .map_err(|e| ConfigError::Serialize(e.to_string()))?;
        let mut merged = Table::new();
        let origin = Origin {
            layer: LayerKind::Defaults,
            source: "built-in".to_owned(),
        };
        merge_layer(&mut merged, defaults, &origin, &mut provenance);
        layers.push(LayerInfo {
            origin,
            loaded: true,
        });

        let mut ordered: Vec<&ConfigSource> = self.sources.iter().collect();
        ordered.sort_by_key(|s| s.layer()); // stable: insertion order within a layer

        for source in ordered {
            for piece in self.expand_source(source, &mut diagnostics)? {
                layers.push(LayerInfo {
                    origin: piece.origin.clone(),
                    loaded: piece.table.is_some(),
                });
                if let Some(table) = piece.table {
                    merge_layer(&mut merged, table, &piece.origin, &mut provenance);
                }
            }
        }

        let origin_of = |path: &str| -> Option<String> {
            let key = path.split('[').next().unwrap_or(path);
            provenance
                .origin_of(key)
                .or_else(|| provenance.origin_below(key))
                .map(ToString::to_string)
        };
        diagnostics.extend(check_structure(&merged, &self.rules, &origin_of));

        let type_errors = find_type_errors(&merged);
        let types_ok = type_errors.is_empty();
        diagnostics.extend(type_errors);

        let config = if types_ok {
            match merged.clone().try_into::<CraftConfig>() {
                Ok(c) => {
                    diagnostics.extend(c.validate());
                    Some(c)
                }
                Err(e) => {
                    diagnostics.push(Diagnostic::error(
                        "<root>",
                        format!("invalid configuration: {}", e.message()),
                    ));
                    None
                }
            }
        } else {
            None
        };

        Ok(LoadOutcome {
            config,
            provenance,
            diagnostics,
            merged,
            layers,
        })
    }

    fn expand_source(
        &self,
        source: &ConfigSource,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Vec<Piece>, ConfigError> {
        match source {
            ConfigSource::File {
                layer,
                path,
                required,
            } => {
                let origin = Origin {
                    layer: *layer,
                    source: path.display().to_string(),
                };
                let Some(text) = read_limited(path, *required)? else {
                    return Ok(vec![Piece {
                        origin,
                        table: None,
                    }]);
                };
                let table: Table = toml::from_str(&text).map_err(|e| ConfigError::Parse {
                    source_name: path.display().to_string(),
                    message: e.to_string(),
                })?;
                Ok(vec![self.prepare_file_layer(origin, table, diagnostics)])
            }
            ConfigSource::Table { layer, name, table } => {
                let origin = Origin {
                    layer: *layer,
                    source: name.clone(),
                };
                Ok(vec![self.prepare_file_layer(
                    origin,
                    table.clone(),
                    diagnostics,
                )])
            }
            ConfigSource::Env { vars } => {
                let mut sorted: Vec<&(String, String)> = vars.iter().collect();
                sorted.sort();
                let mut out = Vec::new();
                for (name, raw) in sorted {
                    let Some(path) = env_var_path(name) else {
                        continue;
                    };
                    let origin = Origin {
                        layer: LayerKind::Env,
                        source: name.clone(),
                    };
                    out.push(Piece {
                        origin,
                        table: Some(nest(&path, parse_value(raw))),
                    });
                }
                Ok(out)
            }
            ConfigSource::Cli { overrides } => {
                let mut out = Vec::new();
                for raw in overrides {
                    let (key, value) = raw
                        .split_once('=')
                        .ok_or_else(|| ConfigError::InvalidOverride(raw.clone()))?;
                    let path: Vec<String> = key.trim().split('.').map(str::to_owned).collect();
                    if path
                        .iter()
                        .any(|s| s.is_empty() || !s.chars().all(valid_key_char))
                    {
                        return Err(ConfigError::InvalidOverride(raw.clone()));
                    }
                    let origin = Origin {
                        layer: LayerKind::Cli,
                        source: format!("--set {key}={}", redact_for_origin(key, value)),
                    };
                    out.push(Piece {
                        origin,
                        table: Some(nest(&path, parse_value(value))),
                    });
                }
                Ok(out)
            }
        }
    }

    /// Applies trust filtering and version migration to a file-like layer.
    fn prepare_file_layer(
        &self,
        origin: Origin,
        mut table: Table,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Piece {
        let at = origin.to_string();
        match self.migrations.migrate(&mut table, self.target_version) {
            Ok(report) => {
                if report.migrated() {
                    diagnostics.push(
                        Diagnostic::info(
                            "config_version",
                            format!("{at} was migrated from v{} to v{}", report.from, report.to),
                        )
                        .with_hint(report.steps.join("; ")),
                    );
                }
            }
            Err(
                e @ (MigrationError::TooNew { .. }
                | MigrationError::NoPath { .. }
                | MigrationError::InvalidVersion
                | MigrationError::Step { .. }),
            ) => {
                diagnostics.push(Diagnostic::error("config_version", format!("{at}: {e}")));
                return Piece {
                    origin,
                    table: None,
                };
            }
        }

        let repository_layer = matches!(origin.layer, LayerKind::Project | LayerKind::Workspace);
        if repository_layer && !self.trust_repository_layers {
            let denied: Vec<String> = table
                .keys()
                .filter(|k| !UNTRUSTED_LAYER_ALLOWED_SECTIONS.contains(&k.as_str()))
                .cloned()
                .collect();
            for key in denied {
                table.remove(&key);
                diagnostics.push(
                    Diagnostic::new(
                        Severity::Warning,
                        &key,
                        format!("ignored `{key}` from {at}: repository configuration is not trusted to set this section"),
                    )
                    .with_hint(format!(
                        "set it in the user configuration instead; repositories may only set: {}",
                        UNTRUSTED_LAYER_ALLOWED_SECTIONS.join(", ")
                    )),
                );
            }
        }
        Piece {
            origin,
            table: Some(table),
        }
    }
}

struct Piece {
    origin: Origin,
    table: Option<Table>,
}

fn read_limited(path: &Path, required: bool) -> Result<Option<String>, ConfigError> {
    let io = |e: std::io::Error| ConfigError::Io {
        path: path.display().to_string(),
        message: e.to_string(),
    };
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !required => return Ok(None),
        Err(e) => return Err(io(e)),
    };
    if !meta.is_file() {
        return Err(io(std::io::Error::other("not a regular file")));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(ConfigError::TooLarge {
            path: path.display().to_string(),
            size: meta.len(),
            limit: MAX_FILE_BYTES,
        });
    }
    std::fs::read_to_string(path).map(Some).map_err(io)
}

fn valid_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Maps `CRAFT_SERVER__BACKGROUND__LEASE_TTL_SECONDS` to
/// `["server", "background", "lease_ttl_seconds"]`. Names without a `__`
/// separator (such as `CRAFT_CONFIG_DIR`) are not configuration keys.
pub fn env_var_path(name: &str) -> Option<Vec<String>> {
    let rest = name.strip_prefix(ENV_PREFIX)?;
    if !rest.contains("__") {
        return None;
    }
    let parts: Vec<String> = rest.split("__").map(str::to_ascii_lowercase).collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || !p.chars().all(valid_key_char))
    {
        return None;
    }
    Some(parts)
}

/// Parses an override value as a TOML value (`true`, `42`, `"x"`, `["a","b"]`),
/// falling back to a plain string.
pub fn parse_value(raw: &str) -> Value {
    let probe = format!("v = {}", raw.trim());
    match toml::from_str::<Table>(&probe) {
        Ok(mut t) => t
            .remove("v")
            .unwrap_or_else(|| Value::String(raw.to_owned())),
        Err(_) => Value::String(raw.to_owned()),
    }
}

fn nest(path: &[String], leaf: Value) -> Table {
    let mut value = leaf;
    for key in path.iter().rev() {
        let mut t = Table::new();
        t.insert(key.clone(), value);
        value = Value::Table(t);
    }
    match value {
        Value::Table(t) => t,
        _ => Table::new(),
    }
}

/// Keeps secret-looking override values out of provenance text.
fn redact_for_origin(key: &str, value: &str) -> String {
    if crate::schema::looks_like_secret_key(key)
        || crate::schema::detect_literal_secret(value).is_some()
    {
        "[REDACTED]".to_owned()
    } else {
        value.to_owned()
    }
}

impl CraftConfig {
    /// The SQLite database path: the configured path (with `~` expanded) or the
    /// default under the data directory.
    pub fn resolved_database_path(&self, paths: &CraftPaths) -> PathBuf {
        match &self.database.path {
            Some(p) => expand_tilde(p, &|k| std::env::var_os(k)),
            None => paths.database_file(),
        }
    }

    /// The daemon unix socket path.
    pub fn resolved_unix_socket(&self, paths: &CraftPaths) -> PathBuf {
        match &self.server.unix_socket {
            Some(p) => expand_tilde(p, &|k| std::env::var_os(k)),
            None => paths.socket_path(),
        }
    }

    /// The log directory.
    pub fn resolved_log_dir(&self, paths: &CraftPaths) -> PathBuf {
        match &self.observability.log_dir {
            Some(p) => expand_tilde(p, &|k| std::env::var_os(k)),
            None => paths.log_dir(),
        }
    }
}
