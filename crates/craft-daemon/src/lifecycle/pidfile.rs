//! The daemon pid file.
//!
//! Written **after** the server is listening, so its presence means "a daemon
//! is serving on `socket`". It is informational: the instance lock
//! ([`DaemonLock`](super::DaemonLock)) is what proves a daemon is alive. A pid
//! file left behind by a crash is therefore harmless and is overwritten by the
//! next start.
//!
//! Format (JSON, one object, shared with the CLI):
//!
//! ```json
//! {"pid": 4242, "started_at": "2026-01-01T00:00:00Z", "exe": "/usr/bin/craft-daemon",
//!  "socket": "/run/user/1000/craft/craft.sock", "version": "0.1.0"}
//! ```

use std::io::Write as _;
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

use super::LifecycleError;

/// Contents of the pid file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PidInfo {
    /// Process id of the daemon.
    pub pid: u32,
    /// Start time, RFC 3339 (UTC).
    pub started_at: String,
    /// Path of the daemon executable (empty when it cannot be determined).
    pub exe: String,
    /// Unix socket the daemon listens on.
    pub socket: String,
    /// Daemon version.
    pub version: String,
}

impl PidInfo {
    /// Describe the current process.
    #[must_use]
    pub fn current(started_at: DateTime<Utc>, socket: &Path) -> Self {
        Self {
            pid: std::process::id(),
            started_at: started_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            exe: std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            socket: socket.display().to_string(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }
}

/// A written pid file. [`remove`](Self::remove) deletes it; dropping it does
/// the same (best effort) so no exit path leaves a file claiming a daemon
/// that is gone.
#[derive(Debug)]
pub struct PidFile {
    path: PathBuf,
    removed: bool,
}

impl PidFile {
    /// Write `info` atomically: a new temporary file in the same directory,
    /// mode `0600` whatever the umask, then a rename over the old file (a
    /// leftover of a crashed daemon is replaced, never written through).
    pub fn write(path: &Path, info: &PidInfo) -> Result<Self, LifecycleError> {
        let body = serde_json::to_vec(info).map_err(|e| LifecycleError::Other {
            message: format!("cannot encode the pid file: {e}"),
        })?;
        let tmp = path.with_extension(format!("pid.tmp.{}", std::process::id()));
        let write = || -> std::io::Result<()> {
            // A temporary file left by a crashed process with the same pid:
            // unlinking never follows a symlink.
            match std::fs::remove_file(&tmp) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&tmp)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
            file.write_all(&body)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            std::fs::rename(&tmp, path)
        };
        if let Err(e) = write() {
            let _ = std::fs::remove_file(&tmp);
            return Err(LifecycleError::io("write the pid file", path, &e));
        }
        Ok(Self {
            path: path.to_path_buf(),
            removed: false,
        })
    }

    /// Read a pid file. `Ok(None)` when it does not exist.
    pub fn read(path: &Path) -> Result<Option<PidInfo>, LifecycleError> {
        match std::fs::read(path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes)
                    .map(Some)
                    .map_err(|e| LifecycleError::Other {
                        message: format!("pid file `{}` is not valid: {e}", path.display()),
                    })
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(LifecycleError::io("read the pid file", path, &e)),
        }
    }

    /// The pid file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Delete the file. Idempotent.
    pub fn remove(&mut self) {
        if !self.removed {
            self.removed = true;
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Drop for PidFile {
    fn drop(&mut self) {
        self.remove();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_removal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("craftd.pid");
        assert_eq!(PidFile::read(&path).unwrap(), None);
        let info = PidInfo::current(Utc::now(), &dir.path().join("craft.sock"));
        let mut file = PidFile::write(&path, &info).unwrap();
        let read = PidFile::read(&path).unwrap().unwrap();
        assert_eq!(read, info);
        assert_eq!(read.pid, std::process::id());
        assert!(DateTime::parse_from_rfc3339(&read.started_at).is_ok());
        assert_eq!(read.version, env!("CARGO_PKG_VERSION"));
        file.remove();
        assert!(!path.exists());
        file.remove();
    }

    #[test]
    fn wire_shape_is_the_documented_one() {
        let info = PidInfo {
            pid: 7,
            started_at: "2026-01-01T00:00:00.000Z".into(),
            exe: "/bin/craft-daemon".into(),
            socket: "/run/craft.sock".into(),
            version: "0.1.0".into(),
        };
        let json: serde_json::Value = serde_json::to_value(&info).unwrap();
        let mut keys: Vec<_> = json.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["exe", "pid", "socket", "started_at", "version"]);
    }

    #[test]
    fn drop_removes_the_file_and_overwrite_replaces_a_stale_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("craftd.pid");
        std::fs::write(&path, b"{\"stale\":true}").unwrap();
        {
            let info = PidInfo::current(Utc::now(), Path::new("/tmp/s"));
            let _file = PidFile::write(&path, &info).unwrap();
            assert!(PidFile::read(&path).unwrap().is_some());
        }
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn pid_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("craftd.pid");
        let _file =
            PidFile::write(&path, &PidInfo::current(Utc::now(), Path::new("/tmp/s"))).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_stale_pid_file_is_replaced_never_written_through() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("craftd.pid");
        // A leftover temporary file that is a symlink to something else.
        let victim = dir.path().join("victim");
        std::fs::write(&victim, b"keep").unwrap();
        let tmp = path.with_extension(format!("pid.tmp.{}", std::process::id()));
        std::os::unix::fs::symlink(&victim, &tmp).unwrap();
        // A stale pid file with a loose mode.
        std::fs::write(&path, b"{}").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664)).unwrap();

        let info = PidInfo::current(Utc::now(), Path::new("/tmp/s"));
        let _file = PidFile::write(&path, &info).unwrap();
        assert_eq!(PidFile::read(&path).unwrap(), Some(info));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o600);
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
        assert!(!tmp.exists());
    }
}
