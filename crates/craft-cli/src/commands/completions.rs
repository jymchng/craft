//! `craft completions <shell>`: a completion script generated from the clap
//! model, so it can never drift from the real command tree.

use clap::CommandFactory;
use clap_complete::Shell;

use crate::cli::Cli;
use crate::context::Ctx;
use crate::error::CliError;

/// The completion script for `shell`.
#[must_use]
pub fn script(shell: Shell) -> String {
    let mut command = Cli::command();
    let mut buffer = Vec::new();
    clap_complete::generate(shell, &mut command, "craft", &mut buffer);
    String::from_utf8_lossy(&buffer).into_owned()
}

/// Runs `craft completions`. The script is printed as is, also with `--json`
/// (it is a file to install, not data).
pub fn run(ctx: &mut Ctx, shell: Shell) -> Result<(), CliError> {
    ctx.out.raw(&script(shell))
}
