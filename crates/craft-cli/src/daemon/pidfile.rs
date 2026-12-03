//! The pid file: who the daemon is.
//!
//! The **daemon** writes it (one JSON object, once it is listening) and
//! removes it on graceful shutdown. The CLI never writes it: it reads it,
//! validates it, and removes it only when it is provably a leftover.
//!
//! ```json
//! {"pid": 48213, "started_at": "2026-12-01T10:00:00Z",
//!  "exe": "/usr/local/bin/craft-daemon", "socket": "/run/user/1000/craft/craft.sock",
//!  "version": "0.1.0"}
//! ```
//!
//! A record is the running daemon only while its pid is alive **and** that
//! process did not start after `started_at`: a process that reused the pid
//! necessarily started later, and must never be signalled.

use std::path::Path;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use super::process::ProcessTable;

/// Slack when comparing a process start time with `started_at`: the kernel
/// reports boot time in whole seconds and start times in clock ticks.
const START_TIME_TOLERANCE_SECS: i64 = 2;

/// The content of the pid file. Unknown members are ignored so that the
/// daemon can add to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PidRecord {
    /// Process id of the daemon.
    pub pid: u32,
    /// When the daemon began listening.
    pub started_at: DateTime<Utc>,
    /// The daemon executable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe: Option<String>,
    /// The unix socket it serves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<String>,
    /// The daemon version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Whether a recorded process is still the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Liveness {
    /// Alive, and not started after the record was written (or the platform
    /// cannot tell when it started).
    Running,
    /// No such process.
    Dead,
    /// A process with this pid exists but started after the record was
    /// written: the pid was reused by an unrelated process.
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
                "pid {pid} now belongs to another process (it started after the pid file was \
                 written)"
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
    match processes.start_time(record.pid) {
        Some(started)
            if started > record.started_at + Duration::seconds(START_TIME_TOLERANCE_SECS) =>
        {
            Liveness::PidReused
        }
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
    /// The file is not a regular file of the current user, or others can
    /// write it. It is neither believed nor deleted; the user has to look.
    Untrusted(String),
    /// The file is ours but unreadable or not a pid record: a leftover.
    Corrupt(String),
}

/// Reads the pid file. It is trusted only when it is a regular file owned by
/// the current user that nobody else can write.
#[must_use]
pub fn read(path: &Path) -> PidFile {
    if std::fs::symlink_metadata(path).is_err() {
        return PidFile::Absent;
    }
    if let Err(why) = crate::ownership::check_owned_file(path) {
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

#[cfg(test)]
pub(crate) mod testing {
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::Mutex;

    use chrono::{DateTime, Utc};

    use super::{PidRecord, ProcessTable};

    /// A scripted process table: pid to start time.
    #[derive(Debug, Default)]
    pub(crate) struct FakeProcesses(pub(crate) Mutex<HashMap<u32, DateTime<Utc>>>);

    impl FakeProcesses {
        pub(crate) fn with(entries: &[(u32, DateTime<Utc>)]) -> Self {
            Self(Mutex::new(entries.iter().copied().collect()))
        }
    }

    impl ProcessTable for FakeProcesses {
        fn is_alive(&self, pid: u32) -> bool {
            self.0.lock().unwrap().contains_key(&pid)
        }

        fn start_time(&self, pid: u32) -> Option<DateTime<Utc>> {
            self.0.lock().unwrap().get(&pid).copied()
        }
    }

    /// Writes a pid file the way the daemon does. Tests only: the CLI itself
    /// never writes one.
    pub(crate) fn write(path: &Path, record: &PidRecord) {
        write_text(path, &serde_json::to_string(record).unwrap());
    }

    /// Writes `text` with the daemon's pid-file mode, `0600`, whatever the
    /// umask of the test process.
    pub(crate) fn write_text(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::testing::{FakeProcesses, write, write_text};
    use super::*;

    fn at(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_800_000_000 + secs, 0).unwrap()
    }

    fn record(pid: u32, started_at: DateTime<Utc>) -> PidRecord {
        PidRecord {
            pid,
            started_at,
            exe: Some("/usr/bin/craft-daemon".into()),
            socket: Some("/run/craft.sock".into()),
            version: Some("0.1.0".into()),
        }
    }

    #[test]
    fn pid_reuse_is_detected_by_the_start_time() {
        // 100: the daemon (started before it wrote the record).
        // 200: an unrelated process that got the daemon's old pid later.
        let table = FakeProcesses::with(&[(100, at(-3)), (200, at(60))]);
        assert_eq!(liveness(&record(100, at(0)), &table), Liveness::Running);
        assert_eq!(liveness(&record(200, at(0)), &table), Liveness::PidReused);
        assert_eq!(liveness(&record(300, at(0)), &table), Liveness::Dead);
        // Clock granularity must not turn the daemon into a stranger.
        let table = FakeProcesses::with(&[(100, at(1))]);
        assert_eq!(liveness(&record(100, at(0)), &table), Liveness::Running);
        assert!(
            Liveness::PidReused
                .stale_reason(200)
                .unwrap()
                .contains("another process")
        );
        assert!(Liveness::Running.stale_reason(100).is_none());
    }

    #[test]
    fn the_daemon_contract_format_is_read() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("craftd.pid");
        assert_eq!(read(&path), PidFile::Absent);
        write_text(
            &path,
            r#"{"pid": 48213, "started_at": "2026-12-01T10:00:00Z", "exe": "/bin/craft-daemon",
                "socket": "/run/craft.sock", "version": "0.1.0", "added_later": true}"#,
        );
        let PidFile::Present(found) = read(&path) else {
            panic!("the contract format must parse");
        };
        assert_eq!(found.pid, 48213);
        assert_eq!(found.version.as_deref(), Some("0.1.0"));
        assert_eq!(found.started_at.to_rfc3339(), "2026-12-01T10:00:00+00:00");

        // Only pid and started_at are required.
        write_text(&path, r#"{"pid": 7, "started_at": "2026-12-01T10:00:00Z"}"#);
        assert!(matches!(read(&path), PidFile::Present(_)));
        write(&path, &record(9, at(0)));
        assert_eq!(read(&path), PidFile::Present(record(9, at(0))));
    }

    #[test]
    fn garbage_is_corrupt_and_writable_by_others_is_untrusted() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("craftd.pid");
        write_text(&path, "12345\n");
        assert!(matches!(read(&path), PidFile::Corrupt(_)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            write(&path, &record(9, at(0)));
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(
                matches!(read(&path), PidFile::Present(_)),
                "readable is fine"
            );
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
            assert!(matches!(read(&path), PidFile::Untrusted(_)));
        }
    }
}
