//! The `craft-daemon` binary. All logic lives in the `craft_daemon` library;
//! this file parses the command line, builds the Tokio runtime and maps the
//! outcome to an exit code (see `craft_daemon::ExitCode`).

use clap::Parser;
use craft_daemon::ExitCode;
use craft_daemon::cli::Cli;

fn main() -> std::process::ExitCode {
    // Usage errors exit with code 2, `--help` / `--version` with 0 (clap).
    let cli = Cli::parse();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("craft-daemon")
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("craft-daemon: cannot start the async runtime: {e}");
            return ExitCode::Startup.into();
        }
    };
    let code = runtime.block_on(craft_daemon::cli::run(cli));
    // Tasks that ignored the shutdown deadline must not keep the process alive.
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
    code.into()
}
