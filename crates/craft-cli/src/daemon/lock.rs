//! The two locks of daemon management, both exclusive advisory locks taken
//! with the standard library's [`File::try_lock`](std::fs::File::try_lock)
//! (`flock` on unix, `LockFileEx` on Windows): no `unsafe`, no extra crate.
//! The kernel releases such a lock when its holder exits or crashes, so
//! neither can be left behind stale; the lock *files* stay and are harmless.
//!
//! * **The daemon lock** (`craftd.lock`) belongs to the daemon, which holds
//!   it for its whole lifetime. The CLI only *probes* it ([`daemon_lock`]):
//!   "held" means a daemon process exists, whatever the pid file says, and
//!   nothing may be cleaned up.
//! * **The control lock** (`craftd.ctl.lock`, [`ControlLock`]) serialises
//!   `craft daemon start|stop|restart` so two of them cannot race. It is a
//!   separate file because `craft daemon stop` must be able to run while the
//!   daemon holds its own lock.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

/// Why the control lock could not be taken.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// Another `craft daemon` command holds it.
    #[error("another `craft daemon` command is in progress (lock {0} is held)")]
    Busy(PathBuf),
    /// The lock file could not be opened or locked.
    #[error("cannot lock {path}: {message}")]
    Io {
        /// The lock file.
        path: PathBuf,
        /// The underlying error.
        message: String,
    },
}

/// A held control lock; released on drop.
#[derive(Debug)]
pub struct ControlLock {
    file: File,
    path: PathBuf,
}

impl ControlLock {
    /// Takes the lock without waiting. The file is created, or restricted,
    /// to mode `0600` whatever the umask; a symlink at `path` is refused.
    pub fn acquire(path: &Path) -> Result<Self, LockError> {
        let io = |e: std::io::Error| LockError::Io {
            path: path.to_path_buf(),
            message: e.to_string(),
        };
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(nix::libc::O_NOFOLLOW);
        }
        let file = options.open(path).map_err(io)?;
        match file.try_lock() {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let meta = file.metadata().map_err(io)?;
                    if !meta.is_file() {
                        return Err(LockError::Io {
                            path: path.to_path_buf(),
                            message: "not a regular file".to_owned(),
                        });
                    }
                    if meta.permissions().mode() & 0o7777 != 0o600 {
                        file.set_permissions(std::fs::Permissions::from_mode(0o600))
                            .map_err(io)?;
                    }
                }
                Ok(Self {
                    file,
                    path: path.to_path_buf(),
                })
            }
            Err(TryLockError::WouldBlock) => Err(LockError::Busy(path.to_path_buf())),
            Err(TryLockError::Error(error)) => Err(io(error)),
        }
    }

    /// The lock file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ControlLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// The state of the daemon's own lock, as seen by a probe.
#[derive(Debug)]
pub enum DaemonLock {
    /// Nobody holds it. While the guard lives, this process holds it, so no
    /// daemon can start; drop it as soon as the cleanup is done.
    Free(Option<FreeGuard>),
    /// A daemon process holds it.
    Held,
    /// It could not be examined; treated like `Held` (nothing is cleaned).
    Unknown(String),
}

impl DaemonLock {
    /// True when the lock is provably free.
    #[must_use]
    pub fn is_free(&self) -> bool {
        matches!(self, Self::Free(_))
    }
}

/// Keeps the daemon lock taken by a probe until dropped.
#[derive(Debug)]
pub struct FreeGuard(File);

impl Drop for FreeGuard {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Probes the daemon lock without waiting. A missing lock file means no
/// daemon ever locked it: free. The file is never created by the probe.
#[must_use]
pub fn daemon_lock(path: &Path) -> DaemonLock {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return DaemonLock::Free(None);
        }
        Err(error) => return DaemonLock::Unknown(format!("{}: {error}", path.display())),
    };
    match file.try_lock() {
        Ok(()) => DaemonLock::Free(Some(FreeGuard(file))),
        Err(TryLockError::WouldBlock) => DaemonLock::Held,
        Err(TryLockError::Error(error)) => {
            DaemonLock::Unknown(format!("{}: {error}", path.display()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_lock_is_exclusive_and_released_on_drop() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("craftd.ctl.lock");
        let first = ControlLock::acquire(&path).unwrap();
        assert_eq!(first.path(), path);
        assert!(matches!(
            ControlLock::acquire(&path),
            Err(LockError::Busy(_))
        ));
        drop(first);
        assert!(ControlLock::acquire(&path).is_ok());
        assert!(path.exists(), "the lock file itself stays");
    }

    #[cfg(unix)]
    #[test]
    fn control_lock_is_private_whatever_the_umask_and_never_a_symlink() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("craftd.ctl.lock");
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664)).unwrap();
        drop(ControlLock::acquire(&path).unwrap());
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o600);

        let target = tmp.path().join("target");
        std::fs::write(&target, "keep").unwrap();
        let link = tmp.path().join("linked.lock");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(matches!(
            ControlLock::acquire(&link),
            Err(LockError::Io { .. })
        ));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    }

    #[test]
    fn unopenable_lock_file_is_an_io_error() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("missing-dir").join("lock");
        assert!(matches!(
            ControlLock::acquire(&path),
            Err(LockError::Io { .. })
        ));
    }

    #[test]
    fn daemon_lock_probe_sees_a_holder_and_never_creates_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("craftd.lock");
        assert!(daemon_lock(&path).is_free());
        assert!(
            !path.exists(),
            "probing must not create the daemon's lock file"
        );

        // A "daemon" holding its lock.
        let daemon = File::create(&path).unwrap();
        daemon.lock().unwrap();
        assert!(matches!(daemon_lock(&path), DaemonLock::Held));
        drop(daemon);

        // Free again; while the guard lives nobody else can take it.
        let probe = daemon_lock(&path);
        assert!(probe.is_free());
        assert!(matches!(daemon_lock(&path), DaemonLock::Held));
        drop(probe);
        assert!(daemon_lock(&path).is_free());
    }
}
