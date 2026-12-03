//! Direct mode: `craft init`, `craft config *`, `craft doctor --local`,
//! `craft completions`. These work on files only; no daemon exists here.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use craft_cli::cli::GlobalArgs;
use craft_cli::output::Output;
use craft_cli::output::schema::{
    ConfigMigrateOutput, ConfigProfilesOutput, ConfigShowOutput, ConfigValidateOutput,
    DoctorOutput, Envelope, InitOutput,
};
use craft_cli::{Ctx, ExitCode};
use craft_config::{CraftPaths, MigrationRegistry, RenameKey};
use serde::de::DeserializeOwned;
use serde_json::Value;

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn data<T: DeserializeOwned>(&self) -> T {
        let envelope: Envelope<T> = serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("stdout does not match the schema ({e}): {}", self.stdout));
        assert_eq!(envelope.schema, "craft.cli/v1");
        envelope.data
    }
}

/// The same layout `CraftPaths::rooted` produces, selected through the
/// documented environment overrides.
fn craft(root: &Path, args: &[&str]) -> Run {
    let mut command = Command::new(env!("CARGO_BIN_EXE_craft"));
    for (key, _) in std::env::vars() {
        if key.starts_with("CRAFT_") || key == "NO_COLOR" {
            command.env_remove(key);
        }
    }
    let output = command
        .env("CRAFT_CONFIG_DIR", root.join("config"))
        .env("CRAFT_DATA_DIR", root.join("data"))
        .env("CRAFT_STATE_DIR", root.join("state"))
        .env("CRAFT_RUNTIME_DIR", root.join("run"))
        .env("CRAFT_SERVER__PORT", "9001")
        .current_dir(root)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn write_config(root: &Path, text: &str) -> PathBuf {
    let dir = root.join("config");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("config.toml");
    std::fs::write(&file, text).unwrap();
    file
}

// ----- configuration profiles (ADR 0031) -------------------------------------------

const PROFILES: &str = r#"
[agent]
default_model = "base-model"

[profiles.fast]
description = "Small model"
agent.default_model = "small-model"

[profiles.ops]
server.port = 9100
"#;

#[test]
fn config_profiles_lists_definitions_scopes_and_the_selection() {
    let tmp = tempfile::tempdir().unwrap();
    write_config(tmp.path(), PROFILES);
    std::fs::create_dir_all(tmp.path().join("config/profiles")).unwrap();
    std::fs::write(
        tmp.path().join("config/profiles/local.toml"),
        "description = \"Local models\"\n[agent]\ndefault_provider = \"ollama\"\n",
    )
    .unwrap();

    let listed = craft(tmp.path(), &["config", "profiles", "--json"]);
    assert_eq!(listed.code, 0, "{}", listed.stderr);
    let out: ConfigProfilesOutput = listed.data();
    let names: Vec<&str> = out.profiles.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["fast", "local", "ops"]);
    assert_eq!(out.selected, None);
    let ops = &out.profiles[2];
    assert_eq!(ops.ignored_keys, ["server.port"]);
    assert_eq!(ops.keys[0].scope, "daemon");
    assert!(out.profiles[1].sources[0].contains("local.toml"));

    let human = craft(tmp.path(), &["--profile", "fast", "config", "profiles"]);
    assert_eq!(human.code, 0, "{}", human.stderr);
    assert!(human.stdout.contains("selected: fast (by --profile)"), "{}", human.stdout);
    assert!(human.stdout.contains("daemon-wide keys"), "{}", human.stdout);

    // `--profile` changes what `config show` resolves, and names the layer.
    let shown = craft(
        tmp.path(),
        &["--profile", "fast", "config", "show", "--provenance", "--json"],
    );
    assert_eq!(shown.code, 0, "{}", shown.stderr);
    let show: ConfigShowOutput = shown.data();
    assert_eq!(show.config["agent"]["default_model"], "small-model");
    let row = show
        .provenance
        .unwrap()
        .into_iter()
        .find(|r| r.path == "agent.default_model")
        .unwrap();
    assert_eq!((row.layer.as_str(), row.source.as_str()), ("profile", "profile `fast`"));

    // An unknown name is an error that lists the names.
    let unknown = craft(tmp.path(), &["--profile", "nope", "config", "validate"]);
    assert_eq!(unknown.code, 1, "{}", unknown.stdout);
    assert!(
        unknown.stdout.contains("unknown configuration profile `nope`")
            && unknown.stdout.contains("available: fast, local, ops"),
        "{}",
        unknown.stdout
    );
}

// ----- init ----------------------------------------------------------------------

#[test]
fn init_creates_private_directories_and_a_valid_config_once() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = CraftPaths::rooted(tmp.path());

    let dry = craft(tmp.path(), &["init", "--dry-run", "--json"]);
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    let planned: InitOutput = dry.data();
    assert!(planned.dry_run);
    assert!(planned.items.iter().all(|i| i.status == "would_create"));
    assert!(!paths.config_dir().exists(), "--dry-run writes nothing");

    let first = craft(tmp.path(), &["init", "--json"]);
    assert_eq!(first.code, 0, "{}", first.stderr);
    let created: InitOutput = first.data();
    let roles: Vec<&str> = created.items.iter().map(|i| i.role.as_str()).collect();
    assert_eq!(
        roles,
        [
            "config_dir",
            "data_dir",
            "state_dir",
            "log_dir",
            "runtime_dir",
            "config_file"
        ]
    );
    assert!(
        created.items.iter().all(|i| i.status == "created"),
        "{created:?}"
    );
    for dir in [
        paths.config_dir(),
        paths.data_dir(),
        paths.state_dir(),
        paths.runtime_dir(),
    ] {
        assert_eq!(mode(dir), 0o700, "{}", dir.display());
    }
    assert_eq!(mode(&paths.log_dir()), 0o700);
    let config_file = paths.user_config_file();
    assert_eq!(created.config_file, config_file.display().to_string());
    assert_eq!(mode(&config_file), 0o600);
    let written = std::fs::read_to_string(&config_file).unwrap();
    assert!(written.contains("config_version = 1"));
    assert!(
        written.contains("# api_key = { env = \"ANTHROPIC_API_KEY\" }"),
        "commented examples"
    );

    // The generated file is a valid configuration.
    let validated = craft(tmp.path(), &["config", "validate"]);
    assert_eq!(
        validated.code, 0,
        "{}{}",
        validated.stdout, validated.stderr
    );
    assert!(
        validated.stdout.contains("valid: 0 error(s)"),
        "{}",
        validated.stdout
    );

    // Idempotent: a second run changes nothing, not even an edited config.
    std::fs::write(&config_file, "config_version = 1\n# my own notes\n").unwrap();
    let second = craft(tmp.path(), &["init"]);
    assert_eq!(second.code, 0, "{}", second.stderr);
    assert!(!second.stdout.contains("created"), "{}", second.stdout);
    assert!(second.stdout.contains("next: craft daemon start"));
    assert_eq!(
        std::fs::read_to_string(&config_file).unwrap(),
        "config_version = 1\n# my own notes\n",
        "init never overwrites"
    );
}

#[test]
fn init_reports_but_does_not_change_insecure_existing_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let runtime = tmp.path().join("run");
    std::fs::create_dir_all(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o755)).unwrap();
    let run = craft(tmp.path(), &["init"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(run.stderr.contains("chmod 700"), "{}", run.stderr);
    assert_eq!(mode(&runtime), 0o755, "no silent permission changes");
}

// ----- config --------------------------------------------------------------------

#[test]
fn validate_explains_unknown_keys_with_a_suggestion_and_fails() {
    let tmp = tempfile::tempdir().unwrap();
    write_config(tmp.path(), "config_version = 1\n[server]\nprot = 9000\n");

    let human = craft(tmp.path(), &["config", "validate"]);
    assert_ne!(human.code, 0);
    assert!(
        human.stdout.contains("error: server.prot"),
        "{}",
        human.stdout
    );
    assert!(
        human.stdout.contains("did you mean `server.port`?"),
        "{}",
        human.stdout
    );
    assert!(
        human.stdout.contains("invalid: 1 error(s)"),
        "{}",
        human.stdout
    );
    assert!(
        human
            .stderr
            .contains("error: the configuration has 1 error(s)")
    );

    let json = craft(tmp.path(), &["config", "validate", "--json"]);
    assert_eq!(json.code, 1);
    let output: ConfigValidateOutput = json.data();
    assert!(!output.valid);
    assert_eq!(output.errors, 1);
    let finding = &output.diagnostics[0];
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.path, "server.prot");
    assert!(finding.hint.as_deref().unwrap().contains("server.port"));
    assert!(output.layers.iter().any(|l| l.layer == "user" && l.loaded));

    // `show` refuses to present an invalid configuration as the truth.
    let show = craft(tmp.path(), &["config", "show"]);
    assert_eq!(show.code, 1);
    assert!(show.stdout.is_empty());
    assert!(show.stderr.contains("server.prot"), "{}", show.stderr);
}

#[test]
fn validate_reports_invalid_values_and_unparsable_files() {
    let tmp = tempfile::tempdir().unwrap();
    write_config(
        tmp.path(),
        "[server.background]\nheartbeat_interval_seconds = 60\nlease_ttl_seconds = 10\n",
    );
    let cross_field = craft(tmp.path(), &["config", "validate"]);
    assert_eq!(cross_field.code, 1, "{}", cross_field.stdout);
    assert!(
        cross_field.stdout.contains("lease_ttl_seconds"),
        "{}",
        cross_field.stdout
    );

    write_config(tmp.path(), "[server\nport = 1\n");
    let broken = craft(tmp.path(), &["config", "validate"]);
    assert_eq!(broken.code, 1);
    assert!(broken.stderr.contains("cannot parse"), "{}", broken.stderr);

    let missing = craft(
        tmp.path(),
        &["--config", "/nonexistent/craft.toml", "config", "validate"],
    );
    assert_eq!(missing.code, 1);
    assert!(
        missing.stderr.contains("/nonexistent/craft.toml"),
        "{}",
        missing.stderr
    );
}

#[test]
fn show_prints_the_merged_configuration_with_provenance_and_without_secrets() {
    let tmp = tempfile::tempdir().unwrap();
    write_config(
        tmp.path(),
        r#"
[server]
host = "127.0.0.1"

[[providers]]
name = "anthropic"
kind = "anthropic"
api_key = { env = "ANTHROPIC_API_KEY" }
base_url = "https://api.example.test/v1"
"#,
    );

    let human = craft(tmp.path(), &["config", "show", "--provenance"]);
    assert_eq!(human.code, 0, "{}", human.stderr);
    assert!(
        human.stdout.contains("port = 9001"),
        "environment layer wins: {}",
        human.stdout
    );
    assert!(
        human.stdout.contains("ANTHROPIC_API_KEY"),
        "references are shown"
    );
    assert!(human.stdout.contains("# provenance"));
    assert!(human.stdout.contains("CRAFT_SERVER__PORT"));

    let json = craft(tmp.path(), &["config", "show", "--provenance", "--json"]);
    assert_eq!(json.code, 0, "{}", json.stderr);
    let output: ConfigShowOutput = json.data();
    assert_eq!(output.config["server"]["port"], 9001);
    assert_eq!(
        output.config["providers"][0]["api_key"],
        serde_json::json!({"env": "ANTHROPIC_API_KEY"})
    );
    assert_eq!(
        output.config["providers"][0]["base_url"],
        "https://api.example.test/v1"
    );
    let provenance = output.provenance.unwrap();
    let port = provenance.iter().find(|p| p.path == "server.port").unwrap();
    assert_eq!(port.layer, "env");
    assert_eq!(port.source, "CRAFT_SERVER__PORT");
    let host = provenance.iter().find(|p| p.path == "server.host").unwrap();
    assert_eq!(host.layer, "user");

    let plain = craft(tmp.path(), &["config", "show", "--json"]);
    let output: ConfigShowOutput = plain.data();
    assert!(output.provenance.is_none(), "provenance only on request");
}

#[test]
fn a_literal_secret_in_the_configuration_is_refused_and_never_echoed() {
    let tmp = tempfile::tempdir().unwrap();
    let literal = "literal-credential-value-0123456789";
    write_config(
        tmp.path(),
        &format!(
            "[[providers]]\nname = \"p\"\nkind = \"openai\"\n\
             base_url = \"https://user:{literal}@api.example.test/v1\"\n"
        ),
    );
    for args in [
        &["config", "show"][..],
        &["config", "show", "--json"][..],
        &["config", "validate"][..],
        &["config", "validate", "--json"][..],
        &["doctor", "--local"][..],
    ] {
        let run = craft(tmp.path(), args);
        assert_eq!(run.code, 1, "{args:?}: {}", run.stdout);
        assert!(
            !run.stdout.contains(literal) && !run.stderr.contains(literal),
            "{args:?} printed a secret: {} {}",
            run.stdout,
            run.stderr
        );
    }
    let validate = craft(tmp.path(), &["config", "validate"]);
    assert!(
        validate.stdout.contains("providers[0].base_url"),
        "the finding names the key: {}",
        validate.stdout
    );
}

fn test_ctx(root: &Path, json: bool) -> (Ctx, craft_cli::output::SharedBuffer) {
    let (out, stdout, _) = Output::buffered(json, true);
    let ctx = Ctx::new(GlobalArgs::default(), CraftPaths::rooted(root), out);
    (ctx, stdout)
}

#[test]
fn migrate_is_a_dry_run_by_default_and_backs_up_before_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let original = "config_version = 1\n[server.background]\nheartbeat_secs = 5\n";
    let file = write_config(tmp.path(), original);
    // Pretend schema v2 renamed a key, so there is something to migrate.
    let registry = MigrationRegistry::default().with(RenameKey::new(
        1,
        "server.background.heartbeat_secs",
        "server.background.heartbeat_interval_seconds",
    ));

    let (mut ctx, stdout) = test_ctx(tmp.path(), true);
    craft_cli::commands::config::migrate_with(&mut ctx, None, false, &registry, 2).unwrap();
    let dry: Envelope<ConfigMigrateOutput> = serde_json::from_str(&stdout.contents()).unwrap();
    assert_eq!((dry.data.from_version, dry.data.to_version), (1, 2));
    assert!(dry.data.migrated && !dry.data.written && dry.data.backup.is_none());
    assert!(
        dry.data
            .output
            .unwrap()
            .contains("heartbeat_interval_seconds = 5")
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        original,
        "a dry run writes nothing"
    );

    let (mut ctx, stdout) = test_ctx(tmp.path(), true);
    craft_cli::commands::config::migrate_with(&mut ctx, None, true, &registry, 2).unwrap();
    let written: Envelope<ConfigMigrateOutput> = serde_json::from_str(&stdout.contents()).unwrap();
    assert!(written.data.written);
    let backup = PathBuf::from(written.data.backup.unwrap());
    assert_eq!(backup.file_name().unwrap(), "config.toml.v1.bak");
    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        original,
        "the backup is the old file"
    );
    let migrated = std::fs::read_to_string(&file).unwrap();
    assert!(migrated.contains("config_version = 2"));
    assert!(migrated.contains("heartbeat_interval_seconds = 5"));
    assert!(!migrated.contains("heartbeat_secs"));

    // Already current: nothing to do, nothing written.
    let (mut ctx, stdout) = test_ctx(tmp.path(), false);
    craft_cli::commands::config::migrate_with(&mut ctx, None, true, &registry, 2).unwrap();
    assert!(stdout.contents().contains("already at config_version 2"));
    assert!(
        !tmp.path()
            .join("config")
            .join("config.toml.v2.bak")
            .exists()
    );
}

#[test]
fn migrate_through_the_binary() {
    let tmp = tempfile::tempdir().unwrap();
    write_config(tmp.path(), "config_version = 1\n");
    let current = craft(tmp.path(), &["config", "migrate"]);
    assert_eq!(current.code, 0, "{}", current.stderr);
    assert!(
        current.stdout.contains("nothing to do"),
        "{}",
        current.stdout
    );

    write_config(tmp.path(), "config_version = 99\n");
    let too_new = craft(tmp.path(), &["config", "migrate", "--write"]);
    assert_eq!(too_new.code, 1);
    assert!(too_new.stderr.contains("99"), "{}", too_new.stderr);

    let empty = tempfile::tempdir().unwrap();
    let missing = craft(empty.path(), &["config", "migrate"]);
    assert_eq!(missing.code, 1);
    assert!(missing.stderr.contains("craft init"), "{}", missing.stderr);
}

// ----- doctor --------------------------------------------------------------------

#[test]
fn doctor_local_passes_after_init_and_fails_on_unsafe_permissions() {
    let tmp = tempfile::tempdir().unwrap();
    let fresh = craft(tmp.path(), &["doctor", "--local", "--json"]);
    let output: DoctorOutput = fresh.data();
    assert!(
        output.ok,
        "a fresh machine has warnings, not failures: {output:?}"
    );
    assert_eq!(fresh.code, 0);
    assert!(output.counts.warn > 0);
    let state = output
        .checks
        .iter()
        .find(|c| c.id == "daemon.state")
        .unwrap();
    assert_eq!(state.status, "warn");
    assert_eq!(
        state.hint.as_deref(),
        Some("start it with: craft daemon start")
    );

    let strict = craft(tmp.path(), &["doctor", "--local", "--strict"]);
    assert_eq!(strict.code, 1, "--strict fails on warnings");

    assert_eq!(craft(tmp.path(), &["init"]).code, 0);
    let after = craft(tmp.path(), &["doctor", "--local"]);
    assert_eq!(after.code, 0, "{}{}", after.stdout, after.stderr);
    assert!(after.stdout.contains("paths.runtime_dir"));

    let runtime = tmp.path().join("run");
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o777)).unwrap();
    let unsafe_dir = craft(tmp.path(), &["doctor", "--local"]);
    assert_eq!(unsafe_dir.code, 1, "{}", unsafe_dir.stdout);
    assert!(unsafe_dir.stdout.contains("fail"), "{}", unsafe_dir.stdout);
    assert!(
        unsafe_dir.stdout.contains("chmod 700"),
        "{}",
        unsafe_dir.stdout
    );
    assert!(unsafe_dir.stderr.contains("check(s) failed"));
}

#[test]
fn doctor_finds_stale_daemon_files() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(craft(tmp.path(), &["init"]).code, 0);
    let socket = tmp.path().join("run").join("craft.sock");
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    let run = craft(tmp.path(), &["doctor", "--local", "--json"]);
    assert_eq!(run.code, 1);
    let output: DoctorOutput = run.data();
    let state = output
        .checks
        .iter()
        .find(|c| c.id == "daemon.state")
        .unwrap();
    assert_eq!(state.status, "fail");
    assert!(
        state.summary.contains("nothing is listening"),
        "{}",
        state.summary
    );
    assert!(
        state
            .hint
            .as_deref()
            .unwrap()
            .contains("craft daemon start")
    );
}

// ----- the executable itself -------------------------------------------------------

#[test]
fn help_usage_errors_and_completions() {
    let tmp = tempfile::tempdir().unwrap();
    let help = craft(tmp.path(), &["--help"]);
    assert_eq!(help.code, 0);
    assert!(help.stdout.contains("Usage: craft"));

    let usage = craft(tmp.path(), &["session", "attach"]);
    assert_eq!(usage.code, i32::from(ExitCode::Usage.code()));
    assert!(usage.stderr.contains("Usage:"), "{}", usage.stderr);
    assert!(usage.stdout.is_empty());

    let completions = craft(tmp.path(), &["completions", "bash"]);
    assert_eq!(completions.code, 0);
    assert!(completions.stdout.contains("craft"));
    assert!(completions.stdout.contains("permission"));

    let version = craft(tmp.path(), &["--version"]);
    assert_eq!(version.code, 0);
    assert!(version.stdout.contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn every_json_document_carries_the_schema_marker() {
    let tmp = tempfile::tempdir().unwrap();
    for args in [
        &["init", "--dry-run", "--json"][..],
        &["config", "validate", "--json"][..],
        &["config", "show", "--json"][..],
        &["doctor", "--local", "--json"][..],
        &["version", "--json"][..],
        &["daemon", "install", "--dry-run", "--json"][..],
    ] {
        let run = craft(tmp.path(), args);
        let doc: Value = serde_json::from_str(&run.stdout)
            .unwrap_or_else(|e| panic!("{args:?}: {e}: {} {}", run.stdout, run.stderr));
        assert_eq!(doc["schema"], "craft.cli/v1", "{args:?}");
        assert!(
            doc["command"].is_string() && doc["data"].is_object(),
            "{args:?}"
        );
        assert_eq!(
            run.stdout.lines().count(),
            1,
            "{args:?}: one document, one line"
        );
    }
}
