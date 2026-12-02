//! Built-in tools.
//!
//! | Tool | Category | Permission | Side effect | Replay |
//! |---|---|---|---|---|
//! | `fs_read`, `fs_list`, `fs_glob`, `fs_grep` | filesystem / search | `FilesystemRead` | `PureReadOnly` | recorded result |
//! | `fs_write` | filesystem | `FilesystemWrite` | `SideEffecting` | with approval |
//! | `fs_edit` | filesystem | `FilesystemWrite` | `SideEffecting` | never |
//! | `shell_run` | shell | `ShellExecution` | `Unknown` | recorded result |
//! | `shell_bg_start` | shell | `ShellExecution` | `SideEffecting` | never |
//! | `shell_bg_logs` | shell | `ProcessManagement` | `Recordable` | recorded result |
//! | `shell_bg_stop` | shell | `ProcessManagement` | `SideEffecting` | never |
//! | `monitor` | shell | `ShellExecution` | `SideEffecting` | never |
//! | `process_output` | shell | `ProcessManagement` | `Recordable` | recorded result |
//! | `process_stop` | shell | `ProcessManagement` | `SideEffecting` | never |
//! | `git_status`, `git_diff`, `git_log` | git | `FilesystemRead` | `PureReadOnly` | recorded result |
//! | `git_commit` | git | `GitMutation` | `SideEffecting` | never |
//! | `http_fetch` | http | `NetworkAccess` | `Recordable` | recorded result |
//!
//! None of them uses `std::fs` or `std::process`: files and processes go
//! through the workspace's [`Executor`](craft_execution::Executor), git through
//! [`ExecutorGitRunner`], HTTP through `reqwest` behind the SSRF policy in
//! [`http`].

mod background;
mod background_work;
mod fs;
mod git;
mod git_runner;
pub mod http;
mod search;
mod shell;
mod support;

use std::sync::Arc;

pub use background::{ShellBgLogs, ShellBgStart, ShellBgStop};
pub use background_work::{MonitorTool, ProcessOutputTool, ProcessStopTool};
pub use fs::{FsEdit, FsList, FsRead, FsWrite};
pub use git::{GitCommit, GitDiff, GitLog, GitStatus, GitToolConfig};
pub use git_runner::ExecutorGitRunner;
pub use http::{HostResolver, HttpFetch, HttpFetchConfig, SystemResolver, blocked_reason};
pub use search::{FsGlob, FsGrep};
pub use shell::{ShellPolicy, ShellRun};

use crate::error::RegistryError;
use crate::registry::ToolRegistry;
use crate::tool::Tool;

/// Which built-in tools to register and how they behave.
#[derive(Debug, Clone)]
pub struct BuiltinConfig {
    /// Shell tools policy.
    pub shell: ShellPolicy,
    /// Git tools configuration.
    pub git: GitToolConfig,
    /// `http_fetch` configuration; `None` leaves the tool out.
    pub http: Option<HttpFetchConfig>,
}

impl Default for BuiltinConfig {
    fn default() -> Self {
        Self {
            shell: ShellPolicy::default(),
            git: GitToolConfig::default(),
            http: Some(HttpFetchConfig::default()),
        }
    }
}

/// The built-in tools for `cfg`.
///
/// # Errors
///
/// A built-in id failed validation (cannot happen for the shipped ids).
pub fn builtin_tools(cfg: &BuiltinConfig) -> Result<Vec<Arc<dyn Tool>>, RegistryError> {
    let invalid = |e: craft_domain::errors::ValidationError| RegistryError::InvalidTool {
        tool: "builtin".to_owned(),
        reason: e.to_string(),
    };
    let mut tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(FsRead::new().map_err(invalid)?),
        Arc::new(FsWrite::new().map_err(invalid)?),
        Arc::new(FsEdit::new().map_err(invalid)?),
        Arc::new(FsList::new().map_err(invalid)?),
        Arc::new(FsGlob::new().map_err(invalid)?),
        Arc::new(FsGrep::new().map_err(invalid)?),
        Arc::new(ShellRun::new(cfg.shell).map_err(invalid)?),
        Arc::new(ShellBgStart::new(cfg.shell).map_err(invalid)?),
        Arc::new(ShellBgLogs::new().map_err(invalid)?),
        Arc::new(ShellBgStop::new().map_err(invalid)?),
        Arc::new(MonitorTool::new(cfg.shell).map_err(invalid)?),
        Arc::new(ProcessOutputTool::new().map_err(invalid)?),
        Arc::new(ProcessStopTool::new().map_err(invalid)?),
        Arc::new(GitStatus::new(cfg.git.clone()).map_err(invalid)?),
        Arc::new(GitDiff::new(cfg.git.clone()).map_err(invalid)?),
        Arc::new(GitLog::new(cfg.git.clone()).map_err(invalid)?),
        Arc::new(GitCommit::new(cfg.git.clone()).map_err(invalid)?),
    ];
    if let Some(http) = &cfg.http {
        tools.push(Arc::new(HttpFetch::new(http.clone()).map_err(invalid)?));
    }
    Ok(tools)
}

/// Register the built-in tools in `registry`.
///
/// # Errors
///
/// A tool is already registered under one of the names, or metadata is
/// invalid.
pub fn register_builtins(
    registry: &ToolRegistry,
    cfg: &BuiltinConfig,
) -> Result<(), RegistryError> {
    for tool in builtin_tools(cfg)? {
        registry.register(tool)?;
    }
    Ok(())
}
