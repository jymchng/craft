//! Stale unix-socket detection.
//!
//! Called **while holding the instance lock**, so no other craft daemon can be
//! starting on the same runtime directory. A path left behind by a daemon that
//! was killed is removed; anything else is refused, never deleted:
//!
//! | Found at the socket path | Action |
//! |---|---|
//! | nothing | continue |
//! | a socket nobody listens on (connect refused) | stale: remove it |
//! | a socket something answers on | refuse to start (a foreign listener) |
//! | a regular file, directory or symlink | refuse to start (not ours to delete) |

use std::path::Path;

use super::LifecycleError;

/// What [`clear_stale_socket`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketState {
    /// No file at the path.
    Absent,
    /// A dead socket was removed.
    StaleRemoved,
}

/// Inspect `path` and remove a dead socket. See the module table.
#[cfg(unix)]
pub fn clear_stale_socket(path: &Path) -> Result<SocketState, LifecycleError> {
    use std::os::unix::fs::FileTypeExt;
    use std::os::unix::net::UnixStream;

    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(SocketState::Absent),
        Err(e) => return Err(LifecycleError::io("inspect the socket path", path, &e)),
    };
    if !meta.file_type().is_socket() {
        return Err(LifecycleError::SocketPathOccupied {
            path: path.to_path_buf(),
            reason: "it exists and is not a socket".to_owned(),
        });
    }
    match UnixStream::connect(path) {
        Ok(_) => Err(LifecycleError::SocketPathOccupied {
            path: path.to_path_buf(),
            reason: "another process is listening on it".to_owned(),
        }),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
            ) =>
        {
            match std::fs::remove_file(path) {
                Ok(()) => Ok(SocketState::StaleRemoved),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SocketState::Absent),
                Err(e) => Err(LifecycleError::io("remove the stale socket", path, &e)),
            }
        }
        Err(e) => Err(LifecycleError::io("probe the socket", path, &e)),
    }
}

/// Unix sockets are not used on this platform.
#[cfg(not(unix))]
pub fn clear_stale_socket(_path: &Path) -> Result<SocketState, LifecycleError> {
    Ok(SocketState::Absent)
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::net::UnixListener;

    use super::*;

    #[test]
    fn absent_path_is_fine() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            clear_stale_socket(&dir.path().join("craft.sock")).unwrap(),
            SocketState::Absent
        );
    }

    #[test]
    fn dead_socket_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("craft.sock");
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists());
        assert_eq!(
            clear_stale_socket(&path).unwrap(),
            SocketState::StaleRemoved
        );
        assert!(!path.exists());
    }

    #[test]
    fn live_socket_is_refused_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("craft.sock");
        let _listener = UnixListener::bind(&path).unwrap();
        assert!(matches!(
            clear_stale_socket(&path),
            Err(LifecycleError::SocketPathOccupied { .. })
        ));
        assert!(path.exists());
    }

    #[test]
    fn a_regular_file_is_refused_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("craft.sock");
        std::fs::write(&path, b"important").unwrap();
        assert!(matches!(
            clear_stale_socket(&path),
            Err(LifecycleError::SocketPathOccupied { .. })
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"important");
    }
}
