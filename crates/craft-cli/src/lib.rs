//! # craft-cli
//!
//! The `craft` executable (PRD 01 section 18). It is a **protocol client**:
//! everything that touches sessions, turns, approvals, processes or any other
//! daemon state goes through `craft-client` over the public protocol, exactly
//! like the TUI and third-party clients. The crate has no dependency on the
//! domain, application, runtime or storage crates (enforced by
//! `tests/dependency_rule.rs`).
//!
//! A limited **direct mode** exists for bootstrap and diagnostics only; it
//! never executes agent work:
//!
//! * `craft init`, `craft config *`: read and write local files with
//!   `craft-config`;
//! * `craft doctor`: local checks of directories, permissions and tools (plus
//!   remote checks through the protocol when the daemon is reachable);
//! * `craft daemon *`: manages the daemon *process* (spawn, pid file, lock,
//!   signals, service definitions); see [`daemon`].
//!
//! ```text
//!  main.rs ── parse (cli) ──► run ──► commands::<group> ──► connect ──► craft-client ──► daemon
//!                              │            │
//!                              │            └─► direct mode: craft-config, daemon::manager
//!                              └─► output (human tables | --json envelopes | NDJSON)
//! ```
//!
//! Output, exit codes and the `--json` schemas are a stable interface
//! documented in `docs/api/cli-output.md`.

#![warn(missing_docs)]

pub mod cli;
pub mod commands;
pub mod connect;
pub mod context;
pub mod daemon;
pub mod error;
pub mod output;
pub mod ownership;

pub use cli::Cli;
pub use context::Ctx;
pub use error::{CliError, ExitCode};

/// Runs one parsed command, printing its result or its failure, and returns
/// the exit code.
pub async fn run(ctx: &mut Ctx, command: Option<cli::Command>) -> ExitCode {
    run_with(ctx, command, &cli::LaunchArgs::default()).await
}

/// Runs one parsed invocation including its launch flags (`-p`,
/// `--continue`, `--resume`, ...), printing its result or its failure, and
/// returns the exit code.
pub async fn run_with(
    ctx: &mut Ctx,
    command: Option<cli::Command>,
    launch: &cli::LaunchArgs,
) -> ExitCode {
    match commands::dispatch_launch(ctx, command, launch).await {
        Ok(()) => ExitCode::Ok,
        Err(error) if output::is_broken_pipe(&error) => ExitCode::Ok,
        Err(error) => {
            ctx.out.error(&error);
            error.code
        }
    }
}
