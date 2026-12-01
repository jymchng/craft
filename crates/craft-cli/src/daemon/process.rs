//! Looking at and signalling operating-system processes, without `unsafe`.
//!
//! A pid alone does not identify a process: the kernel reuses pids. The pid
//! file therefore also records a **start token** (the process start time as
//! the kernel reports it), and a process is "the daemon" only when both match.

/// What the manager needs to know about processes. A trait so the pid-reuse
/// guard can be tested without real processes.
pub trait ProcessTable: Send + Sync {
    /// True when a process with this pid exists and is not a zombie.
    fn is_alive(&self, pid: u32) -> bool;
    /// An opaque token that differs between two processes that had the same
    /// pid at different times (the kernel's start time). `None` when the
    /// platform cannot tell.
    fn start_token(&self, pid: u32) -> Option<String>;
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

/// Parses `/proc/<pid>/stat`: returns `(state, starttime)`. The command name
/// (field 2) may contain spaces and parentheses, so fields are counted after
/// the last `)`.
#[must_use]
pub fn parse_proc_stat(stat: &str) -> Option<(char, String)> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // After the command name: field 3 (state) is index 0, field 22
    // (starttime) is index 19.
    let state = fields.first()?.chars().next()?;
    let start = (*fields.get(19)?).to_owned();
    Some((state, start))
}

#[cfg(target_os = "linux")]
fn proc_stat(pid: u32) -> Option<(char, String)> {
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

    fn start_token(&self, pid: u32) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            proc_stat(pid).map(|(_, start)| start)
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            // `ps` prints the start time; it is stable for the life of the
            // process and differs for a later process with the same pid.
            let output = std::process::Command::new("ps")
                .args(["-o", "lstart=", "-p", &pid.to_string()])
                .output()
                .ok()?;
            let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            (!text.is_empty()).then_some(text)
        }
        #[cfg(not(unix))]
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
        assert_eq!(parse_proc_stat(stat), Some(('S', "987654".to_owned())));
        assert_eq!(parse_proc_stat("garbage"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn this_process_is_alive_and_has_a_stable_token() {
        let me = std::process::id();
        let table = SystemProcesses;
        assert!(table.is_alive(me));
        let token = table.start_token(me);
        assert!(token.is_some());
        assert_eq!(token, table.start_token(me));
        assert!(!table.is_alive(u32::MAX - 7));
    }

    #[cfg(unix)]
    #[test]
    fn init_is_never_signalled() {
        assert!(send_signal(1, Signal::Terminate).is_err());
        assert!(send_signal(0, Signal::Terminate).is_err());
    }
}
