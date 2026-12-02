//! Execution policy: workspace confinement, environment filtering, limits and
//! audit.
//!
//! # The local executor is not a sandbox
//!
//! The policy decides what craft will *attempt*. It cannot stop a command the
//! caller was allowed to run from doing anything the daemon's user can do
//! (read other directories, open network connections, ...). Only the working
//! directory, the environment and file operations performed through
//! [`FileSystem`](crate::FileSystem) are confined. Use the container executor
//! when isolation is required. [`ExecutorCapabilities::sandboxed`]
//! (crate::ExecutorCapabilities) is `false` for the local executor.
//!
//! # Limits that are *not* enforced locally
//!
//! This crate forbids `unsafe`, and `setrlimit` between `fork` and `exec`
//! requires it. Therefore on the local backend **CPU time, memory, open files
//! and per-process pid limits are not enforced**. What is enforced: timeout,
//! captured output size, concurrent process count and (Unix) process-tree
//! termination. Container execution enforces memory, CPUs and pids through
//! the container runtime.

mod audit;
mod env;
mod paths;
mod sensitive;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use craft_domain::clock::{Clock, SystemClock};
use craft_domain::ids::ExecutorId;
use craft_observability::Redactor;

pub use audit::{
    Actor, AuditAction, AuditOutcome, AuditRecord, AuditSink, ChannelAuditSink, MemoryAuditSink,
    NullAuditSink,
};
pub use env::{BuiltEnv, DEFAULT_ALLOWLIST, EnvPolicy, StripReason};
pub use paths::{AccessKind, FinalComponent, PathGuard, ResolvedPath};
pub use sensitive::{RuleScope, SensitivePaths, SensitivePattern, SensitiveRule};

use crate::error::{ExecutionError, Result};
use crate::executor::Invocation;

/// Resource limits applied by executors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessLimits {
    /// Timeout when a command does not specify one.
    pub default_timeout: Duration,
    /// Upper bound for any command timeout.
    pub max_timeout: Duration,
    /// Per-stream capture cap when a command does not specify one.
    pub default_output_bytes: usize,
    /// Upper bound for any per-stream capture cap.
    pub max_output_bytes: usize,
    /// Maximum concurrently running commands plus managed processes per
    /// executor. Excess requests fail fast with `LimitExceeded`.
    pub max_concurrent_processes: usize,
    /// Maximum bytes returned by `read_file` when the caller gives no cap.
    pub max_file_bytes: u64,
    /// Time between the polite termination signal and the forced kill.
    pub kill_grace: Duration,
}

impl Default for ProcessLimits {
    fn default() -> Self {
        Self {
            default_timeout: Duration::from_secs(120),
            max_timeout: Duration::from_secs(3600),
            default_output_bytes: 1024 * 1024,
            max_output_bytes: 16 * 1024 * 1024,
            max_concurrent_processes: 64,
            max_file_bytes: 8 * 1024 * 1024,
            kill_grace: Duration::from_secs(5),
        }
    }
}

/// Where the host environment comes from.
#[derive(Debug, Clone)]
pub enum HostEnv {
    /// The current process environment, read at each call.
    Process,
    /// A fixed map (deterministic tests, remote executors).
    Fixed(BTreeMap<String, String>),
}

/// An audit record before the executor identity and time are attached.
#[derive(Debug, Clone)]
pub struct AuditDraft {
    /// Action.
    pub action: AuditAction,
    /// Target (command line or path); redacted on emit.
    pub target: String,
    /// Working directory.
    pub cwd: Option<String>,
    /// Env names passed.
    pub env_names: Vec<String>,
    /// Env names stripped.
    pub env_stripped: Vec<String>,
    /// Outcome; reason strings are redacted on emit.
    pub outcome: AuditOutcome,
    /// Detail; redacted on emit.
    pub detail: Option<String>,
    /// Duration.
    pub duration: Option<Duration>,
}

impl AuditDraft {
    /// A draft with only the essentials.
    #[must_use]
    pub fn new(action: AuditAction, target: impl Into<String>, outcome: AuditOutcome) -> Self {
        Self {
            action,
            target: target.into(),
            cwd: None,
            env_names: Vec::new(),
            env_stripped: Vec::new(),
            outcome,
            detail: None,
            duration: None,
        }
    }
}

/// Everything an executor needs to decide what is allowed.
#[derive(Debug, Clone)]
pub struct ExecutionPolicy {
    guard: PathGuard,
    env: EnvPolicy,
    limits: ProcessLimits,
    allow_shell: bool,
    host_env: HostEnv,
    audit: Arc<dyn AuditSink>,
    redactor: Arc<Redactor>,
    clock: Arc<dyn Clock>,
}

impl ExecutionPolicy {
    /// Start building a policy confined to `roots`.
    #[must_use]
    pub fn builder(roots: impl IntoIterator<Item = PathBuf>) -> ExecutionPolicyBuilder {
        ExecutionPolicyBuilder {
            roots: roots.into_iter().collect(),
            sensitive: SensitivePaths::defaults(),
            env: EnvPolicy::default(),
            limits: ProcessLimits::default(),
            allow_shell: true,
            host_env: HostEnv::Process,
            audit: Arc::new(NullAuditSink),
            redactor: None,
            clock: Arc::new(SystemClock),
        }
    }

    /// The path guard.
    #[must_use]
    pub const fn guard(&self) -> &PathGuard {
        &self.guard
    }

    /// The environment policy.
    #[must_use]
    pub const fn env_policy(&self) -> &EnvPolicy {
        &self.env
    }

    /// Resource limits.
    #[must_use]
    pub const fn limits(&self) -> &ProcessLimits {
        &self.limits
    }

    /// The redactor used for audit records and diagnostics.
    #[must_use]
    pub fn redactor(&self) -> &Arc<Redactor> {
        &self.redactor
    }

    /// The clock used for audit timestamps.
    #[must_use]
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    /// Whether [`Invocation::Shell`] is permitted by this policy.
    #[must_use]
    pub const fn allow_shell(&self) -> bool {
        self.allow_shell
    }

    /// Validate an invocation: non-empty, no NUL bytes, shell permitted.
    ///
    /// # Errors
    /// [`ExecutionError::CommandRejected`].
    pub fn check_invocation(&self, invocation: &Invocation) -> Result<()> {
        match invocation {
            Invocation::Argv { argv } => {
                let Some(program) = argv.first() else {
                    return Err(ExecutionError::CommandRejected("empty argv".to_owned()));
                };
                if program.trim().is_empty() {
                    return Err(ExecutionError::CommandRejected(
                        "program name is blank".to_owned(),
                    ));
                }
                if argv.iter().any(|a| a.contains('\0')) {
                    return Err(ExecutionError::CommandRejected(
                        "argument contains a NUL byte".to_owned(),
                    ));
                }
            }
            Invocation::Shell { script } => {
                if !self.allow_shell {
                    return Err(ExecutionError::CommandRejected(
                        "shell execution is disabled by policy".to_owned(),
                    ));
                }
                if script.trim().is_empty() || script.contains('\0') {
                    return Err(ExecutionError::CommandRejected(
                        "shell script is empty or contains a NUL byte".to_owned(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Effective timeout for a request (default, then clamped to the maximum).
    #[must_use]
    pub fn effective_timeout(&self, requested: Option<Duration>) -> Duration {
        requested
            .unwrap_or(self.limits.default_timeout)
            .min(self.limits.max_timeout)
    }

    /// Effective per-stream output cap.
    #[must_use]
    pub fn effective_output_limit(&self, requested: Option<usize>) -> usize {
        requested
            .unwrap_or(self.limits.default_output_bytes)
            .min(self.limits.max_output_bytes)
    }

    /// Build the child environment for `requested`.
    #[must_use]
    pub fn build_env(&self, requested: &BTreeMap<String, String>) -> BuiltEnv {
        match &self.host_env {
            HostEnv::Process => {
                let host: BTreeMap<String, String> = std::env::vars_os()
                    .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                    .collect();
                self.env.build(&host, requested, &self.redactor)
            }
            HostEnv::Fixed(host) => self.env.build(host, requested, &self.redactor),
        }
    }

    /// Redact free text with the policy's redactor.
    #[must_use]
    pub fn redact(&self, text: &str) -> String {
        self.redactor.redact_str(text).into_owned()
    }

    /// Emit an audit record, redacting every free-text field.
    pub fn emit(&self, executor_id: &ExecutorId, actor: &Actor, draft: AuditDraft) {
        let outcome = match draft.outcome {
            AuditOutcome::Failure { reason } => AuditOutcome::Failure {
                reason: self.redact(&reason),
            },
            AuditOutcome::Denied { reason } => AuditOutcome::Denied {
                reason: self.redact(&reason),
            },
            other => other,
        };
        self.audit.record(AuditRecord {
            at: self.clock.now(),
            executor_id: *executor_id,
            actor: actor.clone(),
            action: draft.action,
            target: self.redact(&draft.target),
            cwd: draft.cwd.map(|c| self.redact(&c)),
            env_names: draft.env_names,
            env_stripped: draft.env_stripped,
            outcome,
            detail: draft.detail.map(|d| self.redact(&d)),
            duration: draft.duration,
        });
    }

    /// Emit a `Denied`/`Failure` audit record for a failed operation and hand
    /// the error back. Convenience for `?`-style code paths.
    pub fn audit_error(
        &self,
        executor_id: &ExecutorId,
        actor: &Actor,
        action: AuditAction,
        target: &str,
        error: ExecutionError,
    ) -> ExecutionError {
        let outcome = if error.is_denied() {
            AuditOutcome::Denied {
                reason: error.to_string(),
            }
        } else if matches!(error, ExecutionError::Cancelled) {
            AuditOutcome::Cancelled
        } else {
            AuditOutcome::Failure {
                reason: error.to_string(),
            }
        };
        self.emit(
            executor_id,
            actor,
            AuditDraft::new(action, target.to_owned(), outcome),
        );
        error
    }
}

/// Builder for [`ExecutionPolicy`].
#[derive(Debug)]
pub struct ExecutionPolicyBuilder {
    roots: Vec<PathBuf>,
    sensitive: SensitivePaths,
    env: EnvPolicy,
    limits: ProcessLimits,
    allow_shell: bool,
    host_env: HostEnv,
    audit: Arc<dyn AuditSink>,
    redactor: Option<Arc<Redactor>>,
    clock: Arc<dyn Clock>,
}

impl ExecutionPolicyBuilder {
    /// Replace the sensitive-path policy.
    #[must_use]
    pub fn sensitive_paths(mut self, sensitive: SensitivePaths) -> Self {
        self.sensitive = sensitive;
        self
    }

    /// Replace the environment policy.
    #[must_use]
    pub fn env_policy(mut self, env: EnvPolicy) -> Self {
        self.env = env;
        self
    }

    /// Replace the limits.
    #[must_use]
    pub const fn limits(mut self, limits: ProcessLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Set the polite-termination grace period.
    #[must_use]
    pub const fn kill_grace(mut self, grace: Duration) -> Self {
        self.limits.kill_grace = grace;
        self
    }

    /// Permit or forbid [`Invocation::Shell`].
    #[must_use]
    pub const fn allow_shell(mut self, allow: bool) -> Self {
        self.allow_shell = allow;
        self
    }

    /// Use a fixed host environment instead of the process environment.
    #[must_use]
    pub fn host_env(mut self, host_env: HostEnv) -> Self {
        self.host_env = host_env;
        self
    }

    /// Where audit records go.
    #[must_use]
    pub fn audit_sink(mut self, sink: Arc<dyn AuditSink>) -> Self {
        self.audit = sink;
        self
    }

    /// Use a shared redactor (so granted secrets registered here are scrubbed
    /// everywhere the same redactor is used).
    #[must_use]
    pub fn redactor(mut self, redactor: Arc<Redactor>) -> Self {
        self.redactor = Some(redactor);
        self
    }

    /// Inject a clock.
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Build the policy.
    ///
    /// # Errors
    /// `InvalidInput` for bad roots or when the default redactor cannot be
    /// built.
    pub fn build(self) -> Result<ExecutionPolicy> {
        let guard = PathGuard::new(self.roots, self.sensitive)?;
        let redactor = match self.redactor {
            Some(r) => r,
            None => Arc::new(
                Redactor::new()
                    .map_err(|e| ExecutionError::InvalidInput(format!("redactor: {e}")))?,
            ),
        };
        Ok(ExecutionPolicy {
            guard,
            env: self.env,
            limits: self.limits,
            allow_shell: self.allow_shell,
            host_env: self.host_env,
            audit: self.audit,
            redactor,
            clock: self.clock,
        })
    }
}
