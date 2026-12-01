//! `ProcessBackend` for the local executor.
//!
//! A managed process leads its own process group. Its lifetime is its group's
//! lifetime: when the leader exits (or is terminated) the remaining group
//! members are killed, so a managed process cannot leak descendants. A
//! service that must daemonise should be started as a container or through an
//! external supervisor instead.

use std::process::ExitStatus;
use std::time::Duration;

use async_trait::async_trait;
use tokio::process::{Child, Command};
use tokio::sync::OwnedSemaphorePermit;

use super::LocalExecutor;
use crate::error::{ExecutionError, Result};
use crate::executor::{
    ExecContext, PidIdentity, ProcessBackend, ProcessExit, ProcessHandle, ProcessLiveness,
    ProcessOutput, ProcessSpec, Signal,
};
use crate::policy::{AuditAction, AuditDraft, AuditOutcome};
use crate::runner::terminate_tree;
use crate::sys;

fn exit_of(status: &ExitStatus) -> ProcessExit {
    #[cfg(unix)]
    let signal = {
        use std::os::unix::process::ExitStatusExt;
        status.signal()
    };
    #[cfg(not(unix))]
    let signal = None;
    ProcessExit {
        code: status.code(),
        signal,
    }
}

/// Handle to a locally spawned process.
#[derive(Debug)]
pub(crate) struct LocalProcessHandle {
    child: Child,
    pid: Option<u32>,
    exit: Option<ProcessExit>,
    // Held for the process lifetime; releasing it frees an executor slot.
    _permit: OwnedSemaphorePermit,
}

impl LocalProcessHandle {
    fn sweep_group(&self) {
        if let Some(pid) = self.pid {
            let _ = sys::signal_group(pid, Signal::Kill);
        }
    }
}

#[async_trait]
impl ProcessHandle for LocalProcessHandle {
    fn pid(&self) -> Option<u32> {
        self.pid
    }

    fn take_output(&mut self) -> ProcessOutput {
        ProcessOutput {
            stdout: self
                .child
                .stdout
                .take()
                .map(|s| Box::new(s) as crate::executor::OutputReader),
            stderr: self
                .child
                .stderr
                .take()
                .map(|s| Box::new(s) as crate::executor::OutputReader),
        }
    }

    fn try_status(&mut self) -> Result<Option<ProcessExit>> {
        if let Some(exit) = self.exit {
            return Ok(Some(exit));
        }
        let status = self
            .child
            .try_wait()
            .map_err(|e| ExecutionError::io_bare("try_wait", e))?;
        Ok(status.map(|s| {
            let exit = exit_of(&s);
            self.exit = Some(exit);
            self.sweep_group();
            exit
        }))
    }

    async fn wait(&mut self) -> Result<ProcessExit> {
        if let Some(exit) = self.exit {
            return Ok(exit);
        }
        let status = self
            .child
            .wait()
            .await
            .map_err(|e| ExecutionError::io_bare("wait", e))?;
        let exit = exit_of(&status);
        self.exit = Some(exit);
        self.sweep_group();
        Ok(exit)
    }

    async fn signal(&mut self, signal: Signal) -> Result<()> {
        let Some(pid) = self.pid else {
            return Err(ExecutionError::InvalidState(
                "process has no pid (already reaped)".to_owned(),
            ));
        };
        if self.exit.is_some() {
            return Err(ExecutionError::InvalidState(
                "process has already exited".to_owned(),
            ));
        }
        sys::signal_group(pid, signal).map_err(|e| {
            if e.kind() == std::io::ErrorKind::Unsupported {
                ExecutionError::InvalidInput(format!("signal {signal:?} is not supported here"))
            } else {
                ExecutionError::io_bare("signal", e)
            }
        })
    }

    async fn terminate(&mut self, grace: Duration) -> Result<ProcessExit> {
        if let Some(exit) = self.exit {
            return Ok(exit);
        }
        let status = terminate_tree(&mut self.child, self.pid, grace)
            .await
            .map_err(|e| ExecutionError::io_bare("terminate", e))?;
        let exit = exit_of(&status);
        self.exit = Some(exit);
        Ok(exit)
    }

    fn detach(self: Box<Self>) {
        // `kill_on_drop` is false for managed processes; dropping the handle
        // closes the pipes and leaves the process running. tokio reaps it in
        // the background when it exits.
        drop(self);
    }
}

#[async_trait]
impl ProcessBackend for LocalExecutor {
    async fn start_process(
        &self,
        spec: ProcessSpec,
        ctx: &ExecContext,
    ) -> Result<Box<dyn ProcessHandle>> {
        let target = spec.invocation.display();
        let result = self.spawn_process(&spec);
        match result {
            Ok((handle, cwd, names, stripped)) => {
                let mut draft =
                    AuditDraft::new(AuditAction::ProcessStart, target, AuditOutcome::Success);
                draft.cwd = Some(cwd);
                draft.env_names = names;
                draft.env_stripped = stripped;
                draft.detail = handle.pid.map(|p| format!("pid={p}"));
                self.policy().emit(&self.id, &ctx.actor, draft);
                Ok(Box::new(handle))
            }
            Err(e) => Err(self.policy().audit_error(
                &self.id,
                &ctx.actor,
                AuditAction::ProcessStart,
                &target,
                e,
            )),
        }
    }

    async fn inspect_pid(&self, identity: PidIdentity) -> ProcessLiveness {
        sys::classify_pid(identity)
    }
}

impl LocalExecutor {
    #[allow(clippy::type_complexity)]
    fn spawn_process(
        &self,
        spec: &ProcessSpec,
    ) -> Result<(LocalProcessHandle, String, Vec<String>, Vec<String>)> {
        let prepared = self.prepare(
            &spec.invocation,
            spec.cwd.as_deref(),
            &spec.env,
            None,
            None,
            None,
        )?;
        let permit = self.acquire_slot()?;
        let request = prepared.request;
        let mut cmd = Command::new(&request.program);
        cmd.args(&request.args)
            .env_clear()
            .envs(&request.env)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(false);
        if let Some(cwd) = &request.cwd {
            cmd.current_dir(cwd);
        }
        #[cfg(unix)]
        cmd.process_group(0);
        let child = cmd.spawn().map_err(|source| ExecutionError::Spawn {
            program: request.program.clone(),
            source,
        })?;
        let pid = child.id();
        Ok((
            LocalProcessHandle {
                child,
                pid,
                exit: None,
                _permit: permit,
            },
            prepared.cwd_display,
            prepared.env_names,
            prepared.env_stripped,
        ))
    }
}
