//! Managed process records (PRD §7.6).
//!
//! A process record describes an OS process the platform started and
//! supervises. The record is durable; the OS process is not: after a daemon or
//! host restart a live record is reconciled to `Lost` until its real fate is
//! known. A "restart" of a process creates a **new** record.
//!
//! Commands and arguments may contain sensitive data; callers must redact
//! them before logging and must not place secrets in arguments or the
//! environment reference.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::common::{ErrorInfo, validate_path};
use crate::errors::{DomainResult, ValidationError};
use crate::ids::{ExecutorId, ProcessId, RuntimeId, SessionId};
use crate::state::{ProcessStatus, StateMachine};

/// A supervised process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessRecord {
    /// Identity.
    pub id: ProcessId,
    /// Runtime that started it.
    pub runtime_id: RuntimeId,
    /// Owning session.
    pub session_id: SessionId,
    /// Program to run.
    pub command: String,
    /// Arguments (argv without the program; never shell-interpolated).
    #[serde(default)]
    pub arguments: Vec<String>,
    /// Working directory as seen by the executor.
    pub working_directory: String,
    /// Reference (name) of the environment configuration used; values are
    /// never stored here.
    #[serde(default)]
    pub environment_reference: Option<String>,
    /// OS process id once spawned.
    #[serde(default)]
    pub pid: Option<u32>,
    /// Executor running it.
    #[serde(default)]
    pub executor_id: Option<ExecutorId>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// When the OS process was started.
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    /// When it ended (exit, termination or failure).
    #[serde(default)]
    pub ended_at: Option<DateTime<Utc>>,
    /// Status.
    pub status: ProcessStatus,
    /// Exit code, when it exited normally.
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// Terminating signal number, when killed by a signal.
    #[serde(default)]
    pub signal: Option<i32>,
    /// Failure details.
    #[serde(default)]
    pub error: Option<ErrorInfo>,
}

impl ProcessRecord {
    /// Create a record in `Starting` status.
    pub fn new(
        runtime_id: RuntimeId,
        session_id: SessionId,
        command: impl Into<String>,
        arguments: Vec<String>,
        working_directory: impl Into<String>,
        executor_id: Option<ExecutorId>,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        let command = command.into();
        let working_directory = working_directory.into();
        if command.trim().is_empty() {
            return Err(ValidationError::new("command", "must not be blank").into());
        }
        if command.contains('\0') || arguments.iter().any(|a| a.contains('\0')) {
            return Err(ValidationError::new("command", "must not contain NUL").into());
        }
        validate_path("working_directory", &working_directory)?;
        Ok(Self {
            id: ProcessId::new(),
            runtime_id,
            session_id,
            command,
            arguments,
            working_directory,
            environment_reference: None,
            pid: None,
            executor_id,
            created_at: now,
            started_at: None,
            ended_at: None,
            status: ProcessStatus::INITIAL,
            exit_code: None,
            signal: None,
            error: None,
        })
    }

    /// `Starting -> Running` with the spawned `pid`.
    pub fn mark_running(&mut self, pid: u32, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(ProcessStatus::Running)?;
        self.pid = Some(pid);
        self.started_at = Some(now);
        Ok(())
    }

    /// `-> Stopping`: a stop/kill signal has been requested.
    pub fn request_stop(&mut self) -> DomainResult<()> {
        self.status = self.status.transition(ProcessStatus::Stopping)?;
        Ok(())
    }

    /// The process exited on its own with `code`.
    pub fn mark_exited(&mut self, code: i32, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(ProcessStatus::Exited)?;
        self.exit_code = Some(code);
        self.ended_at = Some(now);
        Ok(())
    }

    /// The process was terminated, optionally by `signal`.
    pub fn mark_terminated(&mut self, signal: Option<i32>, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(ProcessStatus::Terminated)?;
        self.signal = signal;
        self.ended_at = Some(now);
        Ok(())
    }

    /// The process could not be started or supervised.
    pub fn mark_failed(&mut self, error: ErrorInfo, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(ProcessStatus::Failed)?;
        self.error = Some(error);
        self.ended_at = Some(now);
        Ok(())
    }

    /// Supervisor lost track of the process (e.g. after a restart). Does not
    /// claim the process died.
    pub fn mark_lost(&mut self) -> DomainResult<()> {
        self.status = self.status.transition(ProcessStatus::Lost)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;

    fn record() -> ProcessRecord {
        ProcessRecord::new(
            RuntimeId::new(),
            SessionId::new(),
            "cargo",
            vec!["watch".into()],
            "/work",
            None,
            test_epoch(),
        )
        .unwrap()
    }

    #[test]
    fn validation() {
        let mk = |c: &str, a: Vec<String>, w: &str| {
            ProcessRecord::new(
                RuntimeId::new(),
                SessionId::new(),
                c,
                a,
                w,
                None,
                test_epoch(),
            )
        };
        assert!(mk("", vec![], "/w").is_err());
        assert!(mk("ls", vec![], "").is_err());
        assert!(mk("ls", vec!["a\0b".into()], "/w").is_err());
    }

    #[test]
    fn normal_lifecycle() {
        let mut p = record();
        p.mark_running(4242, test_epoch()).unwrap();
        assert_eq!(p.pid, Some(4242));
        p.mark_exited(0, test_epoch()).unwrap();
        assert_eq!(p.exit_code, Some(0));
        assert!(p.ended_at.is_some());
        assert!(p.mark_terminated(Some(9), test_epoch()).is_err());
    }

    #[test]
    fn stop_then_terminated() {
        let mut p = record();
        p.mark_running(1, test_epoch()).unwrap();
        p.request_stop().unwrap();
        p.mark_terminated(Some(15), test_epoch()).unwrap();
        assert_eq!(p.signal, Some(15));
        assert!(!p.status.is_live());
    }

    #[test]
    fn restart_does_not_claim_survival() {
        let mut p = record();
        p.mark_running(1, test_epoch()).unwrap();
        p.mark_lost().unwrap();
        assert!(p.status.is_live(), "lost may still be running; unknown");
        assert!(p.exit_code.is_none());
        // Reconciler later learns the outcome.
        p.mark_terminated(None, test_epoch()).unwrap();
    }

    #[test]
    fn spawn_failure() {
        let mut p = record();
        p.mark_failed(ErrorInfo::new("spawn", "ENOENT"), test_epoch())
            .unwrap();
        assert!(p.pid.is_none());
        assert!(p.mark_running(1, test_epoch()).is_err());
    }
}
