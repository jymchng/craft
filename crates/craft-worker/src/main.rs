//! The `craft-worker` binary. See the library documentation.

use craft_worker::{USAGE, WorkerExit, parse_args, run};

fn main() -> std::process::ExitCode {
    let args = match parse_args(std::env::args_os().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("craft-worker: {e}\n{USAGE}");
            return WorkerExit::Usage.into();
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("craft-worker")
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("craft-worker: cannot start the async runtime: {e}");
            return WorkerExit::Startup.into();
        }
    };
    let exit = runtime.block_on(run(args));
    // Tasks that ignored the deadline must not keep the process alive.
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
    exit.into()
}
