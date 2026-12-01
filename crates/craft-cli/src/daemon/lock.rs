//! The control lock: serialises `craft daemon start|stop|restart`.
//!
//! An exclusive advisory lock taken with the standard library's
//! [`File::try_lock`](std::fs::File::try_lock) (`flock` on unix, `LockFileEx`
//! on Windows). No `unsafe` and no extra crate. The kernel releases it when
//! the holder exits or crashes, so it can never be left behind stale; the
//! lock *file* stays and is harmless.
//!
//! It is deliberately a different file from `craftd.lock`, which is reserved
//! for the daemon's own single-instance lock: a `craft daemon stop` must be
//! able to run while the daemon holds its lock.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

/// Why the lock could not be taken.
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
    /// Takes the lock without waiting.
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
            options.mode(0o600);
        }
        let file = options.open(path).map_err(io)?;
        match file.try_lock() {
            Ok(()) => Ok(Self {
                file,
                path: path.to_path_buf(),
            }),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_is_exclusive_and_released_on_drop() {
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

    #[test]
    fn unopenable_lock_file_is_an_io_error() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("missing-dir").join("lock");
        assert!(matches!(
            ControlLock::acquire(&path),
            Err(LockError::Io { .. })
        ));
    }
}
