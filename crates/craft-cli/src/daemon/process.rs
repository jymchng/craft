//! Looking at and signalling operating-system processes, without `unsafe`.
//!
//! A pid alone does not identify a process: the kernel reuses pids. The pid
//! file therefore also records when the daemon started, and a process is
//! "the daemon" only if it exists and did not start *after* that moment (a
//! process that reused the pid necessarily started later).

use chrono::{DateTime, Utc};

/// What the manager needs to know about processes. A trait so the pid-reuse
/// guard can be tested without real processes.
pub trait ProcessTable: Send + Sync {
    /// True when a process with this pid exists and is not a zombie.
    fn is_alive(&self, pid: u32) -> bool;
    /// When the process with this pid started, where the platform exposes it
    /// (Linux). `None` means "cannot tell".
    fn start_time(&self, pid: u32) -> Option<DateTime<Utc>>;
}

/// Signals the manager sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// Polite termination request (SIGTERM).
    Terminate,
    /// Unconditional kill (SIGKILL); only ever sent with `--force`.
    Kill,
}

/// The real process table of this machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemProcesses;

/// Parses `/proc/<pid>/stat`: returns `(state, starttime in clock ticks since
/// boot)`. The command name (field 2) may contain spaces and parentheses, so
/// fields are counted after the last `)`.
#[must_use]
pub fn parse_proc_stat(stat: &str) -> Option<(char, u64)> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // After the command name: field 3 (state) is index 0, field 22
    // (starttime) is index 19.
    let state = fields.first()?.chars().next()?;
    let start = fields.get(19)?.parse().ok()?;
    Some((state, start))
}

/// Extracts the boot time (seconds since the epoch) from `/proc/stat`.
#[must_use]
pub fn parse_boot_time(proc_stat: &str) -> Option<i64> {
    proc_stat
        .lines()
        .find_map(|line| line.strip_prefix("btime "))
        .and_then(|value| value.trim().parse().ok())
}

/// Converts a start time in clock ticks since boot to wall-clock time.
#[must_use]
pub fn start_time_from_ticks(
    boot_secs: i64,
    start_ticks: u64,
    ticks_per_sec: u64,
) -> Option<DateTime<Utc>> {
    if ticks_per_sec == 0 {
        return None;
    }
    let secs = i64::try_from(start_ticks / ticks_per_sec).ok()?;
    let nanos = (start_ticks % ticks_per_sec) * 1_000_000_000 / ticks_per_sec;
    DateTime::from_timestamp(boot_secs.checked_add(secs)?, u32::try_from(nanos).ok()?)
}

#[cfg(target_os = "linux")]
fn proc_stat(pid: u32) -> Option<(char, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_proc_stat(&stat)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn kill_probe(pid: u32) -> bool {
    use nix::errno::Errno;
    let Ok(raw) = i32::try_from(pid) else {
        return false;
    };
    if raw <= 0 {
        return false;
    }
    match nix::sys::signal::kill(nix::unistd::Pid::from_raw(raw), None) {
        Ok(()) => true,
        // The process exists but belongs to someone else.
        Err(Errno::EPERM) => true,
        Err(_) => false,
    }
}

impl ProcessTable for SystemProcesses {
    fn is_alive(&self, pid: u32) -> bool {
        #[cfg(target_os = "linux")]
        {
            // A zombie has exited; only its parent has not collected it yet.
            matches!(proc_stat(pid), Some((state, _)) if state != 'Z' && state != 'X')
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            kill_probe(pid)
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
            false
        }
    }

    fn start_time(&self, pid: u32) -> Option<DateTime<Utc>> {
        #[cfg(target_os = "linux")]
        {
            let (_, ticks) = proc_stat(pid)?;
            let boot = parse_boot_time(&std::fs::read_to_string("/proc/stat").ok()?)?;
            let per_sec = nix::unistd::sysconf(nix::unistd::SysconfVar::CLK_TCK)
                .ok()
                .flatten()
                .and_then(|v| u64::try_from(v).ok())?;
            start_time_from_ticks(boot, ticks, per_sec)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = pid;
            None
        }
    }
}

/// Sends `signal` to `pid`. Returns `Ok(false)` when the process no longer
/// exists. Unsupported on non-unix platforms.
pub fn send_signal(pid: u32, signal: Signal) -> Result<bool, String> {
    #[cfg(unix)]
    {
        use nix::errno::Errno;
        use nix::sys::signal::Signal as Sig;
        let raw = i32::try_from(pid).map_err(|_| format!("pid {pid} is out of range"))?;
        if raw <= 1 {
            return Err(format!("refusing to signal pid {pid}"));
        }
        let sig = match signal {
            Signal::Terminate => Sig::SIGTERM,
            Signal::Kill => Sig::SIGKILL,
        };
        match nix::sys::signal::kill(nix::unistd::Pid::from_raw(raw), sig) {
            Ok(()) => Ok(true),
            Err(Errno::ESRCH) => Ok(false),
            Err(error) => Err(format!("cannot signal pid {pid}: {error}")),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (pid, signal);
        Err("signalling processes is not supported on this platform".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_survives_hostile_command_names() {
        let stat = "4242 (evil) name (x)) S 1 4242 4242 0 -1 4194304 100 0 0 0 1 2 0 0 20 0 1 0 \
                    987654 1000000 200 18446744073709551615";
        assert_eq!(parse_proc_stat(stat), Some(('S', 987_654)));
        assert_eq!(parse_proc_stat("garbage"), None);
    }

    #[test]
    fn start_time_is_boot_time_plus_ticks() {
        let stat = "cpu  1 2 3\nbtime 1800000000\nprocesses 5\n";
        assert_eq!(parse_boot_time(stat), Some(1_800_000_000));
        let start = start_time_from_ticks(1_800_000_000, 250, 100).unwrap();
        assert_eq!(start.timestamp(), 1_800_000_002);
        assert_eq!(start.timestamp_subsec_millis(), 500);
        assert_eq!(start_time_from_ticks(0, 1, 0), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn this_process_is_alive_and_started_in_the_past() {
        let me = std::process::id();
        let table = SystemProcesses;
        assert!(table.is_alive(me));
        let started = table.start_time(me).unwrap();
        assert!(started <= Utc::now() + chrono::Duration::seconds(2));
        assert!(started > Utc::now() - chrono::Duration::days(365));
        assert_eq!(
            table.start_time(me),
            Some(started),
            "stable for one process"
        );
        assert!(!table.is_alive(u32::MAX - 7));
    }

    #[cfg(unix)]
    #[test]
    fn init_is_never_signalled() {
        assert!(send_signal(1, Signal::Terminate).is_err());
        assert!(send_signal(0, Signal::Terminate).is_err());
    }
}
