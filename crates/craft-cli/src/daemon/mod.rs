//! Daemon process management (direct mode, PRD 7.7).
//!
//! This is the one place where the CLI does more than speak the protocol: it
//! launches, finds and stops the daemon *process*. It never executes agent
//! work and never opens the database; everything about sessions still goes
//! through the protocol, including the graceful stop (`system.shutdown`) and
//! the readiness check (`system.health`).
//!
//! * [`manager`]: start / stop / inspect, stale-file detection;
//! * [`pidfile`]: reading and validating the daemon's pid record (pid-reuse
//!   guard);
//! * [`lock`]: probing the daemon's lock, and the control lock that
//!   serialises daemon commands;
//! * [`process`]: liveness, start times and signals without `unsafe`;
//! * [`logs`]: tail and follow of the log file;
//! * [`service`]: systemd user unit / launchd agent definitions.
//!
//! ## Contract with the daemon executable (`craft-daemon`)
//!
//! The daemon always runs in the foreground of its own process; detaching
//! it and sending its output to the log file is the CLI's job. It is started
//! as `craft-daemon --socket <path> [--config <file>] [extra args after --]`
//! with `CRAFT_CONFIG_DIR`, `CRAFT_DATA_DIR`, `CRAFT_STATE_DIR` and
//! `CRAFT_RUNTIME_DIR` set to the directories the CLI resolved, so both sides
//! derive the same files from `craft_config::CraftPaths`.
//!
//! The daemon holds an exclusive lock on `CraftPaths::lock_file()` for its
//! whole lifetime, writes `CraftPaths::pid_file()` (see [`pidfile`]) once it
//! is listening, and removes the pid file and the socket on graceful
//! shutdown. It is ready when `system.health` succeeds on the socket; it
//! stops on `system.shutdown`, and treats SIGTERM as a graceful shutdown.
//! The CLI never writes the pid file and never takes the daemon lock except
//! to prove it free before removing leftovers.
//!
//! ## Platform limits
//!
//! Unix only. On Windows the commands compile but report `unsupported`:
//! there is no unix socket transport, no signal delivery and no ACL
//! inspection there yet.

pub mod lock;
pub mod logs;
pub mod manager;
pub mod pidfile;
pub mod process;
pub mod service;

use std::path::{Path, PathBuf};

use craft_config::{CraftConfig, CraftPaths};

pub use manager::{Inspection, Launch, Manager, Started, State, Stopped, resolve_daemon_bin};

/// Name of the daemon log file inside the log directory.
pub const LOG_FILE_NAME: &str = "daemon.log";
/// Name of the control lock inside the runtime directory.
pub const CONTROL_LOCK_NAME: &str = "craftd.ctl.lock";

/// The files of one daemon instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonFiles {
    /// Private directory holding the files below (except the log).
    pub runtime_dir: PathBuf,
    /// The daemon's unix socket.
    pub socket: PathBuf,
    /// The pid record.
    pub pid_file: PathBuf,
    /// The lock serialising `craft daemon` commands.
    pub control_lock: PathBuf,
    /// Reserved for the daemon's own single-instance lock.
    pub daemon_lock: PathBuf,
    /// Where background-mode output is appended.
    pub log_file: PathBuf,
}

impl DaemonFiles {
    /// The files for the given directories and configuration. `socket`
    /// overrides the configured socket (`--socket`).
    #[must_use]
    pub fn resolve(paths: &CraftPaths, config: &CraftConfig, socket: Option<&Path>) -> Self {
        Self {
            runtime_dir: paths.runtime_dir().to_path_buf(),
            socket: socket.map_or_else(|| config.resolved_unix_socket(paths), Path::to_path_buf),
            pid_file: paths.pid_file(),
            control_lock: paths.runtime_dir().join(CONTROL_LOCK_NAME),
            daemon_lock: paths.lock_file(),
            log_file: config.resolved_log_dir(paths).join(LOG_FILE_NAME),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_follow_paths_config_and_override() {
        let paths = CraftPaths::rooted("/r");
        let mut config = CraftConfig::default();
        let files = DaemonFiles::resolve(&paths, &config, None);
        assert_eq!(files.socket, PathBuf::from("/r/run/craft.sock"));
        assert_eq!(files.pid_file, PathBuf::from("/r/run/craftd.pid"));
        assert_eq!(files.control_lock, PathBuf::from("/r/run/craftd.ctl.lock"));
        assert_eq!(files.daemon_lock, PathBuf::from("/r/run/craftd.lock"));
        assert_eq!(files.log_file, PathBuf::from("/r/state/logs/daemon.log"));

        config.server.unix_socket = Some(PathBuf::from("/cfg/c.sock"));
        assert_eq!(
            DaemonFiles::resolve(&paths, &config, None).socket,
            PathBuf::from("/cfg/c.sock")
        );
        assert_eq!(
            DaemonFiles::resolve(&paths, &config, Some(Path::new("/flag.sock"))).socket,
            PathBuf::from("/flag.sock")
        );
    }
}
