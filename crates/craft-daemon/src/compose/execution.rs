//! The execution plane's local resources: the workspace executor, the
//! executor registry, the process manager and workspace provisioning.

use std::sync::Arc;

use craft_application::services::{Ports, WorkspaceOps};
use craft_config::{CraftConfig, CraftPaths};
use craft_domain::ids::ExecutorId;
use craft_execution::{
    ChannelProcessEventSink, Executor, ExecutorRegistry, ProcessEvent, ProcessManager,
};
use craft_git::{
    GitClient, GitOptions, RunnerConfig, UrlPolicy, WorkspaceManager, WorkspaceManagerConfig,
};
use craft_observability::Redactor;
use tokio::sync::mpsc;

use super::storage::create_private_dir;
use crate::adapters::{GitWorkspaceOps, ScratchStore, WorkspaceAdmission, WorkspaceExecutor};
use crate::error::DaemonError;

/// Bound of the process-event channel between the manager and the recorder.
const PROCESS_EVENT_CAPACITY: usize = 1024;

/// What the rest of the composition needs from the execution plane.
pub struct Execution {
    /// The one local executor (see [`WorkspaceExecutor`]).
    pub executor: Arc<WorkspaceExecutor>,
    /// Its id (workers advertise it; workspaces without a preference use it).
    pub executor_id: ExecutorId,
    /// Registry the tool runtime resolves executors from. More executors
    /// (container, remote) register here without touching any tool (AC-016).
    pub executors: Arc<ExecutorRegistry>,
    /// Managed background processes.
    pub process_manager: Arc<ProcessManager>,
    /// Lifecycle reports of managed processes, for the recorder.
    pub process_events: mpsc::Receiver<ProcessEvent>,
    /// Workspace provisioning for the application services.
    pub workspace_ops: Arc<dyn WorkspaceOps>,
    /// Admission of recorded workspaces to the executor.
    pub admission: WorkspaceAdmission,
    /// Session scratch directories (`None`: `[scratch] enabled = false`).
    pub scratch: Option<ScratchStore>,
}

impl std::fmt::Debug for Execution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Execution")
            .field("executor_id", &self.executor_id)
            .finish_non_exhaustive()
    }
}

/// Build the execution plane.
///
/// # Errors
///
/// When the managed workspace directories cannot be created or git / the
/// executor refuse their configuration.
pub async fn build(
    config: &CraftConfig,
    paths: &CraftPaths,
    ports: &Ports,
    redactor: &Arc<Redactor>,
) -> Result<Execution, DaemonError> {
    let managed_root = paths.data_dir().join("workspaces");
    create_private_dir(&managed_root).await?;

    let executor_id = ExecutorId::new();
    let executor = Arc::new(
        WorkspaceExecutor::new(
            executor_id,
            config.execution.clone(),
            Arc::clone(redactor),
            &managed_root,
        )
        .map_err(|e| DaemonError::compose("the local executor", e))?,
    );
    executor
        .check_consistency()
        .map_err(|e| DaemonError::compose("the local executor", e))?;
    let executors = Arc::new(ExecutorRegistry::new());
    executors
        .register_default(Arc::clone(&executor) as Arc<dyn Executor>)
        .map_err(|e| DaemonError::compose("the executor registry", e))?;

    let (sink, process_events) = ChannelProcessEventSink::new(PROCESS_EVENT_CAPACITY);
    let process_manager = Arc::new(
        ProcessManager::new(
            Arc::clone(&executor) as Arc<dyn Executor>,
            Arc::new(sink),
            crate::background::manager_config(config, paths, redactor),
        )
        .map_err(|e| DaemonError::compose("the process manager", e))?,
    );

    let manager = WorkspaceManager::new(
        GitClient::local(RunnerConfig::default(), GitOptions::default()),
        WorkspaceManagerConfig {
            clone_root: managed_root.join("clones"),
            worktrees_root: managed_root.join("worktrees"),
            url_policy: UrlPolicy::default(),
        },
    )
    .await
    .map_err(|e| DaemonError::compose("the workspace manager", e))?;
    let workspace_ops: Arc<dyn WorkspaceOps> =
        Arc::new(GitWorkspaceOps::new(manager, Arc::clone(&executor)));
    let admission = WorkspaceAdmission::new(Arc::clone(&ports.workspaces), Arc::clone(&executor));

    // Session scratch directories live under the state directory (ADR 0030).
    // The root is created here, so a broken state directory fails the start
    // and not the first turn; session directories are created lazily.
    let scratch = if config.scratch.enabled {
        let root = paths.scratch_root();
        create_scratch_root(&root).await?;
        Some(ScratchStore::new(
            craft_tools::ScratchDirs::new(root),
            Arc::clone(&executor),
        ))
    } else {
        None
    };

    Ok(Execution {
        executor,
        executor_id,
        executors,
        process_manager,
        process_events,
        workspace_ops,
        admission,
        scratch,
    })
}

/// Create the scratch root owner-only, and re-assert the mode of an existing
/// one: unlike a workspace directory, nobody but the daemon has a reason to
/// widen it.
async fn create_scratch_root(root: &std::path::Path) -> Result<(), DaemonError> {
    create_private_dir(root).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))
            .await
            .map_err(|e| {
                DaemonError::Storage(format!(
                    "cannot restrict the scratch directory `{}`: {e}",
                    root.display()
                ))
            })?;
    }
    Ok(())
}
