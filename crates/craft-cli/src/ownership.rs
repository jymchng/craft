//! Explicit ownership and permission validation (PRD 7.7).
//!
//! The CLI trusts the runtime directory, the daemon socket, the pid file and
//! token files only after checking who owns them and who can access them. It
//! never infers ownership from the home directory or from "it is my uid, so it
//! must be mine": the file's owner is read with `lstat` and compared with the
//! effective uid of this process.
//!
//! On non-unix platforms these checks are no-ops (documented limitation):
//! Windows ACLs are not inspected.

use std::path::Path;

/// The effective uid of this process (0 on non-unix platforms).
#[must_use]
pub fn current_uid() -> u32 {
    #[cfg(unix)]
    {
        nix::unistd::Uid::effective().as_raw()
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// Verifies that `path` is a real directory (not a symlink), owned by the
/// current user and inaccessible to group and others (mode `0700`).
pub fn check_private_dir(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(path)
            .map_err(|e| format!("{} cannot be inspected: {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!("{} is a symbolic link", path.display()));
        }
        if !meta.is_dir() {
            return Err(format!("{} is not a directory", path.display()));
        }
        check_owner(path, meta.uid())?;
        let mode = meta.mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(format!(
                "{} is accessible to other users (mode {mode:04o}, expected 0700)",
                path.display()
            ));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        if path.is_dir() {
            Ok(())
        } else {
            Err(format!("{} is not a directory", path.display()))
        }
    }
}

/// Verifies that `path` is a regular file owned by the current user and
/// unreadable by group and others (mode `0600`).
pub fn check_private_file(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(path)
            .map_err(|e| format!("{} cannot be inspected: {e}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a regular file", path.display()));
        }
        check_owner(path, meta.uid())?;
        let mode = meta.mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(format!(
                "{} is accessible to other users (mode {mode:04o}, expected 0600)",
                path.display()
            ));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        if path.is_file() {
            Ok(())
        } else {
            Err(format!("{} is not a regular file", path.display()))
        }
    }
}

/// Verifies that `path` is a regular file owned by the current user that
/// group and others cannot write (they may read it). Used for files another
/// craft process writes with the default mode, such as the daemon's pid file.
pub fn check_owned_file(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(path)
            .map_err(|e| format!("{} cannot be inspected: {e}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a regular file", path.display()));
        }
        check_owner(path, meta.uid())?;
        let mode = meta.mode() & 0o777;
        if mode & 0o022 != 0 {
            return Err(format!(
                "{} is writable by other users (mode {mode:04o})",
                path.display()
            ));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        if path.is_file() {
            Ok(())
        } else {
            Err(format!("{} is not a regular file", path.display()))
        }
    }
}

/// Verifies that `path` is a unix socket owned by the current user that other
/// users cannot connect to: either the socket itself is owner-only (`0600`),
/// or its directory is a private directory (see [`check_private_dir`]).
pub fn check_socket(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let meta = std::fs::symlink_metadata(path)
            .map_err(|e| format!("{} cannot be inspected: {e}", path.display()))?;
        if !meta.file_type().is_socket() {
            return Err(format!("{} is not a unix socket", path.display()));
        }
        check_owner(path, meta.uid())?;
        let mode = meta.mode() & 0o777;
        if mode & 0o077 == 0 {
            return Ok(());
        }
        let parent_private = path
            .parent()
            .is_some_and(|parent| check_private_dir(parent).is_ok());
        if parent_private {
            Ok(())
        } else {
            Err(format!(
                "{} is reachable by other users (mode {mode:04o}) and its directory is not \
                 private (expected socket mode 0600 or directory mode 0700)",
                path.display()
            ))
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

#[cfg(unix)]
fn check_owner(path: &Path, owner: u32) -> Result<(), String> {
    let me = current_uid();
    if owner == me {
        Ok(())
    } else {
        Err(format!(
            "{} is owned by uid {owner}, not by the current user (uid {me})",
            path.display()
        ))
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn chmod(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn private_dir_requires_0700_and_no_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("run");
        std::fs::create_dir(&dir).unwrap();
        chmod(&dir, 0o700);
        assert!(check_private_dir(&dir).is_ok());

        chmod(&dir, 0o755);
        let err = check_private_dir(&dir).unwrap_err();
        assert!(err.contains("0755"), "{err}");

        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(
            check_private_dir(&link)
                .unwrap_err()
                .contains("symbolic link")
        );
        assert!(check_private_dir(&tmp.path().join("missing")).is_err());
    }

    #[test]
    fn private_file_requires_0600() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("token");
        std::fs::write(&file, "x").unwrap();
        chmod(&file, 0o600);
        assert!(check_private_file(&file).is_ok());
        chmod(&file, 0o644);
        assert!(check_private_file(&file).unwrap_err().contains("0644"));
        assert!(
            check_private_file(tmp.path())
                .unwrap_err()
                .contains("regular file")
        );
    }

    #[test]
    fn owned_file_may_be_readable_but_not_writable_by_others() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("craftd.pid");
        std::fs::write(&file, "{}").unwrap();
        chmod(&file, 0o644);
        assert!(check_owned_file(&file).is_ok());
        chmod(&file, 0o664);
        assert!(check_owned_file(&file).unwrap_err().contains("writable"));
        assert!(
            check_owned_file(tmp.path())
                .unwrap_err()
                .contains("regular file")
        );
    }

    #[test]
    fn socket_must_be_private_or_in_a_private_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("run");
        std::fs::create_dir(&dir).unwrap();
        chmod(&dir, 0o700);
        let sock = dir.join("craft.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();

        chmod(&sock, 0o666);
        assert!(check_socket(&sock).is_ok(), "private directory protects it");

        chmod(&dir, 0o755);
        assert!(check_socket(&sock).unwrap_err().contains("other users"));

        chmod(&sock, 0o600);
        assert!(check_socket(&sock).is_ok(), "owner-only socket is fine");

        let plain = dir.join("file");
        std::fs::write(&plain, "").unwrap();
        assert!(
            check_socket(&plain)
                .unwrap_err()
                .contains("not a unix socket")
        );
    }
}
