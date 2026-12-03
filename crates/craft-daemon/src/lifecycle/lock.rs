//! The daemon's exclusive instance lock.
//!
//! One daemon may own a runtime directory. Ownership is an **advisory
//! exclusive lock** on [`CraftPaths::lock_file`](craft_config::CraftPaths::lock_file)
//! taken with [`std::fs::File::try_lock`] (no `unsafe`, no extra crate) and
//! held for the whole process lifetime. The kernel drops the lock when the
//! process dies, however it dies, so a crashed daemon never leaves a stale
//! lock behind: the *file* may remain, the *lock* cannot.
//!
//! The lock file is deliberately never deleted. Removing it would let two
//! daemons lock two different inodes behind the same path.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use super::LifecycleError;

/// A held instance lock. Dropping it releases the lock.
#[derive(Debug)]
pub struct DaemonLock {
    file: File,
    path: PathBuf,
}

impl DaemonLock {
    /// Take the exclusive lock at `path`, creating the file when it does not
    /// exist. The file is mode `0600` whatever the umask, also when an older
    /// daemon left it with a wider mode; a symlink at `path` is refused.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::AlreadyRunning`] when another process holds the lock;
    /// [`LifecycleError::Io`] when the file cannot be opened or restricted;
    /// [`LifecycleError::Other`] when it is not a regular file.
    pub fn acquire(path: &Path) -> Result<Self, LifecycleError> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
            // Never follow a symlink planted at the lock path.
            options.custom_flags(nofollow_flag());
        }
        let file = options
            .open(path)
            .map_err(|e| LifecycleError::io("open the lock file", path, &e))?;
        match file.try_lock() {
            Ok(()) => {
                restrict(&file, path)?;
                Ok(Self {
                    file,
                    path: path.to_path_buf(),
                })
            }
            Err(TryLockError::WouldBlock) => Err(LifecycleError::AlreadyRunning {
                lock_file: path.to_path_buf(),
            }),
            Err(TryLockError::Error(e)) => Err(LifecycleError::io("lock the lock file", path, &e)),
        }
    }

    /// The lock file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The uid that owns the lock file, which is the uid this daemon runs as
    /// when the daemon created it. Used to validate the runtime directory
    /// without asking the OS for the process uid (no `unsafe`, no libc).
    #[cfg(unix)]
    pub fn owner_uid(&self) -> Result<u32, LifecycleError> {
        use std::os::unix::fs::MetadataExt;
        self.file
            .metadata()
            .map(|m| m.uid())
            .map_err(|e| LifecycleError::io("stat the lock file", &self.path, &e))
    }

    /// Release the lock explicitly (also happens on drop).
    pub fn release(self) {
        drop(self);
    }
}

impl Drop for DaemonLock {
    fn drop(&mut self) {
        // Closing the descriptor releases the lock as well; unlocking first
        // makes the release observable before the file handle is gone.
        let _ = self.file.unlock();
    }
}

/// A regular file, mode `0600` (through the descriptor: never a path that
/// could have been swapped).
fn restrict(file: &File, path: &Path) -> Result<(), LifecycleError> {
    let meta = file
        .metadata()
        .map_err(|e| LifecycleError::io("stat the lock file", path, &e))?;
    if !meta.is_file() {
        return Err(LifecycleError::Other {
            message: format!("lock file `{}` is not a regular file", path.display()),
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o7777 != 0o600 {
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(|e| LifecycleError::io("restrict the lock file to mode 0600", path, &e))?;
        }
    }
    Ok(())
}

/// `O_NOFOLLOW` for the platforms the daemon supports.
#[cfg(unix)]
const fn nofollow_flag() -> i32 {
    // Linux (all architectures the workspace targets) and the BSD family.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        0o400_000
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        0x0100
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_lock_on_the_same_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("craftd.lock");
        let first = DaemonLock::acquire(&path).unwrap();
        let second = DaemonLock::acquire(&path);
        assert!(matches!(second, Err(LifecycleError::AlreadyRunning { .. })));
        first.release();
        // Released: a new owner may take it, and the file was not removed.
        assert!(path.exists());
        let third = DaemonLock::acquire(&path).unwrap();
        assert_eq!(third.path(), path);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_lock_path_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("elsewhere");
        std::fs::write(&target, b"").unwrap();
        let path = dir.path().join("craftd.lock");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(matches!(
            DaemonLock::acquire(&path),
            Err(LifecycleError::Io { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn lock_file_is_private_and_owned_by_us() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("craftd.lock");
        let lock = DaemonLock::acquire(&path).unwrap();
        let meta = std::fs::metadata(&path).unwrap();
        assert_eq!(meta.permissions().mode() & 0o7777, 0o600);
        assert_eq!(lock.owner_uid().unwrap(), meta.uid());
        drop(lock);

        // A lock file an older daemon left with the umask's mode is
        // restricted when the next daemon takes it.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664)).unwrap();
        let _lock = DaemonLock::acquire(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o600);
    }
}
