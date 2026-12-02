//! `craft` with no command: connect and hand the client to the terminal UI.
//!
//! Launch flags pick what the TUI opens: `--continue` the latest session of
//! the current directory's workspace, `--resume <id>` that session,
//! `--resume` alone the session picker. `--model` and the tool lists are
//! applied to the chosen session (`session.update`) before the TUI starts.

use craft_tui::navigation::routes;
use craft_tui::{NavigationSnapshot, TuiError, TuiOptions};

use super::launch;
use crate::cli::LaunchArgs;
use crate::connect::{self, ConnectionKind};
use crate::context::Ctx;
use crate::error::{CliError, DAEMON_START_HINT, ExitCode};

/// The options handed to the TUI.
///
/// HOOK(tui-config): the TUI crate does not read configuration itself. Once
/// `craft_tui::TuiOptions` carries a plain `TuiConfig`, build it here from
/// `ctx.config_or_default()` (craft-config) and set it on the options. The
/// skeleton has no such field yet, so the defaults are passed.
fn tui_options(_ctx: &mut Ctx) -> TuiOptions {
    TuiOptions::default()
}

/// Connects and runs the TUI. Without a running daemon the exact command to
/// start one is printed (exit 3); the CLI never starts a daemon implicitly.
pub async fn run(ctx: &mut Ctx) -> Result<(), CliError> {
    run_with(ctx, &LaunchArgs::default()).await
}

/// Rejects launch flags that need a session when none is chosen.
fn check_launch(launch: &LaunchArgs) -> Result<(), CliError> {
    if launch.prompt.is_some() {
        return Err(CliError::usage(
            "an initial prompt for the terminal UI is not supported yet; run one headless turn \
             with: craft -p \"<prompt>\"",
        ));
    }
    let picks_session = launch.continue_session || launch.resume_id().is_some();
    let needs_session = launch.model.is_some()
        || !launch.tools.is_empty()
        || !launch.disallowed_tools.is_empty()
        || launch.workspace.is_some();
    if needs_session && !picks_session {
        return Err(CliError::usage(
            "--model, --tools, --disallowedTools and --workspace apply to a session: add \
             --continue or --resume <id> (or use -p)",
        ));
    }
    Ok(())
}

/// Connects, resolves the launch flags and runs the TUI.
pub async fn run_with(ctx: &mut Ctx, launch: &LaunchArgs) -> Result<(), CliError> {
    check_launch(launch)?;
    let (client, _) = connect::connect_as(ctx, ConnectionKind::Streaming)
        .await
        .map_err(|mut error| {
            if error.code == ExitCode::Connection {
                error.hint = Some(DAEMON_START_HINT.to_owned());
            }
            error
        })?;
    let mut options = tui_options(ctx);
    let opened = if let Some(id) = launch.resume_id() {
        match launch::resume_target(&client, id).await {
            Ok(session) => Some(session),
            Err(error) => {
                client.close().await;
                return Err(error);
            }
        }
    } else if launch.continue_session {
        match launch::continue_target(ctx, &client, launch).await {
            Ok(session) => Some(session),
            Err(error) => {
                client.close().await;
                return Err(error);
            }
        }
    } else {
        None
    };
    match opened {
        Some(session) => {
            let session = match launch::apply_overrides(&client, launch, session).await {
                Ok(session) => session,
                Err(error) => {
                    client.close().await;
                    return Err(error);
                }
            };
            options = options.with_open_session(session.id.to_string());
        }
        None if launch.resume.is_some() => {
            options = options.with_restore(NavigationSnapshot {
                route: routes::SESSIONS.to_owned(),
                session: None,
            });
        }
        None => {}
    }
    match craft_tui::run(client, options).await {
        Ok(()) => Ok(()),
        Err(TuiError::Client(error)) => Err(error.into()),
        Err(error) => Err(CliError::generic(error.to_string())
            .with_hint("every TUI feature is also available as a command; see: craft --help")),
    }
}
