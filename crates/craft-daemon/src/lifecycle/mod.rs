//! Process lifecycle of the daemon (PRD 01 §7.7, CLAUDE.md §8.2): the runtime
//! directory, the instance lock, stale-socket detection, the pid file and
//! signal handling.
//!
//! Order at start (see [`crate::daemon`]):
//!
//! 1. [`runtime_dir::establish`]: choose, create and vet the runtime
//!    directory (`0700`, owned by the user, no symlink), logging each refused
//!    candidate.
//! 2. [`DaemonLock::acquire`]: exclusive lock, held for the process lifetime.
//! 3. [`runtime_dir::verify_owner`]: the directory belongs to the daemon's user.
//! 4. [`socket::clear_stale_socket`]: remove a dead socket, refuse a live one.
//! 5. compose and listen.
//! 6. [`PidFile::write`]: only once the server is listening.
//!
//! Order at stop: pid file removed, socket removed (by the server), lock
//! released last.

mod lock;
mod pidfile;
pub mod runtime_dir;
pub mod signals;
pub mod socket;

use std::path::{Path, PathBuf};

pub use lock::DaemonLock;
pub use pidfile::{PidFile, PidInfo};
pub use signals::{ShutdownSignal, ShutdownUrgency};
pub use socket::SocketState;

/// A lifecycle failure. Every variant is a reason not to start (or a file the
/// daemon could not manage); none of them is recoverable by retrying inside
/// the process.
#[derive(Debug, thiserror::Error)]
pub enum LifecycleError {
    /// Another daemon holds the instance lock.
    #[error(
        "another craft daemon is already running for this runtime directory (lock file `{}` is held)",
        lock_file.display()
    )]
    AlreadyRunning {
        /// The contended lock file.
        lock_file: PathBuf,
    },
    /// No runtime directory could be established: the explicit
    /// `CRAFT_RUNTIME_DIR` was refused, or every candidate was. The message
    /// names each refusal and the remedy.
    #[error("{0}")]
    RuntimeDir(craft_config::RuntimeDirError),
    /// The runtime directory is not a private directory owned by this user.
    #[error("runtime directory `{}` is not acceptable: {reason}", path.display())]
    InsecureRuntimeDir {
        /// The directory.
        path: PathBuf,
        /// Why it was refused.
        reason: String,
    },
    /// Something that is not a dead craft socket occupies the socket path.
    #[error("socket path `{}` cannot be used: {reason}", path.display())]
    SocketPathOccupied {
        /// The socket path.
        path: PathBuf,
        /// Why it was refused.
        reason: String,
    },
    /// A file operation failed.
    #[error("cannot {action} `{}`: {message}", path.display())]
    Io {
        /// What was attempted.
        action: &'static str,
        /// The file.
        path: PathBuf,
        /// OS error text.
        message: String,
    },
    /// Anything else.
    #[error("{message}")]
    Other {
        /// Description.
        message: String,
    },
}

impl LifecycleError {
    pub(crate) fn io(action: &'static str, path: &Path, error: &std::io::Error) -> Self {
        Self::Io {
            action,
            path: path.to_path_buf(),
            message: error.to_string(),
        }
    }
}
