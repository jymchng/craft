//! [`ExecutorGitRunner`]: run `git` through the workspace's [`Executor`].
//!
//! `craft-git` spawns its processes through a [`GitCommandRunner`]. This
//! implementation routes every invocation through
//! [`CommandExecutor::execute_command`](craft_execution::CommandExecutor), so
//! git runs wherever the executor runs commands (and under the executor's
//! working-directory, timeout, output and environment policy) instead of
//! being spawned by the tool layer.
//!
//! The git hardening environment (`GIT_TERMINAL_PROMPT=0`, no pager/editor,
//! restricted protocols, ...) is computed with [`craft_git::sanitized_env`]
//! from an **empty** parent environment and passed as explicit variables; the
//! executor's own environment policy decides what else the process sees.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use craft_execution::policy::Actor;
use craft_execution::{CommandSpec, ExecContext, ExecutionError, Executor, Termination};
use craft_git::{
    GitCommandRunner, GitError, GitInvocation, GitOutput, RunnerConfig, sanitized_env,
};

/// A [`GitCommandRunner`] backed by an [`Executor`].
#[derive(Debug, Clone)]
pub struct ExecutorGitRunner {
    executor: Arc<dyn Executor>,
    config: RunnerConfig,
    actor: Actor,
}

impl ExecutorGitRunner {
    /// A runner over `executor` with default git environment hardening.
    #[must_use]
    pub fn new(executor: Arc<dyn Executor>) -> Self {
        Self {
            executor,
            config: RunnerConfig::default(),
            actor: Actor::labelled("git"),
        }
    }

    /// Replace the git environment configuration.
    #[must_use]
    pub fn with_config(mut self, config: RunnerConfig) -> Self {
        self.config = config;
        self
    }

    /// Attribute the commands (audit records).
    #[must_use]
    pub fn with_actor(mut self, actor: Actor) -> Self {
        self.actor = actor;
        self
    }
}

fn map_error(e: &ExecutionError) -> GitError {
    match e {
        ExecutionError::Unsupported { .. } => {
            GitError::Unsupported("the executor cannot run commands".to_owned())
        }
        ExecutionError::PathDenied { path, .. } => GitError::PathEscape { path: path.into() },
        ExecutionError::Cancelled => GitError::Cancelled,
        other => GitError::CommandFailed {
            command: "git".to_owned(),
            code: None,
            stderr: other.to_string(),
        },
    }
}

#[async_trait]
impl GitCommandRunner for ExecutorGitRunner {
    async fn run(&self, invocation: GitInvocation) -> Result<GitOutput, GitError> {
        let commands = self
            .executor
            .commands()
            .ok_or_else(|| GitError::Unsupported("the executor cannot run commands".to_owned()))?;
        let env: BTreeMap<String, String> =
            sanitized_env(std::iter::empty(), &self.config, &invocation.env)?
                .into_iter()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .collect();
        let mut argv = Vec::with_capacity(invocation.args.len() + 1);
        argv.push(self.config.git_program.to_string_lossy().into_owned());
        argv.extend(invocation.args.iter().cloned());
        let mut spec = CommandSpec::argv(argv)
            .cwd(invocation.cwd.clone())
            .timeout(invocation.timeout)
            .max_output_bytes(invocation.max_output);
        spec.env = env;
        spec.stdin = invocation.stdin.clone();
        let ctx = ExecContext::new()
            .with_cancel(invocation.cancel.clone())
            .with_actor(self.actor.clone());
        let out = commands
            .execute_command(spec, &ctx)
            .await
            .map_err(|e| map_error(&e))?;
        match out.termination {
            Termination::TimedOut => Err(GitError::Timeout(invocation.timeout)),
            Termination::Cancelled => Err(GitError::Cancelled),
            Termination::Exited => Ok(GitOutput {
                code: out.exit_code,
                stdout: out.stdout.into_bytes(),
                stderr: out.stderr.into_bytes(),
                stdout_truncated: out.stdout_truncated,
                stderr_truncated: out.stderr_truncated,
                duration: out.duration,
            }),
        }
    }
}
