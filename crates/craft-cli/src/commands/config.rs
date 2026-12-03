//! `craft config show|validate|profiles|migrate` (direct mode: files only, no daemon).

use std::path::{Path, PathBuf};

use craft_config::{
    ConfigError, Diagnostic, LayerInfo, LoadOutcome, MigrationRegistry, Provenance, Severity,
};
use craft_observability::{REDACTED, Redactor, is_sensitive_key};
use serde_json::Value;

use crate::cli::ConfigCommand;
use crate::connect::redact_url;
use crate::context::Ctx;
use crate::error::CliError;
use crate::output::schema::{
    ConfigDiagnostic, ConfigLayer, ConfigMigrateOutput, ConfigProfileKeyRow, ConfigProfileRow,
    ConfigProfilesOutput, ConfigProvenance, ConfigShowOutput, ConfigValidateOutput,
};
use crate::output::table::Table;

/// Runs a `craft config` command.
pub fn run(ctx: &mut Ctx, command: ConfigCommand) -> Result<(), CliError> {
    match command {
        ConfigCommand::Show { provenance } => show(ctx, provenance),
        ConfigCommand::Validate => validate(ctx),
        ConfigCommand::Profiles => profiles(ctx),
        ConfigCommand::Migrate { file, write } => migrate(ctx, file, write),
    }
}

fn load_error(error: &ConfigError) -> CliError {
    CliError::generic(error.to_string())
        .with_hint("fix the file, or select another one with --config <file>")
}

fn load(ctx: &Ctx) -> Result<LoadOutcome, CliError> {
    ctx.config_loader()
        .load_outcome()
        .map_err(|e| load_error(&e))
}

fn layers(infos: &[LayerInfo]) -> Vec<ConfigLayer> {
    infos
        .iter()
        .map(|info| ConfigLayer {
            layer: info.origin.layer.as_str().to_owned(),
            source: info.origin.source.clone(),
            loaded: info.loaded,
        })
        .collect()
}

fn diagnostics(found: &[Diagnostic]) -> Vec<ConfigDiagnostic> {
    found
        .iter()
        .map(|d| ConfigDiagnostic {
            severity: d.severity.to_string(),
            path: d.path.clone(),
            message: d.message.clone(),
            hint: d.hint.clone(),
        })
        .collect()
}

fn render_diagnostics(found: &[ConfigDiagnostic]) -> String {
    let mut text = String::new();
    for d in found {
        text.push_str(&format!("{}: {}: {}\n", d.severity, d.path, d.message));
        if let Some(hint) = &d.hint {
            text.push_str(&format!("  hint: {hint}\n"));
        }
    }
    text
}

fn is_credential_ref(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        map.len() == 1
            && map
                .iter()
                .all(|(k, v)| matches!(k.as_str(), "env" | "keyring" | "file") && v.is_string())
    })
}

/// Makes a configuration value safe to print: credential references are kept
/// (they name where a secret lives, not the secret), any other value under a
/// secret-looking key is replaced, URLs lose their userinfo and query, and
/// every remaining string goes through the log redactor's secret patterns.
pub fn redact_config(value: &mut Value, redactor: &Redactor) {
    match value {
        Value::Object(map) => {
            for (key, member) in map.iter_mut() {
                if member.is_null() {
                    continue;
                }
                if is_sensitive_key(key) && !is_credential_ref(member) {
                    *member = Value::String(REDACTED.to_owned());
                } else if matches!(key.as_str(), "url" | "base_url") && member.is_string() {
                    let shown = redact_url(member.as_str().unwrap_or_default());
                    *member = Value::String(redactor.redact_str(&shown).into_owned());
                } else {
                    redact_config(member, redactor);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_config(item, redactor);
            }
        }
        Value::String(text) => {
            let redacted = redactor.redact_str(text).into_owned();
            *text = redacted;
        }
        _ => {}
    }
}

fn provenance_rows(provenance: &Provenance) -> Vec<ConfigProvenance> {
    provenance
        .iter()
        .map(|(path, entry)| ConfigProvenance {
            path: path.to_owned(),
            layer: entry.origin.layer.as_str().to_owned(),
            source: entry.origin.source.clone(),
            shadowed: entry
                .shadowed
                .iter()
                .map(|o| format!("{}: {}", o.layer.as_str(), o.source))
                .collect(),
        })
        .collect()
}

fn show(ctx: &mut Ctx, with_provenance: bool) -> Result<(), CliError> {
    let outcome = load(ctx)?;
    let found = diagnostics(&outcome.diagnostics);
    let Some(config) = outcome.config.as_ref().filter(|_| !outcome.has_errors()) else {
        ctx.out.note(render_diagnostics(&found).trim_end());
        return Err(CliError::generic("the configuration is invalid")
            .with_hint("see the findings above, or run: craft config validate"));
    };
    let mut value = serde_json::to_value(config)
        .map_err(|e| CliError::generic(format!("cannot serialise the configuration: {e}")))?;
    let redactor = Redactor::new().unwrap_or_else(|_| Redactor::disabled());
    redact_config(&mut value, &redactor);
    let output = ConfigShowOutput {
        config: super::strip_nulls(value),
        layers: layers(&outcome.layers),
        provenance: with_provenance.then(|| provenance_rows(&outcome.provenance)),
        diagnostics: found,
    };
    ctx.out.emit("config.show", &output, |_, out| {
        let mut text = toml::to_string_pretty(&output.config)
            .unwrap_or_else(|e| format!("# cannot render as TOML: {e}\n"));
        if let Some(rows) = &output.provenance {
            let mut table = Table::new(&["KEY", "LAYER", "SOURCE"]);
            for row in rows {
                table.row(vec![
                    row.path.clone(),
                    row.layer.clone(),
                    row.source.clone(),
                ]);
            }
            text.push_str("\n# provenance\n");
            text.push_str(&table.render(out.color()));
        }
        if !output.diagnostics.is_empty() {
            text.push('\n');
            text.push_str(&render_diagnostics(&output.diagnostics));
        }
        text
    })
}

fn validate(ctx: &mut Ctx) -> Result<(), CliError> {
    let outcome = load(ctx)?;
    let count = |severity: Severity| {
        outcome
            .diagnostics
            .iter()
            .filter(|d| d.severity == severity)
            .count()
    };
    let output = ConfigValidateOutput {
        valid: !outcome.has_errors(),
        errors: count(Severity::Error),
        warnings: count(Severity::Warning),
        diagnostics: diagnostics(&outcome.diagnostics),
        layers: layers(&outcome.layers),
    };
    ctx.out.emit("config.validate", &output, |_, _| {
        let mut text = render_diagnostics(&output.diagnostics);
        for layer in output.layers.iter().filter(|l| l.loaded) {
            text.push_str(&format!("loaded {}: {}\n", layer.layer, layer.source));
        }
        text.push_str(&format!(
            "{}: {} error(s), {} warning(s)\n",
            if output.valid { "valid" } else { "invalid" },
            output.errors,
            output.warnings
        ));
        text
    })?;
    if output.valid {
        Ok(())
    } else {
        Err(CliError::generic(format!(
            "the configuration has {} error(s)",
            output.errors
        ))
        .with_hint("fix the findings above; `craft config show --provenance` shows where each key comes from"))
    }
}

/// `craft config profiles`: the configuration profiles of the files, the
/// selected one, and what each would do. Reads files only.
fn profiles(ctx: &mut Ctx) -> Result<(), CliError> {
    let outcome = load(ctx)?;
    let selected = outcome.profiles.selected();
    let rows: Vec<ConfigProfileRow> = outcome
        .profiles
        .iter()
        .map(|p| ConfigProfileRow {
            name: p.name.clone(),
            description: p.description.clone(),
            selected: selected.is_some_and(|s| s.name == p.name),
            sources: p
                .sources
                .iter()
                .map(|o| format!("{}: {}", o.layer.as_str(), o.source))
                .collect(),
            keys: p
                .keys
                .iter()
                .map(|k| ConfigProfileKeyRow {
                    key: k.path.clone(),
                    scope: k.scope.as_str().to_owned(),
                })
                .collect(),
            ignored_keys: p.daemon_keys().map(str::to_owned).collect(),
            problems: diagnostics(&p.problems),
        })
        .collect();
    // Findings about one profile are listed with it.
    let general: Vec<Diagnostic> = outcome
        .diagnostics
        .iter()
        .filter(|d| !d.path.starts_with("profiles."))
        .cloned()
        .collect();
    let output = ConfigProfilesOutput {
        profiles: rows,
        selected: selected.map(|s| s.name.clone()),
        selected_by: selected.map(|s| s.by.describe().to_owned()),
        diagnostics: diagnostics(&general),
    };
    ctx.out.emit("config.profiles", &output, |_, out| {
        let mut text = String::new();
        if output.profiles.is_empty() {
            text.push_str(
                "no configuration profiles are defined; add [profiles.<name>] to the configuration \
                 or a file to the profiles/ directory\n",
            );
        } else {
            let mut table = Table::new(&["", "PROFILE", "DESCRIPTION", "KEYS"]);
            for p in &output.profiles {
                table.row(vec![
                    if p.selected { "*" } else { "" }.to_owned(),
                    p.name.clone(),
                    p.description.clone().unwrap_or_default(),
                    p.keys
                        .iter()
                        .map(|k| k.key.clone())
                        .collect::<Vec<_>>()
                        .join(", "),
                ]);
            }
            text.push_str(&table.render(out.color()));
        }
        for p in &output.profiles {
            if !p.ignored_keys.is_empty() {
                text.push_str(&format!(
                    "{}: daemon-wide keys, ignored for a session (apply with craft-daemon --profile {}): {}\n",
                    p.name,
                    p.name,
                    p.ignored_keys.join(", ")
                ));
            }
            for d in &p.problems {
                text.push_str(&format!("{}: {}: {}: {}\n", p.name, d.severity, d.path, d.message));
            }
        }
        if let (Some(name), Some(by)) = (&output.selected, &output.selected_by) {
            text.push_str(&format!("selected: {name} (by {by})\n"));
        }
        text.push_str(&render_diagnostics(&output.diagnostics));
        text
    })
}

fn backup_path(file: &Path, from_version: u32) -> PathBuf {
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.toml".to_owned());
    let base = file.with_file_name(format!("{name}.v{from_version}.bak"));
    if !base.exists() {
        return base;
    }
    (1u32..)
        .map(|n| file.with_file_name(format!("{name}.v{from_version}.bak.{n}")))
        .find(|candidate| !candidate.exists())
        .unwrap_or(base)
}

fn replace_file(file: &Path, content: &str) -> std::io::Result<()> {
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.toml".to_owned());
    let temp = file.with_file_name(format!(".{name}.migrating"));
    std::fs::write(&temp, content)?;
    // Keep the permissions of the file being replaced.
    if let Ok(meta) = std::fs::metadata(file) {
        std::fs::set_permissions(&temp, meta.permissions())?;
    }
    std::fs::rename(&temp, file)
}

fn migrate(ctx: &mut Ctx, file: Option<PathBuf>, write: bool) -> Result<(), CliError> {
    migrate_with(
        ctx,
        file,
        write,
        &MigrationRegistry::builtin(),
        craft_config::CURRENT_CONFIG_VERSION,
    )
}

/// `craft config migrate` over a given migration registry and target
/// version (the command uses the built-in registry and the current version).
pub fn migrate_with(
    ctx: &mut Ctx,
    file: Option<PathBuf>,
    write: bool,
    registry: &MigrationRegistry,
    target: u32,
) -> Result<(), CliError> {
    let file = file.unwrap_or_else(|| ctx.user_config_file());
    let input = std::fs::read_to_string(&file)
        .map_err(|e| CliError::io("read", &file, &e).with_hint("create one with: craft init"))?;
    let (migrated_text, report) = registry
        .migrate_str_to(&input, target)
        .map_err(|e| load_error(&e))?;

    let mut output = ConfigMigrateOutput {
        file: file.display().to_string(),
        from_version: report.from,
        to_version: report.to,
        migrated: report.migrated(),
        steps: report.steps.clone(),
        written: false,
        backup: None,
        output: None,
    };
    if report.migrated() && write {
        let backup = backup_path(&file, report.from);
        std::fs::copy(&file, &backup).map_err(|e| CliError::io("back up to", &backup, &e))?;
        replace_file(&file, &migrated_text).map_err(|e| CliError::io("write", &file, &e))?;
        output.written = true;
        output.backup = Some(backup.display().to_string());
    } else if report.migrated() {
        output.output = Some(migrated_text);
    }

    ctx.out.emit("config.migrate", &output, |_, _| {
        let mut text = String::new();
        if !output.migrated {
            text.push_str(&format!(
                "{} is already at config_version {}; nothing to do\n",
                output.file, output.to_version
            ));
            return text;
        }
        for step in &output.steps {
            text.push_str(&format!("{step}\n"));
        }
        match (&output.backup, &output.output) {
            (Some(backup), _) => text.push_str(&format!(
                "migrated {} from v{} to v{} (backup: {backup}; comments are not preserved)\n",
                output.file, output.from_version, output.to_version
            )),
            (None, Some(migrated)) => {
                text.push_str(&format!(
                    "dry run: {} would be migrated from v{} to v{}; rerun with --write\n\n",
                    output.file, output.from_version, output.to_version
                ));
                text.push_str(migrated);
            }
            (None, None) => {}
        }
        text
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn credential_references_survive_and_literal_secrets_do_not() {
        let mut value = json!({
            "server": {"auth": {"mode": "token", "token": {"env": "CRAFT_TOKEN"}}},
            "providers": [
                {"name": "a", "api_key": {"file": "/run/secrets/a"}, "base_url": "https://user:pw@api.example/v1?key=abc"},
                {"name": "b", "api_key": "literal-secret-value"}
            ],
            "mcp": {"servers": [{"env": {"API_TOKEN": "literal-token-value", "LANG": "C"}}]},
            "database": {"password": null}
        });
        redact_config(&mut value, &Redactor::disabled());
        assert_eq!(
            value["server"]["auth"]["token"],
            json!({"env": "CRAFT_TOKEN"})
        );
        assert_eq!(
            value["providers"][0]["api_key"],
            json!({"file": "/run/secrets/a"})
        );
        assert_eq!(value["providers"][0]["base_url"], "https://api.example/v1");
        assert_eq!(value["providers"][1]["api_key"], REDACTED);
        assert_eq!(value["mcp"]["servers"][0]["env"]["API_TOKEN"], REDACTED);
        assert_eq!(value["mcp"]["servers"][0]["env"]["LANG"], "C");
        let text = value.to_string();
        assert!(!text.contains("literal-secret-value"));
        assert!(!text.contains("literal-token-value"));
        assert!(!text.contains("pw@"));
    }

    #[test]
    fn backup_names_never_collide() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("config.toml");
        let first = backup_path(&file, 1);
        assert_eq!(first.file_name().unwrap(), "config.toml.v1.bak");
        std::fs::write(&first, "").unwrap();
        assert_eq!(
            backup_path(&file, 1).file_name().unwrap(),
            "config.toml.v1.bak.1"
        );
    }
}
