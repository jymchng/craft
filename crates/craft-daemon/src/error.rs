//! Daemon errors and process exit codes.

use std::fmt::Display;

use crate::lifecycle::LifecycleError;

/// Exit codes of the `craft-daemon` binary. Stable: scripts and the CLI's
/// `daemon start` rely on them.
///
/// | Code | Meaning |
/// |---|---|
/// | 0 | Clean exit: graceful shutdown completed, or `--check` found no errors |
/// | 1 | Configuration invalid, or `--check` found errors |
/// | 2 | Command-line usage error (reported by the argument parser) |
/// | 3 | Another daemon already owns the runtime directory (lock held) |
/// | 4 | Startup failed (runtime directory, socket, storage, server, composition) |
/// | 5 | Shutdown did not complete cleanly (deadline exceeded or forced by a second signal); durable state is consistent and the next start recovers |
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ExitCode {
    /// Clean exit.
    Ok = 0,
    /// Invalid configuration.
    Config = 1,
    /// Command-line usage error.
    Usage = 2,
    /// Another daemon holds the instance lock.
    AlreadyRunning = 3,
    /// Startup failed.
    Startup = 4,
    /// Shutdown was forced or timed out.
    UncleanShutdown = 5,
}

impl From<ExitCode> for std::process::ExitCode {
    fn from(code: ExitCode) -> Self {
        Self::from(code as u8)
    }
}

/// Why the daemon could not start or keep running.
#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    /// Lock, runtime directory, socket path or pid file.
    #[error(transparent)]
    Lifecycle(#[from] LifecycleError),
    /// The configuration cannot be used.
    #[error("configuration is invalid: {0}")]
    Config(String),
    /// The database or the artifact store could not be opened.
    #[error("storage could not be opened: {0}")]
    Storage(String),
    /// A component could not be built from its parts.
    #[error("cannot set up {component}: {message}")]
    Compose {
        /// Which component.
        component: &'static str,
        /// What went wrong (no secrets).
        message: String,
    },
    /// The server could not bind or serve.
    #[error("server could not start: {0}")]
    Server(String),
}

impl DaemonError {
    /// A composition failure of `component`.
    pub fn compose(component: &'static str, error: impl Display) -> Self {
        Self::Compose {
            component,
            message: error.to_string(),
        }
    }

    /// The exit code the binary reports for this error.
    #[must_use]
    pub const fn exit_code(&self) -> ExitCode {
        match self {
            Self::Lifecycle(LifecycleError::AlreadyRunning { .. }) => ExitCode::AlreadyRunning,
            Self::Config(_) => ExitCode::Config,
            Self::Lifecycle(_) | Self::Storage(_) | Self::Compose { .. } | Self::Server(_) => {
                ExitCode::Startup
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn exit_codes_are_stable() {
        assert_eq!(ExitCode::Ok as u8, 0);
        assert_eq!(ExitCode::Config as u8, 1);
        assert_eq!(ExitCode::Usage as u8, 2);
        assert_eq!(ExitCode::AlreadyRunning as u8, 3);
        assert_eq!(ExitCode::Startup as u8, 4);
        assert_eq!(ExitCode::UncleanShutdown as u8, 5);
    }

    #[test]
    fn errors_map_to_exit_codes() {
        let locked = DaemonError::from(LifecycleError::AlreadyRunning {
            lock_file: PathBuf::from("/run/craftd.lock"),
        });
        assert_eq!(locked.exit_code(), ExitCode::AlreadyRunning);
        assert!(locked.to_string().contains("already running"));
        assert_eq!(
            DaemonError::Config("x".into()).exit_code(),
            ExitCode::Config
        );
        assert_eq!(
            DaemonError::compose("tools", "boom").exit_code(),
            ExitCode::Startup
        );
        assert_eq!(
            DaemonError::Storage("x".into()).exit_code(),
            ExitCode::Startup
        );
    }
}
