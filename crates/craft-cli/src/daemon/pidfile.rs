//! The pid file: who the managed daemon is.
//!
//! A JSON record written with `O_CREAT|O_EXCL` (mode `0600`), so two starters
//! can never both believe they own the daemon. It stores the pid **and** the
//! process start token; a record whose pid is dead, or alive with a different
//! start token (the pid was reused), is stale.

use std::io::Write;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::process::ProcessTable;

/// The content of the pid file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PidRecord {
    /// Process id of the daemon.
    pub pid: u32,
    /// Start token of that process (see [`ProcessTable::start_token`]).
    pub start_token: Option<String>,
    /// The executable that was launched.
    pub exe: String,
    /// When it was launched.
    pub started_at: DateTime<Utc>,
    /// The unix socket it was told to serve.
    pub socket: String,
    /// Where its output goes (background mode).
    pub log_file: Option<String>,
    /// True when it runs under `craft daemon start --foreground`.
    pub foreground: bool,
}

/// Whether a recorded process is still the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Liveness {
    /// Alive, and the start token matches (or cannot be checked).
    Running,
    /// No such process.
    Dead,
    /// A process with this pid exists but started at another time: the pid
    /// was reused by an unrelated process, which must never be signalled.
    PidReused,
}

impl Liveness {
    /// Why a non-running record is stale.
    #[must_use]
    pub fn stale_reason(&self, pid: u32) -> Option<String> {
        match self {
            Self::Running => None,
            Self::Dead => Some(format!("process {pid} is no longer running")),
            Self::PidReused => Some(format!(
                "pid {pid} now belongs to another process (its start time differs from the \
                 recorded one)"
            )),
        }
    }
}

/// Compares `record` with the process table.
#[must_use]
pub fn liveness(record: &PidRecord, processes: &dyn ProcessTable) -> Liveness {
    if !processes.is_alive(record.pid) {
        return Liveness::Dead;
    }
    match (&record.start_token, processes.start_token(record.pid)) {
        (Some(recorded), Some(actual)) if *recorded != actual => Liveness::PidReused,
        _ => Liveness::Running,
    }
}

/// What reading the pid file found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PidFile {
    /// No pid file.
    Absent,
    /// A valid record.
    Present(PidRecord),
    /// The file is not a private regular file of the current user. It is
    /// neither believed nor deleted; the user has to look at it.
    Untrusted(String),
    /// The file is ours but unreadable or not a pid record: a leftover that
    /// can be removed.
    Corrupt(String),
}

/// Reads the pid file. It is trusted only when it is a private regular file
/// of the current user.
#[must_use]
pub fn read(path: &Path) -> PidFile {
    if std::fs::symlink_metadata(path).is_err() {
        return PidFile::Absent;
    }
    if let Err(why) = crate::ownership::check_private_file(path) {
        return PidFile::Untrusted(why);
    }
    match std::fs::read_to_string(path) {
        Err(error) => PidFile::Corrupt(format!("{} cannot be read: {error}", path.display())),
        Ok(text) => match serde_json::from_str(&text) {
            Ok(record) => PidFile::Present(record),
            Err(error) => PidFile::Corrupt(format!(
                "{} is not a valid pid file: {error}",
                path.display()
            )),
        },
    }
}

/// Creates the pid file. Fails with `AlreadyExists` when one is present: the
/// caller must have proven it stale and removed it first.
pub fn write_new(path: &Path, record: &PidRecord) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    let text = serde_json::to_string_pretty(record).map_err(std::io::Error::other)?;
    file.write_all(text.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()
}

/// Removes the pid file if it still describes `pid` (so a newer daemon's file
/// is never deleted by an older supervisor).
pub fn remove_if_owned_by(path: &Path, pid: u32) {
    if let PidFile::Present(record) = read(path)
        && record.pid == pid
    {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::ProcessTable;

    /// A scripted process table: pid to start token.
    #[derive(Debug, Default)]
    pub(crate) struct FakeProcesses(pub(crate) Mutex<HashMap<u32, String>>);

    impl FakeProcesses {
        pub(crate) fn with(entries: &[(u32, &str)]) -> Self {
            Self(Mutex::new(
                entries.iter().map(|(p, t)| (*p, (*t).to_owned())).collect(),
            ))
        }
    }

    impl ProcessTable for FakeProcesses {
        fn is_alive(&self, pid: u32) -> bool {
            self.0.lock().unwrap().contains_key(&pid)
        }

        fn start_token(&self, pid: u32) -> Option<String> {
            self.0.lock().unwrap().get(&pid).cloned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::FakeProcesses;
    use super::*;

    fn record(pid: u32, token: Option<&str>) -> PidRecord {
        PidRecord {
            pid,
            start_token: token.map(str::to_owned),
            exe: "/usr/bin/craft-daemon".into(),
            started_at: Utc::now(),
            socket: "/run/craft.sock".into(),
            log_file: None,
            foreground: false,
        }
    }

    #[test]
    fn pid_reuse_is_detected_by_the_start_token() {
        let table = FakeProcesses::with(&[(100, "t1"), (200, "t9")]);
        assert_eq!(
            liveness(&record(100, Some("t1")), &table),
            Liveness::Running
        );
        assert_eq!(
            liveness(&record(200, Some("t1")), &table),
            Liveness::PidReused
        );
        assert_eq!(liveness(&record(300, Some("t1")), &table), Liveness::Dead);
        // Without a recorded token the pid is all there is.
        assert_eq!(liveness(&record(100, None), &table), Liveness::Running);
        assert!(
            Liveness::PidReused
                .stale_reason(200)
                .unwrap()
                .contains("another process")
        );
        assert!(Liveness::Running.stale_reason(100).is_none());
    }

    #[test]
    fn pid_file_is_exclusive_private_and_round_trips() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("craftd.pid");
        assert_eq!(read(&path), PidFile::Absent);

        let first = record(100, Some("t1"));
        write_new(&path, &first).unwrap();
        assert_eq!(read(&path), PidFile::Present(first));
        let again = write_new(&path, &record(101, None)).unwrap_err();
        assert_eq!(again.kind(), std::io::ErrorKind::AlreadyExists);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(matches!(read(&path), PidFile::Untrusted(_)));
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }

        remove_if_owned_by(&path, 999);
        assert!(path.exists(), "another daemon's pid file is kept");
        remove_if_owned_by(&path, 100);
        assert!(!path.exists());
    }

    #[test]
    fn garbage_is_corrupt_not_a_panic() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("craftd.pid");
        std::fs::write(&path, "12345\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(matches!(read(&path), PidFile::Corrupt(_)));
    }
}
