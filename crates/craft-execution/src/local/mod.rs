//! The local executor: runs on the daemon's host as the daemon's user.
//!
//! # This is not a sandbox
//!
//! [`ExecutorCapabilities::sandboxed`] is `false`. The executor validates
//! working directories and file paths against the policy's workspace roots,
//! builds a filtered environment, bounds time and output, and terminates
//! process trees. A command it is allowed to run can still read any file the
//! daemon's user can read and use the network. Use the container executor for
//! isolation.
//!
//! # Platform notes
//!
//! * Unix: every command and managed process leads its own process group;
//!   cancellation, timeout and `terminate` signal the whole group.
//! * Windows: best effort. Termination uses `taskkill /T /F` (forceful, no
//!   graceful phase, no job object, so descendants that detach from the tree
//!   survive). Only `Terminate` and `Kill` signals are supported.

mod fs;
mod process;
mod workspace;

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use craft_domain::ids::ExecutorId;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::error::{ExecutionError, Result};
use crate::executor::{
    CommandExecutor, CommandOutput, CommandSpec, ExecContext, Executor, ExecutorCapabilities,
    ExecutorKind, FileSystem, Invocation, ProcessBackend, Snapshotter, Termination,
    WorkspaceProvisioner,
};
use crate::policy::{AccessKind, AuditAction, AuditDraft, AuditOutcome, ExecutionPolicy};
use crate::runner::{RunRequest, run_command};

/// A command ready to hand to the runner.
pub(crate) struct Prepared {
    pub request: RunRequest,
    pub env_names: Vec<String>,
    pub env_stripped: Vec<String>,
    pub cwd_display: String,
}

/// Local execution backend. See the module documentation for its limits.
#[derive(Debug, Clone)]
pub struct LocalExecutor {
    id: ExecutorId,
    policy: Arc<ExecutionPolicy>,
    permits: Arc<Semaphore>,
    snapshot_dir: Option<PathBuf>,
}

impl LocalExecutor {
    /// Create an executor governed by `policy`.
    #[must_use]
    pub fn new(policy: Arc<ExecutionPolicy>) -> Self {
        Self::with_id(ExecutorId::new(), policy)
    }

    /// Create an executor with a specific identity.
    #[must_use]
    pub fn with_id(id: ExecutorId, policy: Arc<ExecutionPolicy>) -> Self {
        let permits = Arc::new(Semaphore::new(policy.limits().max_concurrent_processes));
        Self {
            id,
            policy,
            permits,
            snapshot_dir: None,
        }
    }

    /// Enable the [`Snapshotter`] capability, storing snapshots under `dir`.
    /// The directory must not be inside a workspace being snapshotted.
    #[must_use]
    pub fn with_snapshot_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.snapshot_dir = Some(dir.into());
        self
    }

    /// The governing policy.
    #[must_use]
    pub fn policy(&self) -> &Arc<ExecutionPolicy> {
        &self.policy
    }

    /// Number of process slots currently free.
    #[must_use]
    pub fn available_slots(&self) -> usize {
        self.permits.available_permits()
    }

    pub(crate) fn acquire_slot(&self) -> Result<OwnedSemaphorePermit> {
        Arc::clone(&self.permits)
            .try_acquire_owned()
            .map_err(|_| ExecutionError::LimitExceeded {
                limit: "max_concurrent_processes",
                max: self.policy.limits().max_concurrent_processes as u64,
            })
    }

    /// Validate and translate a command or process request.
    pub(crate) fn prepare(
        &self,
        invocation: &Invocation,
        cwd: Option<&std::path::Path>,
        env: &std::collections::BTreeMap<String, String>,
        timeout: Option<std::time::Duration>,
        stdin: Option<Vec<u8>>,
        max_output: Option<usize>,
    ) -> Result<Prepared> {
        self.policy.check_invocation(invocation)?;
        let cwd_resolved = match cwd {
            Some(c) => self.policy.guard().resolve(c, AccessKind::Cwd)?.path,
            None => self.policy.guard().base().to_path_buf(),
        };
        let meta = std::fs::metadata(&cwd_resolved)
            .map_err(|e| ExecutionError::io("cwd", cwd_resolved.display().to_string(), e))?;
        if !meta.is_dir() {
            return Err(ExecutionError::InvalidInput(format!(
                "working directory `{}` is not a directory",
                cwd_resolved.display()
            )));
        }
        let built = self.policy.build_env(env);
        let (program, args) = match invocation {
            Invocation::Argv { argv } => (argv[0].clone(), argv[1..].to_vec()),
            Invocation::Shell { script } => shell_command(script),
        };
        Ok(Prepared {
            env_names: built.names(),
            env_stripped: built.stripped_names(),
            cwd_display: cwd_resolved.display().to_string(),
            request: RunRequest {
                program,
                args,
                env: built.vars,
                cwd: Some(cwd_resolved),
                stdin,
                timeout: Some(self.policy.effective_timeout(timeout)),
                max_output: self.policy.effective_output_limit(max_output),
                kill_grace: self.policy.limits().kill_grace,
            },
        })
    }
}

#[cfg(unix)]
fn shell_command(script: &str) -> (String, Vec<String>) {
    (
        "/bin/sh".to_owned(),
        vec!["-c".to_owned(), script.to_owned()],
    )
}

#[cfg(windows)]
fn shell_command(script: &str) -> (String, Vec<String>) {
    ("cmd".to_owned(), vec!["/C".to_owned(), script.to_owned()])
}

#[async_trait]
impl Executor for LocalExecutor {
    fn id(&self) -> &ExecutorId {
        &self.id
    }

    fn kind(&self) -> ExecutorKind {
        ExecutorKind::Local
    }

    fn capabilities(&self) -> ExecutorCapabilities {
        ExecutorCapabilities {
            commands: true,
            files: true,
            processes: true,
            workspaces: true,
            snapshots: self.snapshot_dir.is_some(),
            pipes: true,
            pty: false,
            process_tree_kill: true,
            survives_daemon_restart: false,
            // Not enforceable without `unsafe` (see the policy module).
            resource_limits: false,
            network_policy: false,
            filesystem_isolation: false,
            sandboxed: false,
        }
    }

    fn commands(&self) -> Option<&dyn CommandExecutor> {
        Some(self)
    }

    fn files(&self) -> Option<&dyn FileSystem> {
        Some(self)
    }

    fn processes(&self) -> Option<&dyn ProcessBackend> {
        Some(self)
    }

    fn workspaces(&self) -> Option<&dyn WorkspaceProvisioner> {
        Some(self)
    }

    fn snapshots(&self) -> Option<&dyn Snapshotter> {
        self.snapshot_dir
            .is_some()
            .then_some(self as &dyn Snapshotter)
    }
}

#[async_trait]
impl CommandExecutor for LocalExecutor {
    async fn execute_command(&self, spec: CommandSpec, ctx: &ExecContext) -> Result<CommandOutput> {
        let target = spec.invocation.display();
        let prepared = match self.prepare(
            &spec.invocation,
            spec.cwd.as_deref(),
            &spec.env,
            spec.timeout,
            spec.stdin.clone(),
            spec.max_output_bytes,
        ) {
            Ok(p) => p,
            Err(e) => {
                return Err(self.policy.audit_error(
                    &self.id,
                    &ctx.actor,
                    AuditAction::Command,
                    &target,
                    e,
                ));
            }
        };
        let _slot = match self.acquire_slot() {
            Ok(slot) => slot,
            Err(e) => {
                return Err(self.policy.audit_error(
                    &self.id,
                    &ctx.actor,
                    AuditAction::Command,
                    &target,
                    e,
                ));
            }
        };
        let result = run_command(prepared.request, ctx).await;
        match result {
            Ok(output) => {
                let outcome = match output.termination {
                    Termination::Exited => AuditOutcome::Success,
                    Termination::TimedOut => AuditOutcome::TimedOut,
                    Termination::Cancelled => AuditOutcome::Cancelled,
                };
                let mut draft = AuditDraft::new(AuditAction::Command, target, outcome);
                draft.cwd = Some(prepared.cwd_display);
                draft.env_names = prepared.env_names;
                draft.env_stripped = prepared.env_stripped;
                draft.detail = Some(match (output.exit_code, output.signal) {
                    (Some(code), _) => format!("exit_code={code}"),
                    (None, Some(sig)) => format!("signal={sig}"),
                    (None, None) => "no exit status".to_owned(),
                });
                draft.duration = Some(output.duration);
                self.policy.emit(&self.id, &ctx.actor, draft);
                Ok(output)
            }
            Err(e) => {
                Err(self
                    .policy
                    .audit_error(&self.id, &ctx.actor, AuditAction::Command, &target, e))
            }
        }
    }
}
