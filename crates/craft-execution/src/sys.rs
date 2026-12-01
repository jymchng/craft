//! Platform glue: signalling process groups, liveness and start times.
//!
//! Everything here uses safe APIs only (`nix` on Unix, the `taskkill` binary
//! on Windows).

use std::io;

use chrono::{DateTime, Utc};

use crate::executor::{PidIdentity, ProcessLiveness, Signal};

#[cfg(unix)]
fn to_nix(signal: Signal) -> nix::sys::signal::Signal {
    use nix::sys::signal::Signal as S;
    match signal {
        Signal::Interrupt => S::SIGINT,
        Signal::Terminate => S::SIGTERM,
        Signal::Kill => S::SIGKILL,
        Signal::Hangup => S::SIGHUP,
        Signal::User1 => S::SIGUSR1,
        Signal::User2 => S::SIGUSR2,
    }
}

/// Numeric value of a signal on this platform (for records and tests).
#[cfg(unix)]
#[must_use]
pub fn signal_number(signal: Signal) -> i32 {
    to_nix(signal) as i32
}

/// Numeric value of a signal on this platform.
#[cfg(not(unix))]
#[must_use]
pub const fn signal_number(_signal: Signal) -> i32 {
    0
}

/// Deliver `signal` to the process group led by `pid`.
///
/// A group that no longer exists is not an error (the goal "it is gone" is
/// already met).
#[cfg(unix)]
pub(crate) fn signal_group(pid: u32, signal: Signal) -> io::Result<()> {
    use nix::errno::Errno;
    use nix::sys::signal::killpg;
    use nix::unistd::Pid;
    let raw = i32::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    match killpg(Pid::from_raw(raw), to_nix(signal)) {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(e) => Err(io::Error::from(e)),
    }
}

/// Windows: forceful tree termination through `taskkill /T /F`. There is no
/// graceful tree signal and no job object (that needs `unsafe`), so a
/// descendant that detaches from the tree is not killed.
#[cfg(windows)]
pub(crate) fn signal_group(pid: u32, signal: Signal) -> io::Result<()> {
    match signal {
        Signal::Terminate | Signal::Kill => {
            let status = std::process::Command::new("taskkill")
                .args(["/T", "/F", "/PID", &pid.to_string()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()?;
            // taskkill exits non-zero when the process is already gone; treat
            // that as success.
            let _ = status;
            Ok(())
        }
        _ => Err(io::Error::from(io::ErrorKind::Unsupported)),
    }
}

/// Whether a live (non-zombie) process with this pid exists.
#[cfg(unix)]
pub(crate) fn pid_is_alive(pid: u32) -> bool {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    let Ok(raw) = i32::try_from(pid) else {
        return false;
    };
    if let Some(state) = linux_proc_state(pid) {
        return !matches!(state, 'Z' | 'X');
    }
    // `None` signal performs only the existence/permission check. EPERM means
    // it exists but belongs to someone else.
    matches!(
        kill(Pid::from_raw(raw), None),
        Ok(()) | Err(nix::errno::Errno::EPERM)
    )
}

/// Whether a live process with this pid exists.
#[cfg(windows)]
pub(crate) fn pid_is_alive(pid: u32) -> bool {
    std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
        .unwrap_or(false)
}

/// Parse `/proc/<pid>/stat` into (state, starttime_ticks).
#[cfg(target_os = "linux")]
fn proc_stat(pid: u32) -> Option<(char, u64)> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name is parenthesised and may contain spaces or parens;
    // everything after the *last* ')' is whitespace separated.
    let rest = text.get(text.rfind(')')? + 1..)?;
    let mut fields = rest.split_whitespace();
    let state = fields.next()?.chars().next()?;
    // Field 22 (starttime) is the 20th field after the state (field 3).
    let start = fields.nth(18)?.parse().ok()?;
    Some((state, start))
}

#[cfg(target_os = "linux")]
fn linux_proc_state(pid: u32) -> Option<char> {
    proc_stat(pid).map(|(s, _)| s)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn linux_proc_state(_pid: u32) -> Option<char> {
    None
}

/// Kernel-reported start time of the process, when the platform exposes it
/// (Linux only; assumes `USER_HZ` = 100, which holds on every mainstream
/// Linux configuration).
#[cfg(target_os = "linux")]
#[must_use]
pub fn process_start_time(pid: u32) -> Option<DateTime<Utc>> {
    const USER_HZ: u64 = 100;
    let (_, ticks) = proc_stat(pid)?;
    let stat = std::fs::read_to_string("/proc/stat").ok()?;
    let btime: i64 = stat
        .lines()
        .find_map(|l| l.strip_prefix("btime "))?
        .trim()
        .parse()
        .ok()?;
    let millis = i64::try_from(ticks * 1000 / USER_HZ).ok()?;
    DateTime::<Utc>::from_timestamp_millis(btime.checked_mul(1000)?.checked_add(millis)?)
}

/// Start time is unavailable on this platform.
#[cfg(not(target_os = "linux"))]
#[must_use]
pub fn process_start_time(_pid: u32) -> Option<DateTime<Utc>> {
    None
}

/// Tolerance between a recorded `started_at` and the kernel start time.
/// `btime` has one-second granularity and the supervisor stamps `started_at`
/// slightly after the spawn.
const START_TIME_TOLERANCE_SECS: i64 = 5;

/// Classify a recorded pid, guarding against pid reuse where possible.
#[must_use]
pub fn classify_pid(identity: PidIdentity) -> ProcessLiveness {
    if !pid_is_alive(identity.pid) {
        return ProcessLiveness::Gone;
    }
    let (Some(recorded), Some(actual)) = (identity.started_at, process_start_time(identity.pid))
    else {
        return ProcessLiveness::AliveUnverified;
    };
    if (actual - recorded).num_seconds().abs() <= START_TIME_TOLERANCE_SECS {
        ProcessLiveness::Alive
    } else {
        ProcessLiveness::PidReused
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn own_pid_is_alive_and_classified() {
        let pid = std::process::id();
        assert!(pid_is_alive(pid));
        let verdict = classify_pid(PidIdentity {
            pid,
            started_at: process_start_time(pid),
        });
        assert!(matches!(
            verdict,
            ProcessLiveness::Alive | ProcessLiveness::AliveUnverified
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mismatched_start_time_means_pid_reuse() {
        let pid = std::process::id();
        let wrong = process_start_time(pid).map(|t| t - chrono::Duration::hours(2));
        assert_eq!(
            classify_pid(PidIdentity {
                pid,
                started_at: wrong
            }),
            ProcessLiveness::PidReused
        );
    }

    #[test]
    fn absurd_pid_is_gone() {
        assert_eq!(
            classify_pid(PidIdentity {
                pid: 4_000_000_000,
                started_at: None
            }),
            ProcessLiveness::Gone
        );
    }
}
