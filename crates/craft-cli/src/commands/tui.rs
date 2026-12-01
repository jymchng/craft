//! `craft` with no command: connect and hand the client to the terminal UI.

use craft_tui::{Entry, TuiError, TuiOptions};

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
    run_entry(ctx, Entry::Conversation).await
}

/// `craft agents`: the terminal UI opened on the agent hub instead of a
/// conversation (`Esc` at the hub's root leaves; sessions keep running).
pub async fn run_agents(ctx: &mut Ctx) -> Result<(), CliError> {
    run_entry(ctx, Entry::Agents).await
}

async fn run_entry(ctx: &mut Ctx, entry: Entry) -> Result<(), CliError> {
    let (client, _) = connect::connect_as(ctx, ConnectionKind::Streaming)
        .await
        .map_err(|mut error| {
            if error.code == ExitCode::Connection {
                error.hint = Some(DAEMON_START_HINT.to_owned());
            }
            error
        })?;
    let options = tui_options(ctx).with_entry(entry);
    match craft_tui::run(client, options).await {
        Ok(()) => Ok(()),
        Err(TuiError::Client(error)) => Err(error.into()),
        Err(error) => Err(CliError::generic(error.to_string())
            .with_hint("every TUI feature is also available as a command; see: craft --help")),
    }
}
