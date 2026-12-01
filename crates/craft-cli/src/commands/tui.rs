//! `craft` with no command: connect and hand the client to the terminal UI.

use craft_tui::{TuiError, TuiOptions};

use crate::connect::{self, ConnectionKind};
use crate::context::Ctx;
use crate::error::{CliError, DAEMON_START_HINT, ExitCode};

/// Connects and runs the TUI. Without a running daemon the exact command to
/// start one is printed (exit 3); the CLI never starts a daemon implicitly.
pub async fn run(ctx: &mut Ctx) -> Result<(), CliError> {
    let (client, _) = connect::connect_as(ctx, ConnectionKind::Streaming)
        .await
        .map_err(|mut error| {
            if error.code == ExitCode::Connection {
                error.hint = Some(DAEMON_START_HINT.to_owned());
            }
            error
        })?;
    match craft_tui::run(client, TuiOptions::default()).await {
        Ok(()) => Ok(()),
        Err(TuiError::Client(error)) => Err(error.into()),
        Err(error) => Err(CliError::generic(error.to_string())
            .with_hint("every TUI feature is also available as a command; see: craft --help")),
    }
}
