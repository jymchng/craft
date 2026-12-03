//! Runtime-directory validation (PRD 01 §7.7: "validate ownership and
//! permissions explicitly").
//!
//! The runtime directory holds the socket, the pid file and the lock file. It
//! must be a real directory (not a symlink), private to its owner (`0700`),
//! and owned by the user the daemon runs as. Nothing here trusts `$HOME` or a
//! uid taken from the environment: the daemon's own uid is read from a file it
//! just created (the lock file), and compared with the directory's owner.

use std::path::Path;

use craft_config::PathsError;
use craft_config::paths::ensure_private_dir;

use super::LifecycleError;

/// Create `dir` with mode `0700` when missing, then verify type and
/// permissions. Ownership is checked by [`verify_owner`] once the lock file
/// exists.
pub fn prepare(dir: &Path) -> Result<(), LifecycleError> {
    ensure_private_dir(dir).map_err(|e| match e {
        PathsError::InsecurePermissions { path, mode } => LifecycleError::InsecureRuntimeDir {
            path,
            reason: format!("mode {mode:03o} lets group or others in; run `chmod 700` on it"),
        },
        PathsError::NotADirectory { path } => LifecycleError::InsecureRuntimeDir {
            path,
            reason: "it is not a directory (a symlink is not accepted)".to_owned(),
        },
        other => LifecycleError::Other {
            message: format!("cannot prepare the runtime directory: {other}"),
        },
    })
}

/// Refuse a runtime directory owned by another user. `own_uid` is the owner
/// of a file this process created (see
/// [`DaemonLock::owner_uid`](super::DaemonLock::owner_uid)).
#[cfg(unix)]
pub fn verify_owner(dir: &Path, own_uid: u32) -> Result<(), LifecycleError> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(dir)
        .map_err(|e| LifecycleError::io("stat the runtime directory", dir, &e))?;
    if meta.uid() != own_uid {
        return Err(LifecycleError::InsecureRuntimeDir {
            path: dir.to_path_buf(),
            reason: format!(
                "it is owned by uid {} but the daemon runs as uid {own_uid}",
                meta.uid()
            ),
        });
    }
    Ok(())
}

/// No ownership model to check on this platform.
#[cfg(not(unix))]
pub fn verify_owner(_dir: &Path, _own_uid: u32) -> Result<(), LifecycleError> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use super::*;

    #[test]
    fn creates_a_private_directory() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("run");
        prepare(&dir).unwrap();
        let meta = std::fs::metadata(&dir).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        verify_owner(&dir, meta.uid()).unwrap();
    }

    #[test]
    fn group_or_world_access_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("run");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            prepare(&dir),
            Err(LifecycleError::InsecureRuntimeDir { .. })
        ));
    }

    #[test]
    fn a_symlink_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = root.path().join("run");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(matches!(
            prepare(&link),
            Err(LifecycleError::InsecureRuntimeDir { .. })
        ));
    }

    #[test]
    fn a_foreign_owner_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("run");
        prepare(&dir).unwrap();
        let uid = std::fs::metadata(&dir).unwrap().uid();
        assert!(matches!(
            verify_owner(&dir, uid.wrapping_add(1)),
            Err(LifecycleError::InsecureRuntimeDir { .. })
        ));
    }
}
