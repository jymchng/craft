//! `craft-worker`: the out-of-process worker of the craft daemon (ADR 0018).
//!
//! The daemon starts it (`execution.workers.mode = "process"`) as
//!
//! ```text
//! craft-worker --socket <runtime_dir>/workers.sock --slot <slot>
//! ```
//!
//! with the per-spawn registration secret as the first line of stdin. All
//! logic lives in [`craft_daemon::worker_process`], next to the daemon's own
//! composition code it shares; this crate parses the command line and maps
//! the outcome to an exit code. Running it by hand is not useful: without the
//! secret of a live slot the daemon refuses the connection.

use std::path::PathBuf;

pub use craft_daemon::worker_process::{WorkerArgs, WorkerExit};

/// Usage text.
pub const USAGE: &str = "usage: craft-worker --socket <path> --slot <name>\n\
    (started by craft-daemon; the registration secret is read from stdin)";

/// Parse `craft-worker` arguments (after the program name).
///
/// # Errors
///
/// A message for unknown, missing or repeated arguments.
pub fn parse_args<I, S>(args: I) -> Result<WorkerArgs, String>
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString>,
{
    let mut socket: Option<PathBuf> = None;
    let mut slot: Option<String> = None;
    let mut it = args.into_iter().map(Into::into);
    while let Some(arg) = it.next() {
        let arg = arg
            .into_string()
            .map_err(|_| "arguments must be valid UTF-8".to_owned())?;
        let value = |it: &mut dyn Iterator<Item = std::ffi::OsString>| {
            it.next()
                .ok_or_else(|| format!("{arg} needs a value"))
        };
        match arg.as_str() {
            "--socket" if socket.is_none() => socket = Some(PathBuf::from(value(&mut it)?)),
            "--slot" if slot.is_none() => {
                slot = Some(
                    value(&mut it)?
                        .into_string()
                        .map_err(|_| "--slot must be valid UTF-8".to_owned())?,
                );
            }
            "--socket" | "--slot" => return Err(format!("{arg} given twice")),
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    let socket = socket.ok_or("--socket is required")?;
    let slot = slot.ok_or("--slot is required")?;
    if slot.is_empty() || slot.len() > 64 {
        return Err("--slot must be 1 to 64 characters".to_owned());
    }
    Ok(WorkerArgs { socket, slot })
}

/// Run the worker process (reads the secret from stdin).
pub async fn run(args: WorkerArgs) -> WorkerExit {
    let secret = match craft_daemon::worker_process::read_secret().await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("craft-worker: {e}");
            return WorkerExit::Startup;
        }
    };
    craft_daemon::worker_process::run(args, secret).await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn arguments() {
        let a = parse_args(["--socket", "/run/w.sock", "--slot", "w0.1"]).unwrap();
        assert_eq!(a.socket, PathBuf::from("/run/w.sock"));
        assert_eq!(a.slot, "w0.1");
        assert!(parse_args(["--socket", "/s"]).is_err());
        assert!(parse_args(["--slot", "x"]).is_err());
        assert!(parse_args(["--socket", "/s", "--slot", "x", "--extra"]).is_err());
        assert!(parse_args(["--socket", "/s", "--socket", "/t", "--slot", "x"]).is_err());
        assert!(parse_args(["--socket"]).is_err());
        assert!(parse_args(["--socket", "/s", "--slot", ""]).is_err());
    }
}
