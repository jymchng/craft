//! `craft daemon start|stop|restart|status|logs|install|uninstall`
//! (direct mode: process management only; see [`crate::daemon`]).

use std::path::PathBuf;
use std::time::Duration;

use serde_json::json;

use super::params;
use crate::cli::{
    DaemonCommand, DaemonInstallArgs, DaemonLaunchArgs, DaemonLogsArgs, DaemonStopArgs,
};
use crate::connect::{self, SOCKET_ENV};
use crate::context::Ctx;
use crate::daemon::manager::DAEMON_BIN_ENV;
use crate::daemon::service::{self, ServiceManager, ServiceSpec};
use crate::daemon::{DaemonFiles, Launch, Manager, State, logs, resolve_daemon_bin};
use crate::error::{CliError, ExitCode};
use crate::output::schema::{DaemonActionOutput, DaemonServiceOutput, DaemonStatusOutput};
use crate::output::table::key_values;
use crate::output::time::duration_long;

/// Statuses of sessions that still have work to do; `daemon status` counts
/// them so the user knows what a stop would interrupt.
const ACTIVE_STATUSES: [&str; 5] = [
    "queued",
    "running",
    "waiting_for_approval",
    "waiting_for_input",
    "recovering",
];

/// Runs a `craft daemon` command.
pub async fn run(ctx: &mut Ctx, command: DaemonCommand) -> Result<(), CliError> {
    match command {
        DaemonCommand::Install(args) => return install(ctx, &args),
        DaemonCommand::Uninstall(args) => return uninstall(ctx, &args),
        _ => {}
    }
    if !cfg!(unix) {
        return Err(CliError::unsupported(
            "daemon process management is only implemented on unix platforms",
        )
        .with_hint("run the daemon executable directly and connect with --url"));
    }
    if matches!(command, DaemonCommand::Start(_)) {
        establish_runtime_dir(ctx)?;
    }
    let manager = manager(ctx)?;
    match command {
        DaemonCommand::Start(args) => start(ctx, &manager, &args.launch, args.foreground).await,
        DaemonCommand::Stop(args) => {
            let output = stop(ctx, &manager, &args, "stop").await?;
            emit_action(ctx, "daemon.stop", &output)
        }
        DaemonCommand::Restart(args) => {
            let stopped = stop(ctx, &manager, &args.stop, "restart").await?;
            for line in &stopped.cleaned {
                ctx.out.note(line);
            }
            if stopped.result == "stopped" {
                ctx.out.note("daemon stopped; starting it again");
            }
            // The stopped daemon may have run in a lower-priority directory
            // that is no longer preferred: choose again before starting.
            establish_runtime_dir(ctx)?;
            let manager = self::manager(ctx)?;
            start(ctx, &manager, &args.launch, false).await
        }
        DaemonCommand::Status => status(ctx, &manager).await,
        DaemonCommand::Logs(args) => daemon_logs(ctx, &manager, &args).await,
        DaemonCommand::Install(_) | DaemonCommand::Uninstall(_) => Ok(()),
    }
}

/// Chooses and creates the runtime directory before a daemon is started
/// (`docs/research/tui/claude-code-daemon-directories.md`): each refused
/// candidate is printed as a warning naming the remedy, and the daemon is
/// then started with `CRAFT_RUNTIME_DIR` set to the directory chosen here.
///
/// # Errors
/// When the explicit `CRAFT_RUNTIME_DIR` is refused or no candidate is
/// usable: a daemon needs a private socket directory, so this never degrades.
pub(crate) fn establish_runtime_dir(ctx: &mut Ctx) -> Result<(), CliError> {
    match ctx.paths.establish_runtime_dir() {
        Ok(selection) => {
            for line in selection.warnings() {
                ctx.out.note(&format!("warning: {line}"));
            }
            Ok(())
        }
        Err(error) => Err(CliError::generic(error.to_string())
            .with_hint(craft_config::runtime_dir::general_advice())),
    }
}

/// The runtime directory as clients see it, for `craft daemon status`:
/// what was refused on the way to it, or why none is usable.
fn runtime_dir_notes(ctx: &Ctx) -> Vec<String> {
    match ctx.paths.runtime_dir_outcome() {
        Some(Ok(selection)) => selection.warnings(),
        Some(Err(error)) => vec![error.to_string()],
        None => Vec::new(),
    }
}

fn manager(ctx: &mut Ctx) -> Result<Manager, CliError> {
    if ctx.global.url.is_some() {
        return Err(CliError::usage(
            "daemon management works on the local unix socket; --url cannot be used here",
        ));
    }
    let config = ctx.config_or_default();
    let socket = ctx
        .global
        .socket
        .clone()
        .or_else(|| ctx.env_var(SOCKET_ENV).map(PathBuf::from));
    let files = DaemonFiles::resolve(&ctx.paths, &config, socket.as_deref());
    Ok(Manager::new(files))
}

fn path_env(ctx: &Ctx) -> Vec<(String, String)> {
    let paths = &ctx.paths;
    [
        ("CRAFT_CONFIG_DIR", paths.config_dir()),
        ("CRAFT_DATA_DIR", paths.data_dir()),
        ("CRAFT_STATE_DIR", paths.state_dir()),
        ("CRAFT_RUNTIME_DIR", paths.runtime_dir()),
    ]
    .into_iter()
    .map(|(key, path)| (key.to_owned(), path.display().to_string()))
    .collect()
}

fn daemon_bin(ctx: &Ctx, flag: Option<&std::path::Path>) -> Result<PathBuf, CliError> {
    let env = ctx.env_var(DAEMON_BIN_ENV);
    let exe = std::env::current_exe().ok();
    let path_var = ctx.env_var("PATH");
    resolve_daemon_bin(flag, env.as_deref(), exe.as_deref(), path_var.as_deref())
}

fn launch(
    ctx: &Ctx,
    manager: &Manager,
    args: &DaemonLaunchArgs,
    foreground: bool,
) -> Result<Launch, CliError> {
    // The daemon's own flags (see the contract in `crate::daemon`): the
    // socket this CLI will poll, and the configuration file when the user
    // selected one. Anything after `--` is passed through unchanged.
    let mut daemon_args = vec![
        "--socket".to_owned(),
        manager.files.socket.display().to_string(),
    ];
    if let Some(config) = &ctx.global.config {
        daemon_args.push("--config".to_owned());
        daemon_args.push(config.display().to_string());
    }
    daemon_args.extend(args.daemon_args.iter().cloned());
    Ok(Launch {
        bin: daemon_bin(ctx, args.daemon_bin.as_deref())?,
        args: daemon_args,
        env: path_env(ctx),
        foreground,
        ready_timeout: Duration::from_secs(args.wait_timeout.max(1)),
    })
}

fn action_output(manager: &Manager, action: &str, result: &str) -> DaemonActionOutput {
    DaemonActionOutput {
        action: action.to_owned(),
        result: result.to_owned(),
        pid: None,
        stop_method: None,
        socket: manager.files.socket.display().to_string(),
        log_file: manager.files.log_file.display().to_string(),
        cleaned: Vec::new(),
    }
}

fn emit_action(ctx: &mut Ctx, command: &str, output: &DaemonActionOutput) -> Result<(), CliError> {
    ctx.out.emit(command, output, |_, out| {
        let pid = output.pid.map(|p| p.to_string()).unwrap_or_default();
        let mut pairs = vec![
            ("daemon".to_owned(), output.result.replace('_', " ")),
            ("pid".to_owned(), pid),
            (
                "stopped by".to_owned(),
                output.stop_method.clone().unwrap_or_default(),
            ),
            ("socket".to_owned(), output.socket.clone()),
        ];
        if output.action != "stop" {
            pairs.push(("log".to_owned(), output.log_file.clone()));
        }
        let mut text = key_values(&pairs, out.color());
        for line in &output.cleaned {
            text.push_str(line);
            text.push('\n');
        }
        text
    })
}

async fn start(
    ctx: &mut Ctx,
    manager: &Manager,
    args: &DaemonLaunchArgs,
    foreground: bool,
) -> Result<(), CliError> {
    let launch = launch(ctx, manager, args, foreground)?;
    let mut notes = Vec::new();
    let started = if foreground {
        // Foreground notes must appear while the daemon runs, not after.
        let out = &mut ctx.out;
        manager.start(&launch, &mut |line| out.note(line)).await
    } else {
        manager
            .start(&launch, &mut |line| notes.push(line.to_owned()))
            .await
    };
    for line in &notes {
        ctx.out.note(line);
    }
    let started = started?;
    let mut output = action_output(manager, "start", "started");
    output.pid = Some(started.pid);
    output.cleaned = started.cleaned;
    match started.exited {
        None => emit_action(ctx, "daemon.start", &output),
        Some(code) => {
            output.result = "exited".to_owned();
            emit_action(ctx, "daemon.start", &output)?;
            match code {
                Some(0) => Ok(()),
                Some(code) => Err(CliError::generic(format!(
                    "the daemon exited with status {code}"
                ))),
                // Killed by a signal: after Ctrl-C this is the expected end.
                None => Ok(()),
            }
        }
    }
}

/// Starts the local daemon in the background for a command that needs one
/// (`craft -p`), with the same launch rules as `craft daemon start`. A daemon
/// that another command started meanwhile counts as success (exit code
/// `conflict` from the manager with a running daemon).
///
/// # Errors
/// Not on unix, `--url` in use, the executable cannot be found, or the daemon
/// does not become ready.
pub(crate) async fn autostart(ctx: &mut Ctx) -> Result<(), CliError> {
    if !cfg!(unix) {
        return Err(CliError::unsupported(
            "starting the daemon automatically is only implemented on unix platforms",
        ));
    }
    establish_runtime_dir(ctx)?;
    let manager = manager(ctx)?;
    let args = DaemonLaunchArgs {
        wait_timeout: 30,
        ..DaemonLaunchArgs::default()
    };
    ctx.out.note(&format!(
        "starting the craft daemon ({})",
        manager.files.socket.display()
    ));
    let launch = launch(ctx, &manager, &args, false)?;
    let mut notes = Vec::new();
    let started = manager
        .start(&launch, &mut |line| notes.push(line.to_owned()))
        .await;
    for line in &notes {
        ctx.out.note(line);
    }
    match started {
        Ok(_) => Ok(()),
        Err(error) if error.code == ExitCode::Conflict && error.message.contains("running") => {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

async fn stop(
    ctx: &mut Ctx,
    manager: &Manager,
    args: &DaemonStopArgs,
    action: &str,
) -> Result<DaemonActionOutput, CliError> {
    let timeout = Duration::from_secs(args.stop_timeout.max(1));
    let out = &mut ctx.out;
    let stopped = manager
        .stop(timeout, args.force, &mut |line| out.note(line))
        .await?;
    let result = if stopped.was_running {
        "stopped"
    } else {
        "not_running"
    };
    let mut output = action_output(manager, action, result);
    output.pid = stopped.pid;
    output.stop_method = stopped.method.map(str::to_owned);
    output.cleaned = stopped.cleaned;
    Ok(output)
}

/// What only the protocol can tell: version and active sessions.
async fn remote_status(manager: &Manager, output: &mut DaemonStatusOutput) -> Result<(), CliError> {
    let client = connect::connect_local_owner(&manager.files.socket, manager.probe_timeout).await?;
    let result = async {
        let version = client.system().version().await?;
        output.protocol = Some(super::version::range(version.protocol));
        output.server_version = Some(version.server_version);
        let request = params(json!({
            "filter": {"status": ACTIVE_STATUSES},
            "limit": craft_protocol::pagination::MAX_PAGE_LIMIT,
        }))?;
        let sessions = client.sessions().list(request).await?;
        output.active_sessions = Some(sessions.items.len() as u64);
        output.active_sessions_truncated = sessions.page.next_cursor.is_some();
        Ok::<(), CliError>(())
    }
    .await;
    client.close().await;
    result
}

async fn status(ctx: &mut Ctx, manager: &Manager) -> Result<(), CliError> {
    let inspection = manager.inspect().await?;
    let files = &manager.files;
    let mut output = DaemonStatusOutput {
        state: inspection.state.name().to_owned(),
        managed: inspection.pid.is_some(),
        pid: inspection.pid,
        uptime_secs: inspection.health.as_ref().map(|h| h.uptime_secs),
        server_version: None,
        protocol: None,
        health: inspection
            .health
            .as_ref()
            .and_then(|h| serde_json::to_value(h.status).ok())
            .and_then(|v| v.as_str().map(str::to_owned)),
        active_sessions: None,
        active_sessions_truncated: false,
        socket: files.socket.display().to_string(),
        pid_file: files.pid_file.display().to_string(),
        log_file: files.log_file.display().to_string(),
        runtime_dir: files.runtime_dir.display().to_string(),
        runtime_dir_source: ctx.paths.runtime_dir_source().name().to_owned(),
        notes: runtime_dir_notes(ctx),
    };
    output.notes.extend(inspection.notes.iter().cloned());
    for stale in &inspection.stale {
        output.notes.push(format!(
            "stale {}: {} (removed by the next `craft daemon start` or `stop`)",
            stale.path.display(),
            stale.reason
        ));
    }
    if inspection.state == State::Running
        && let Err(error) = remote_status(manager, &mut output).await
    {
        output.notes.push(format!(
            "version and sessions unavailable: {}",
            error.message
        ));
    }
    ctx.out.emit("daemon.status", &output, |_, out| {
        let sessions = output.active_sessions.map_or_else(String::new, |n| {
            format!(
                "{n}{}",
                if output.active_sessions_truncated {
                    "+"
                } else {
                    ""
                }
            )
        });
        let pid = match (output.pid, output.state.as_str()) {
            (Some(pid), _) => pid.to_string(),
            (None, "running") => "unknown".to_owned(),
            (None, _) => String::new(),
        };
        let pairs = vec![
            ("daemon".to_owned(), output.state.clone()),
            ("pid".to_owned(), pid),
            (
                "uptime".to_owned(),
                output.uptime_secs.map(duration_long).unwrap_or_default(),
            ),
            (
                "health".to_owned(),
                output.health.clone().unwrap_or_default(),
            ),
            (
                "version".to_owned(),
                output.server_version.clone().unwrap_or_default(),
            ),
            (
                "protocol".to_owned(),
                output
                    .protocol
                    .map(|p| format!("{}-{}", p.min, p.max))
                    .unwrap_or_default(),
            ),
            ("active sessions".to_owned(), sessions),
            (
                "runtime dir".to_owned(),
                format!("{} ({})", output.runtime_dir, output.runtime_dir_source),
            ),
            ("socket".to_owned(), output.socket.clone()),
            ("pid file".to_owned(), output.pid_file.clone()),
            ("log".to_owned(), output.log_file.clone()),
        ];
        let mut text = key_values(&pairs, out.color());
        for note in &output.notes {
            text.push_str(&format!("note: {note}\n"));
        }
        text
    })?;
    match inspection.state {
        State::Running => Ok(()),
        State::Starting => Err(CliError::new(
            ExitCode::Connection,
            "the daemon is present but not answering",
        )
        .with_hint("see `craft daemon logs`; stop it with `craft daemon stop --force`")),
        State::Stopped | State::Stale => Err(CliError::connection("the daemon is not running")),
    }
}

async fn daemon_logs(
    ctx: &mut Ctx,
    manager: &Manager,
    args: &DaemonLogsArgs,
) -> Result<(), CliError> {
    let path = manager.files.log_file.clone();
    let (text, mut offset) = logs::tail(&path, args.lines).map_err(|e| {
        let error = CliError::io("read", &path, &e);
        if e.kind() == std::io::ErrorKind::NotFound {
            CliError::new(ExitCode::NotFound, error.message).with_hint(
                "the log file is written by `craft daemon start` in background mode; a \
                 foreground daemon logs to its terminal",
            )
        } else {
            error
        }
    })?;
    ctx.out.raw(&text)?;
    if !args.follow {
        return Ok(());
    }
    let interrupt = super::interrupted();
    tokio::pin!(interrupt);
    loop {
        tokio::select! {
            () = &mut interrupt => return Err(CliError::interrupted()),
            () = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
        match logs::read_appended(&path, offset) {
            Ok((text, next)) => {
                offset = next;
                if !text.is_empty() {
                    ctx.out.raw(&text)?;
                }
            }
            // The file may be rotated away for a moment; keep following.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => offset = 0,
            Err(error) => return Err(CliError::io("read", &path, &error)),
        }
    }
}

fn service_target(ctx: &Ctx) -> (ServiceManager, Option<PathBuf>) {
    let manager = ServiceManager::current();
    let path = service::definition_path(
        manager,
        ctx.env_var("XDG_CONFIG_HOME").as_deref(),
        ctx.env_var("HOME").as_deref(),
    );
    (manager, path)
}

fn emit_service(
    ctx: &mut Ctx,
    command: &str,
    output: &DaemonServiceOutput,
) -> Result<(), CliError> {
    ctx.out.emit(command, output, |_, _| {
        let mut text = String::new();
        if output.dry_run
            && let Some(definition) = &output.definition
        {
            text.push_str(definition);
            text.push('\n');
        }
        let path = output.path.as_deref().unwrap_or("-");
        text.push_str(
            &match (output.action.as_str(), output.dry_run, output.changed) {
                (_, true, _) => format!("dry run: nothing written ({path})\n"),
                ("install", _, true) => format!("wrote {path}\n"),
                ("install", _, false) => format!("{path} is already up to date\n"),
                (_, _, true) => format!("removed {path}\n"),
                (_, _, false) => format!("{path} does not exist; nothing to remove\n"),
            },
        );
        if !output.next_steps.is_empty() {
            text.push_str("next steps (not run by craft):\n");
            for step in &output.next_steps {
                text.push_str(&format!("  {step}\n"));
            }
        }
        text
    })
}

/// `craft daemon install`: writes the per-user service definition. Never
/// needs root and never enables or starts the service.
fn install(ctx: &mut Ctx, args: &DaemonInstallArgs) -> Result<(), CliError> {
    let (manager, path) = service_target(ctx);
    let craft_exe = std::env::current_exe()
        .map_err(|e| CliError::generic(format!("cannot locate the craft executable: {e}")))?;
    let spec = ServiceSpec {
        craft_exe,
        daemon_bin: args.daemon_bin.clone(),
        environment: path_env(ctx),
    };
    let definition = service::definition(manager, &spec);
    let mut output = DaemonServiceOutput {
        action: "install".to_owned(),
        manager: manager.name().to_owned(),
        path: path.as_ref().map(|p| p.display().to_string()),
        definition: definition.clone(),
        changed: false,
        dry_run: args.dry_run,
        next_steps: Vec::new(),
    };
    let (Some(path), Some(definition)) = (path, definition) else {
        output.next_steps =
            service::enable_steps(ServiceManager::Unsupported, std::path::Path::new(""));
        emit_service(ctx, "daemon.install", &output)?;
        return if manager == ServiceManager::Unsupported {
            Err(CliError::unsupported(
                "no per-user service manager is supported on this platform",
            ))
        } else {
            Err(CliError::generic(
                "cannot determine where to install the service: HOME is not set",
            ))
        };
    };
    output.next_steps = service::enable_steps(manager, &path);
    if !args.dry_run {
        match std::fs::read_to_string(&path) {
            Ok(existing) if existing == definition => {}
            Ok(_) => {
                return Err(CliError::new(
                    ExitCode::Conflict,
                    format!("{} exists with different content", path.display()),
                )
                .with_hint(
                    "compare with `craft daemon install --dry-run`; remove the old one with \
                     `craft daemon uninstall`",
                ));
            }
            Err(_) => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| CliError::io("create", parent, &e))?;
                }
                std::fs::write(&path, &definition).map_err(|e| CliError::io("write", &path, &e))?;
                output.changed = true;
            }
        }
    }
    emit_service(ctx, "daemon.install", &output)
}

/// `craft daemon uninstall`: removes the definition. Never stops a daemon.
fn uninstall(ctx: &mut Ctx, args: &DaemonInstallArgs) -> Result<(), CliError> {
    let (manager, path) = service_target(ctx);
    let mut output = DaemonServiceOutput {
        action: "uninstall".to_owned(),
        manager: manager.name().to_owned(),
        path: path.as_ref().map(|p| p.display().to_string()),
        definition: None,
        changed: false,
        dry_run: args.dry_run,
        next_steps: Vec::new(),
    };
    let Some(path) = path else {
        emit_service(ctx, "daemon.uninstall", &output)?;
        return Err(CliError::unsupported(
            "no per-user service definition location is known on this platform or environment",
        ));
    };
    if path.exists() {
        // Disabling comes first, while the definition still exists.
        output.next_steps = service::disable_steps(manager, &path);
        if !args.dry_run {
            ctx.out.note(&format!(
                "if the service is enabled, disable it first: {}",
                output.next_steps.join(" && ")
            ));
            std::fs::remove_file(&path).map_err(|e| CliError::io("remove", &path, &e))?;
            output.changed = true;
            output.next_steps = match manager {
                ServiceManager::Systemd => vec!["systemctl --user daemon-reload".to_owned()],
                _ => Vec::new(),
            };
        }
    }
    emit_service(ctx, "daemon.uninstall", &output)
}
