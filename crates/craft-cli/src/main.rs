//! The `craft` executable: parse arguments, build the context, run, exit.

use clap::Parser;
use craft_cli::{Cli, Ctx, ExitCode};
use craft_config::ObservabilityConfig;
use craft_observability::{InitOptions, init_tracing_with};

fn main() -> std::process::ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            // clap prints help/version on stdout (exit 0) and usage errors on
            // stderr (exit 2).
            let _ = error.print();
            return std::process::ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(2));
        }
    };

    // The client's own diagnostics go to stderr, redacted, and are quiet by
    // default so they never mix with command output.
    let filter = cli
        .global
        .log_level
        .clone()
        .unwrap_or_else(|| "warn".to_owned());
    let tracing_guard = init_tracing_with(
        &ObservabilityConfig::default(),
        InitOptions {
            filter_override: Some(filter),
            ..InitOptions::default()
        },
    );
    if let Err(error) = &tracing_guard {
        eprintln!("warning: logging disabled: {error}");
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("error: cannot start the async runtime: {error}");
            return ExitCode::Generic.into();
        }
    };

    let code = runtime.block_on(async move {
        let mut ctx = match Ctx::from_process(cli.global) {
            Ok(ctx) => ctx,
            Err(error) => {
                let mut out = craft_cli::output::Output::stdio(false, false, false);
                out.error(&error);
                return error.code;
            }
        };
        craft_cli::run_with(&mut ctx, cli.command, &cli.launch).await
    });
    // Blocking readers (stdin, a followed log file) must not keep the process
    // alive after the command finished.
    runtime.shutdown_background();
    code.into()
}
