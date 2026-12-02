//! Glue from [`craft_config`] types to execution types.
//!
//! The configuration crate is not modified; this module only reads its types.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use craft_config::{ExecutionConfig, ShutdownConfig};

use crate::error::{ExecutionError, Result};
use crate::executor::{Executor, ExecutorKind};
use crate::local::LocalExecutor;
use crate::policy::{EnvPolicy, ExecutionPolicy, ExecutionPolicyBuilder, ProcessLimits};
use crate::process::OnShutdown;

/// Start a policy builder from `[execution]` configuration.
///
/// * `command_timeout_seconds` becomes the default command timeout (and the
///   maximum is raised to at least that value);
/// * `env_passthrough` names are inherited from the host and exempt from
///   secret-name stripping (an explicit grant);
/// * everything else keeps the safe defaults.
#[must_use]
pub fn policy_builder(
    config: &ExecutionConfig,
    roots: impl IntoIterator<Item = PathBuf>,
) -> ExecutionPolicyBuilder {
    let defaults = ProcessLimits::default();
    let default_timeout = Duration::from_secs(config.command_timeout_seconds.max(1));
    let limits = ProcessLimits {
        default_timeout,
        max_timeout: defaults.max_timeout.max(default_timeout),
        ..defaults
    };
    ExecutionPolicy::builder(roots)
        .limits(limits)
        .env_policy(EnvPolicy::default().grant(config.env_passthrough.iter().cloned()))
}

/// The configured default executor family.
#[must_use]
pub fn default_executor_kind(config: &ExecutionConfig) -> ExecutorKind {
    config.default_executor.into()
}

/// Build the configured default executor.
///
/// Only the local executor can be built from `[execution]` alone; container
/// and remote executors need their own settings (image, host, ...) and are
/// constructed directly.
///
/// # Errors
/// `InvalidInput` when the configured default is not `local`, or the policy
/// cannot be built.
pub fn build_default_executor(
    config: &ExecutionConfig,
    roots: impl IntoIterator<Item = PathBuf>,
) -> Result<Arc<dyn Executor>> {
    match default_executor_kind(config) {
        ExecutorKind::Local => {
            let policy = Arc::new(policy_builder(config, roots).build()?);
            Ok(Arc::new(LocalExecutor::new(policy)))
        }
        other => Err(ExecutionError::InvalidInput(format!(
            "default executor `{other:?}` needs its own settings and cannot be built from [execution] alone"
        ))),
    }
}

/// Shutdown behaviour from `[shutdown]`: the process manager deadline and the
/// default policy for processes still running.
#[must_use]
pub fn shutdown_settings(config: &ShutdownConfig) -> (Duration, OnShutdown) {
    (
        Duration::from_secs(config.deadline_seconds),
        config.process_policy.into(),
    )
}
