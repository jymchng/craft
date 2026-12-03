//! `craft doctor`: is this installation usable, and if not, what to do.
//!
//! Local checks (direct mode) look at directories, permissions, the
//! configuration, credential *references* (never the secrets), external tools
//! and the daemon's files. When a daemon answers, remote checks go through
//! the protocol (`system.version`, `diagnostics.run`). Every warning and
//! failure carries a remediation hint; any failure makes the exit code
//! non-zero.

use std::path::Path;

use craft_config::{CraftConfig, CredentialRef, ExecutorKind, Severity};
use serde_json::json;

use super::params;
use crate::cli::DoctorArgs;
use crate::connect::{self, ConnectionKind, SOCKET_ENV};
use crate::context::Ctx;
use crate::daemon::manager::DAEMON_BIN_ENV;
use crate::daemon::{DaemonFiles, Manager, State, resolve_daemon_bin};
use crate::error::{CliError, ExitCode};
use crate::output::schema::{DoctorCheck, DoctorCounts, DoctorOutput};
use crate::output::table::Table;
use crate::output::time::duration_long;
use crate::ownership;

/// Check statuses.
const OK: &str = "ok";
const WARN: &str = "warn";
const FAIL: &str = "fail";
const SKIP: &str = "skip";

fn check(id: impl Into<String>, status: &str, summary: impl Into<String>) -> DoctorCheck {
    DoctorCheck {
        id: id.into(),
        status: status.to_owned(),
        summary: summary.into(),
        hint: None,
    }
}

fn hinted(
    id: impl Into<String>,
    status: &str,
    summary: impl Into<String>,
    hint: impl Into<String>,
) -> DoctorCheck {
    DoctorCheck {
        hint: Some(hint.into()),
        ..check(id, status, summary)
    }
}

/// Reports the first line of `<tool> --version`, or `None` when the tool
/// cannot be run.
#[must_use]
pub fn tool_version(tool: &str) -> Option<String> {
    let output = std::process::Command::new(tool)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .map(|line| line.trim().to_owned())
}

fn directory_checks(ctx: &Ctx, checks: &mut Vec<DoctorCheck>) {
    let config_dir = ctx.paths.config_dir();
    checks.push(if config_dir.is_dir() {
        check("paths.config_dir", OK, config_dir.display().to_string())
    } else {
        hinted(
            "paths.config_dir",
            WARN,
            format!("{} does not exist", config_dir.display()),
            "create it with: craft init",
        )
    });
    let private: [(&str, &Path); 3] = [
        ("paths.data_dir", ctx.paths.data_dir()),
        ("paths.state_dir", ctx.paths.state_dir()),
        ("paths.runtime_dir", ctx.paths.runtime_dir()),
    ];
    // The runtime directory is chosen among candidates: say what was
    // refused on the way, and fail when none is usable.
    let runtime_dir_problem = match ctx.paths.runtime_dir_outcome() {
        Some(Err(error)) => Some(hinted(
            "paths.runtime_dir",
            FAIL,
            error.to_string(),
            craft_config::runtime_dir::general_advice(),
        )),
        Some(Ok(selection)) if !selection.warnings().is_empty() => Some(hinted(
            "paths.runtime_dir",
            WARN,
            selection.warnings().join("; "),
            craft_config::runtime_dir::general_advice(),
        )),
        _ => None,
    };
    for (id, path) in private {
        if id == "paths.runtime_dir"
            && let Some(problem) = runtime_dir_problem.clone()
        {
            checks.push(problem);
            continue;
        }
        checks.push(if std::fs::symlink_metadata(path).is_err() {
            hinted(
                id,
                WARN,
                format!("{} does not exist", path.display()),
                "create it with: craft init",
            )
        } else {
            match ownership::check_private_dir(path) {
                Ok(()) => check(id, OK, format!("{} (private)", path.display())),
                Err(why) => hinted(id, FAIL, why, format!("chmod 700 {}", path.display())),
            }
        });
    }
}

fn config_checks(ctx: &Ctx, checks: &mut Vec<DoctorCheck>) -> CraftConfig {
    let file = ctx.user_config_file();
    checks.push(if file.is_file() {
        check("config.file", OK, file.display().to_string())
    } else {
        hinted(
            "config.file",
            WARN,
            format!(
                "{} does not exist; built-in defaults are used",
                file.display()
            ),
            "create it with: craft init",
        )
    });
    match ctx.config_loader().load_outcome() {
        Err(error) => {
            checks.push(hinted(
                "config.valid",
                FAIL,
                error.to_string(),
                "fix the file; details: craft config validate",
            ));
            CraftConfig::default()
        }
        Ok(outcome) => {
            let count = |severity| {
                outcome
                    .diagnostics
                    .iter()
                    .filter(|d| d.severity == severity)
                    .count()
            };
            let (errors, warnings) = (count(Severity::Error), count(Severity::Warning));
            checks.push(if errors > 0 {
                hinted(
                    "config.valid",
                    FAIL,
                    format!("{errors} error(s), {warnings} warning(s)"),
                    "details: craft config validate",
                )
            } else if warnings > 0 {
                hinted(
                    "config.valid",
                    WARN,
                    format!("valid with {warnings} warning(s)"),
                    "details: craft config validate",
                )
            } else {
                check("config.valid", OK, "valid")
            });
            outcome.config.filter(|_| errors == 0).unwrap_or_default()
        }
    }
}

/// Checks that a credential reference can be resolved, without reading or
/// printing the secret itself.
fn credential_check(ctx: &Ctx, id: String, reference: &CredentialRef) -> DoctorCheck {
    match reference {
        CredentialRef::Env(name) => {
            if ctx.env_var(name).is_some() {
                check(id, OK, format!("environment variable {name} is set"))
            } else {
                hinted(
                    id,
                    FAIL,
                    format!("environment variable {name} is not set"),
                    format!("export {name} in the environment of the daemon and of this shell"),
                )
            }
        }
        CredentialRef::File(path) => match std::fs::metadata(path) {
            Err(error) => hinted(
                id,
                FAIL,
                format!(
                    "credential file {} is not readable: {error}",
                    path.display()
                ),
                "create the file or fix the reference in the configuration",
            ),
            Ok(_) => match ownership::check_private_file(path) {
                Ok(()) => check(id, OK, format!("credential file {} exists", path.display())),
                Err(why) => hinted(id, WARN, why, format!("chmod 600 {}", path.display())),
            },
        },
        CredentialRef::Keyring(entry) => check(
            id,
            SKIP,
            format!("keyring entry {entry} cannot be verified by the CLI"),
        ),
    }
}

fn credential_checks(ctx: &Ctx, config: &CraftConfig, checks: &mut Vec<DoctorCheck>) {
    if config.server.auth.mode == craft_config::AuthMode::Token {
        checks.push(match &config.server.auth.token {
            Some(reference) => credential_check(ctx, "server.auth.token".to_owned(), reference),
            None => hinted(
                "server.auth.token",
                FAIL,
                "server.auth.mode is \"token\" but no token reference is configured",
                "set server.auth.token = { env = \"CRAFT_TOKEN\" }",
            ),
        });
    }
    let enabled: Vec<_> = config.providers.iter().filter(|p| p.enabled).collect();
    if enabled.is_empty() {
        checks.push(hinted(
            "providers",
            WARN,
            "no provider is configured; sessions cannot call a model",
            "add a [[providers]] entry (see docs/getting-started/configuration.md)",
        ));
    }
    for provider in enabled {
        let id = format!("providers.{}", provider.name);
        checks.push(match &provider.api_key {
            Some(reference) => credential_check(ctx, id, reference),
            None => check(id, OK, "no credential reference (none required?)"),
        });
    }
}

fn tool_checks(
    config: &CraftConfig,
    tools: &dyn Fn(&str) -> Option<String>,
    checks: &mut Vec<DoctorCheck>,
) {
    checks.push(match tools("git") {
        Some(version) => check("tools.git", OK, version),
        None => hinted(
            "tools.git",
            WARN,
            "git was not found on PATH",
            "install git; worktrees, diffs and checkpoints need it",
        ),
    });
    let needs_docker = config.execution.default_executor == ExecutorKind::Container;
    checks.push(match (tools("docker"), needs_docker) {
        (Some(version), _) => check("tools.docker", OK, version),
        (None, true) => hinted(
            "tools.docker",
            FAIL,
            "docker was not found but execution.default_executor is \"container\"",
            "install docker or change execution.default_executor",
        ),
        (None, false) => check(
            "tools.docker",
            SKIP,
            "docker not found (only needed for the container executor)",
        ),
    });
}

/// The checks that need no daemon. Returns them with the configuration in
/// effect (defaults when it is unusable).
pub fn local_checks(
    ctx: &Ctx,
    tools: &dyn Fn(&str) -> Option<String>,
) -> (Vec<DoctorCheck>, CraftConfig) {
    let mut checks = Vec::new();
    directory_checks(ctx, &mut checks);
    let config = config_checks(ctx, &mut checks);
    credential_checks(ctx, &config, &mut checks);
    tool_checks(&config, tools, &mut checks);

    let exe = std::env::current_exe().ok();
    let found = resolve_daemon_bin(
        None,
        ctx.env_var(DAEMON_BIN_ENV).as_deref(),
        exe.as_deref(),
        ctx.env_var("PATH").as_deref(),
    );
    checks.push(match found {
        Ok(path) => check("daemon.binary", OK, path.display().to_string()),
        Err(error) => DoctorCheck {
            hint: error.hint,
            ..check("daemon.binary", WARN, error.message)
        },
    });
    (checks, config)
}

async fn daemon_check(manager: &Manager, checks: &mut Vec<DoctorCheck>) -> bool {
    match manager.inspect().await {
        Err(error) => {
            checks.push(DoctorCheck {
                hint: error.hint,
                ..check("daemon.state", FAIL, error.message)
            });
            false
        }
        Ok(inspection) => {
            let stale: Vec<String> = inspection
                .stale
                .iter()
                .map(|s| format!("{}: {}", s.path.display(), s.reason))
                .collect();
            match inspection.state {
                State::Running => {
                    let uptime = inspection
                        .health
                        .as_ref()
                        .map(|h| duration_long(h.uptime_secs))
                        .unwrap_or_default();
                    let pid = inspection
                        .pid
                        .map_or_else(|| "unknown".to_owned(), |p| p.to_string());
                    checks.push(check(
                        "daemon.state",
                        OK,
                        format!(
                            "running (pid {pid}, up {uptime}, socket {})",
                            manager.files.socket.display()
                        ),
                    ));
                    if !stale.is_empty() {
                        checks.push(hinted(
                            "daemon.files",
                            WARN,
                            format!("stale files: {}", stale.join("; ")),
                            "they are removed by the next `craft daemon restart`",
                        ));
                    }
                    true
                }
                State::Starting => {
                    checks.push(hinted(
                        "daemon.state",
                        FAIL,
                        format!("present but not answering: {}", inspection.notes.join("; ")),
                        "see `craft daemon logs`; stop it with `craft daemon stop --force`",
                    ));
                    false
                }
                State::Stale => {
                    checks.push(hinted(
                        "daemon.state",
                        FAIL,
                        format!("not running, stale files left: {}", stale.join("; ")),
                        "`craft daemon start` removes them and starts the daemon",
                    ));
                    false
                }
                State::Stopped => {
                    checks.push(hinted(
                        "daemon.state",
                        WARN,
                        "not running",
                        "start it with: craft daemon start",
                    ));
                    false
                }
            }
        }
    }
}

async fn remote_checks(ctx: &mut Ctx, checks: &mut Vec<DoctorCheck>) {
    let client = match connect::connect_as(ctx, ConnectionKind::OneShot).await {
        Ok((client, _)) => client,
        Err(error) => {
            checks.push(DoctorCheck {
                hint: error.hint,
                ..check("daemon.connect", FAIL, error.message)
            });
            return;
        }
    };
    checks.push(match client.system().version().await {
        Ok(version) => {
            let range = super::version::range(version.protocol);
            check(
                "daemon.connect",
                OK,
                format!(
                    "authenticated; daemon {} (protocol {}-{}, using {})",
                    version.server_version,
                    range.min,
                    range.max,
                    client.server_info().protocol_version.get()
                ),
            )
        }
        Err(error) => check("daemon.connect", FAIL, CliError::from(error).message),
    });
    let request = params(json!({"areas": []}));
    let report = match request {
        Ok(request) => client
            .diagnostics()
            .run(request)
            .await
            .map_err(CliError::from),
        Err(error) => Err(error),
    };
    client.close().await;
    match report {
        Err(error) if error.code == ExitCode::Unsupported => checks.push(check(
            "remote.diagnostics",
            SKIP,
            "this daemon does not offer diagnostics.run",
        )),
        Err(error) => checks.push(DoctorCheck {
            hint: error.hint,
            ..check("remote.diagnostics", FAIL, error.message)
        }),
        Ok(result) => {
            if result.report.findings.is_empty() {
                checks.push(check("remote.diagnostics", OK, "no findings"));
            }
            for finding in result.report.findings {
                let value = serde_json::to_value(&finding).unwrap_or_default();
                let status = match value["severity"].as_str() {
                    Some("error") => FAIL,
                    Some("warning") => WARN,
                    _ => OK,
                };
                checks.push(DoctorCheck {
                    id: format!(
                        "remote.{}.{}",
                        value["area"].as_str().unwrap_or("unknown"),
                        finding.code
                    ),
                    status: status.to_owned(),
                    summary: finding.summary,
                    hint: finding.remediation,
                });
            }
        }
    }
}

fn summarize(checks: Vec<DoctorCheck>, strict: bool) -> DoctorOutput {
    let count = |status: &str| checks.iter().filter(|c| c.status == status).count();
    let counts = DoctorCounts {
        ok: count(OK),
        warn: count(WARN),
        fail: count(FAIL),
        skip: count(SKIP),
    };
    DoctorOutput {
        ok: counts.fail == 0 && (!strict || counts.warn == 0),
        counts,
        checks,
    }
}

/// Runs `craft doctor`.
pub async fn run(ctx: &mut Ctx, args: &DoctorArgs) -> Result<(), CliError> {
    let (mut checks, config) = local_checks(ctx, &tool_version);

    if cfg!(unix) && ctx.global.url.is_none() {
        let socket = ctx
            .global
            .socket
            .clone()
            .or_else(|| ctx.env_var(SOCKET_ENV).map(std::path::PathBuf::from));
        let files = DaemonFiles::resolve(&ctx.paths, &config, socket.as_deref());
        let running = daemon_check(&Manager::new(files), &mut checks).await;
        if running && !args.local {
            remote_checks(ctx, &mut checks).await;
        }
    } else if !args.local {
        remote_checks(ctx, &mut checks).await;
    }

    let output = summarize(checks, args.strict);
    ctx.out.emit("doctor", &output, |_, out| {
        let mut table = Table::new(&["STATUS", "CHECK", "RESULT"]);
        for c in &output.checks {
            table.row(vec![c.status.clone(), c.id.clone(), c.summary.clone()]);
        }
        let mut text = table.render(out.color());
        for c in output
            .checks
            .iter()
            .filter(|c| c.status == WARN || c.status == FAIL)
        {
            if let Some(hint) = &c.hint {
                text.push_str(&format!("\n{} {}: {hint}", c.status, c.id));
            }
        }
        text.push_str(&format!(
            "\n\n{} ok, {} warning(s), {} failure(s), {} skipped\n",
            output.counts.ok, output.counts.warn, output.counts.fail, output.counts.skip
        ));
        text
    })?;
    if output.ok {
        Ok(())
    } else if output.counts.fail > 0 {
        Err(CliError::generic(format!(
            "{} check(s) failed",
            output.counts.fail
        )))
    } else {
        Err(CliError::generic(format!(
            "{} warning(s) (--strict)",
            output.counts.warn
        )))
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    use craft_config::CraftPaths;

    use super::*;
    use crate::cli::{GlobalArgs, InitArgs};
    use crate::output::Output;

    const FAKE_KEY: &str = "doctor-test-key-value";

    fn ctx(root: &Path, env: &'static [(&'static str, &'static str)]) -> Ctx {
        let (out, _, _) = Output::buffered(false, true);
        Ctx::new(GlobalArgs::default(), CraftPaths::rooted(root), out).with_env(Arc::new(
            move |name| {
                env.iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| (*v).to_owned())
            },
        ))
    }

    fn status<'a>(checks: &'a [DoctorCheck], id: &str) -> &'a DoctorCheck {
        checks
            .iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("no check {id} in {checks:?}"))
    }

    fn no_tools(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn empty_environment_warns_and_points_at_init() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = ctx(tmp.path(), &[]);
        let (checks, _) = local_checks(&ctx, &no_tools);
        for id in [
            "paths.config_dir",
            "paths.data_dir",
            "paths.runtime_dir",
            "config.file",
        ] {
            let c = status(&checks, id);
            assert_eq!(c.status, WARN, "{id}");
            assert!(c.hint.as_deref().unwrap().contains("craft init"));
        }
        assert_eq!(status(&checks, "config.valid").status, OK);
        assert_eq!(status(&checks, "providers").status, WARN);
        assert_eq!(status(&checks, "tools.git").status, WARN);
        assert_eq!(status(&checks, "tools.docker").status, SKIP);
        let summary = summarize(checks.clone(), false);
        assert!(summary.ok, "warnings alone do not fail");
        assert!(
            !summarize(checks, true).ok,
            "--strict turns warnings into failure"
        );
    }

    #[test]
    fn initialised_environment_passes_and_insecure_dirs_fail() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = ctx(tmp.path(), &[]);
        crate::commands::init::run(&mut ctx, &InitArgs::default()).unwrap();
        let tools = |tool: &str| Some(format!("{tool} version 1.0"));
        let (checks, _) = local_checks(&ctx, &tools);
        for id in [
            "paths.data_dir",
            "paths.state_dir",
            "paths.runtime_dir",
            "config.file",
        ] {
            assert_eq!(status(&checks, id).status, OK, "{id}");
        }
        assert_eq!(status(&checks, "tools.git").summary, "git version 1.0");

        let runtime = ctx.paths.runtime_dir().to_path_buf();
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (checks, _) = local_checks(&ctx, &tools);
        let c = status(&checks, "paths.runtime_dir");
        assert_eq!(c.status, FAIL);
        assert!(c.hint.as_deref().unwrap().starts_with("chmod 700"));
        assert!(!summarize(checks, false).ok);
    }

    #[test]
    fn credential_references_are_checked_without_printing_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        let config_dir = tmp.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(
            config_dir.join("config.toml"),
            r#"
[[providers]]
name = "with-env"
kind = "anthropic"
api_key = { env = "PROVIDER_KEY" }

[[providers]]
name = "missing-env"
kind = "openai"
api_key = { env = "ABSENT_KEY" }

[[providers]]
name = "in-keyring"
kind = "openai"
api_key = { keyring = "craft/openai" }

[execution]
default_executor = "container"
"#,
        )
        .unwrap();
        let ctx = ctx(tmp.path(), &[("PROVIDER_KEY", FAKE_KEY)]);
        let (checks, _) = local_checks(&ctx, &no_tools);
        assert_eq!(status(&checks, "config.valid").status, OK, "{checks:?}");
        assert_eq!(status(&checks, "providers.with-env").status, OK);
        let missing = status(&checks, "providers.missing-env");
        assert_eq!(missing.status, FAIL);
        assert!(missing.hint.as_deref().unwrap().contains("ABSENT_KEY"));
        assert_eq!(status(&checks, "providers.in-keyring").status, SKIP);
        assert_eq!(status(&checks, "tools.docker").status, FAIL);
        let printed = serde_json::to_string(&checks).unwrap();
        assert!(
            !printed.contains(FAKE_KEY),
            "a secret value reached the output"
        );
    }

    #[test]
    fn invalid_configuration_fails_with_a_pointer_to_validate() {
        let tmp = tempfile::tempdir().unwrap();
        let config_dir = tmp.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(config_dir.join("config.toml"), "[server]\nprot = 1\n").unwrap();
        let ctx = ctx(tmp.path(), &[]);
        let (checks, _) = local_checks(&ctx, &no_tools);
        let c = status(&checks, "config.valid");
        assert_eq!(c.status, FAIL);
        assert!(c.hint.as_deref().unwrap().contains("craft config validate"));
    }
}
