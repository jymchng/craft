//! [`WorkspaceExecutor`]: the daemon's local executor, confined to the
//! directories of **recorded workspaces**.
//!
//! `craft_execution::LocalExecutor` takes its allowed roots when it is built,
//! but workspaces come and go while the daemon runs. This adapter is one
//! registered [`Executor`] that keeps one `LocalExecutor` per workspace root
//! (each confined to that single root, each with its own process limits) and
//! routes every call to the executor whose root contains the path or working
//! directory. A path under no recorded workspace is denied before any I/O.
//!
//! Roots are added from the workspace records at startup and by
//! [`GitWorkspaceOps`](super::GitWorkspaceOps) when a workspace is provisioned;
//! there is no other way to widen what the daemon may touch.
//!
//! # Limits
//!
//! * This is not a sandbox (see `craft_execution::local`).
//! * Routing is by root, not by caller: the executor does not know which
//!   session issued a call. Confinement of a session to *its own* workspace is
//!   the tool layer's job (paths are normalised against the session's
//!   workspace root before they reach an executor).

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;
use craft_config::ExecutionConfig;
use craft_domain::ids::ExecutorId;
use craft_execution::{
    CommandExecutor, CommandOutput, CommandSpec, DirListing, ExecContext, ExecutionError, Executor,
    ExecutorCapabilities, ExecutorKind, FileStat, FileSystem, ListOptions, LocalExecutor,
    PathDenial, PidIdentity, ProcessBackend, ProcessHandle, ProcessLiveness, ProcessSpec,
    WriteOptions, WriteOutcome,
};
use craft_observability::Redactor;

type ExecResult<T> = Result<T, ExecutionError>;

#[derive(Debug, Clone)]
struct Route {
    /// The root as recorded (what callers build paths from).
    recorded: PathBuf,
    /// The root with symlinks resolved (what the path guard enforces).
    canonical: PathBuf,
    executor: Arc<LocalExecutor>,
}

/// One executor over a growing set of workspace roots. See the module docs.
#[derive(Debug)]
pub struct WorkspaceExecutor {
    id: ExecutorId,
    config: ExecutionConfig,
    redactor: Arc<Redactor>,
    /// Always present: the daemon-managed workspace directory.
    base: Route,
    routes: RwLock<Vec<Route>>,
}

impl WorkspaceExecutor {
    /// Build the executor. `managed_root` (the daemon's own workspace
    /// directory, e.g. `<data>/workspaces`) must exist; it is the one root
    /// that is always allowed.
    ///
    /// # Errors
    ///
    /// When `managed_root` is not an existing directory.
    pub fn new(
        id: ExecutorId,
        config: ExecutionConfig,
        redactor: Arc<Redactor>,
        managed_root: &Path,
    ) -> ExecResult<Self> {
        let base = build_route(id, &config, &redactor, managed_root)?;
        Ok(Self {
            id,
            config,
            redactor,
            base,
            routes: RwLock::new(Vec::new()),
        })
    }

    /// Allow `root` (an existing directory). Idempotent.
    ///
    /// # Errors
    ///
    /// When `root` is not an existing directory or the policy rejects it.
    pub fn add_root(&self, root: &Path) -> ExecResult<()> {
        if self.find(root).is_some_and(|r| r.recorded == root) {
            return Ok(());
        }
        let route = build_route(self.id, &self.config, &self.redactor, root)?;
        let mut routes = self.routes.write().unwrap_or_else(PoisonError::into_inner);
        if !routes
            .iter()
            .any(|r| r.recorded == route.recorded && r.canonical == route.canonical)
        {
            routes.push(route);
        }
        Ok(())
    }

    /// Stop allowing `root`. Calls already running keep their executor.
    pub fn remove_root(&self, root: &Path) {
        let canonical = std::fs::canonicalize(root).ok();
        self.routes
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|r| r.recorded != root && Some(&r.canonical) != canonical.as_ref());
    }

    /// The roots currently allowed (canonical form), the managed root first.
    #[must_use]
    pub fn roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![self.base.canonical.clone()];
        roots.extend(
            self.routes
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .map(|r| r.canonical.clone()),
        );
        roots
    }

    /// Whether the policy of the executor routed for `path` treats it as
    /// sensitive for reading (`.env`, private keys, `.git/config`, ...: the
    /// policy's `SensitivePaths`), so it must never be listed, shown or read.
    ///
    /// The check is lexical (nothing is touched on disk): `path` must be
    /// absolute and under a recorded root, either as recorded or in canonical
    /// form. A path under no recorded root, a relative path, or one with `.`
    /// / `..` components below its root counts as sensitive (denied).
    ///
    /// Used by callers that learn paths from somewhere other than the
    /// executor's own file system calls (for example `git ls-files`), which
    /// would otherwise bypass the executor's listing filter.
    #[must_use]
    pub fn is_sensitive(&self, path: &Path) -> bool {
        if !path.is_absolute() {
            return true;
        }
        let Some(route) = self.find(path) else {
            return true;
        };
        let relative = path
            .strip_prefix(&route.recorded)
            .or_else(|_| path.strip_prefix(&route.canonical));
        let Ok(relative) = relative else {
            return true;
        };
        if relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return true;
        }
        route
            .executor
            .policy()
            .guard()
            .is_sensitive(&route.canonical.join(relative), false)
    }

    /// The most specific route containing `path` (longest root wins).
    fn find(&self, path: &Path) -> Option<Route> {
        let routes = self.routes.read().unwrap_or_else(PoisonError::into_inner);
        routes
            .iter()
            .chain(std::iter::once(&self.base))
            .filter(|r| path.starts_with(&r.recorded) || path.starts_with(&r.canonical))
            .max_by_key(|r| r.canonical.components().count())
            .cloned()
    }

    fn route(&self, path: Option<&Path>) -> ExecResult<Arc<LocalExecutor>> {
        let Some(path) = path else {
            return Err(ExecutionError::PathDenied {
                path: String::new(),
                reason: PathDenial::Invalid,
            });
        };
        if !path.is_absolute() {
            return Err(ExecutionError::PathDenied {
                path: path.display().to_string(),
                reason: PathDenial::Invalid,
            });
        }
        self.find(path)
            .map(|r| r.executor)
            .ok_or_else(|| ExecutionError::PathDenied {
                path: path.display().to_string(),
                reason: PathDenial::OutsideRoots,
            })
    }
}

fn build_route(
    id: ExecutorId,
    config: &ExecutionConfig,
    redactor: &Arc<Redactor>,
    root: &Path,
) -> ExecResult<Route> {
    let canonical = std::fs::canonicalize(root).map_err(|_| ExecutionError::PathDenied {
        path: root.display().to_string(),
        reason: PathDenial::Invalid,
    })?;
    let policy = craft_execution::config::policy_builder(config, [canonical.clone()])
        .redactor(Arc::clone(redactor))
        .build()?;
    Ok(Route {
        recorded: root.to_path_buf(),
        canonical,
        executor: Arc::new(LocalExecutor::with_id(id, Arc::new(policy))),
    })
}

#[async_trait]
impl Executor for WorkspaceExecutor {
    fn id(&self) -> &ExecutorId {
        &self.id
    }

    fn kind(&self) -> ExecutorKind {
        ExecutorKind::Local
    }

    fn capabilities(&self) -> ExecutorCapabilities {
        ExecutorCapabilities {
            // Workspaces are provisioned by `GitWorkspaceOps`, snapshots by
            // `craft-git`; neither goes through this executor.
            workspaces: false,
            snapshots: false,
            ..self.base.executor.capabilities()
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
}

#[async_trait]
impl CommandExecutor for WorkspaceExecutor {
    async fn execute_command(
        &self,
        spec: CommandSpec,
        ctx: &ExecContext,
    ) -> ExecResult<CommandOutput> {
        let executor = self.route(spec.cwd.as_deref())?;
        executor.execute_command(spec, ctx).await
    }
}

#[async_trait]
impl FileSystem for WorkspaceExecutor {
    async fn read_file(
        &self,
        path: &Path,
        max_bytes: Option<u64>,
        ctx: &ExecContext,
    ) -> ExecResult<Vec<u8>> {
        self.route(Some(path))?
            .read_file(path, max_bytes, ctx)
            .await
    }

    async fn write_file(
        &self,
        path: &Path,
        contents: &[u8],
        options: WriteOptions,
        ctx: &ExecContext,
    ) -> ExecResult<WriteOutcome> {
        self.route(Some(path))?
            .write_file(path, contents, options, ctx)
            .await
    }

    async fn list_files(
        &self,
        path: &Path,
        options: ListOptions,
        ctx: &ExecContext,
    ) -> ExecResult<DirListing> {
        self.route(Some(path))?.list_files(path, options, ctx).await
    }

    async fn stat(&self, path: &Path, ctx: &ExecContext) -> ExecResult<FileStat> {
        self.route(Some(path))?.stat(path, ctx).await
    }

    async fn remove(&self, path: &Path, recursive: bool, ctx: &ExecContext) -> ExecResult<()> {
        self.route(Some(path))?.remove(path, recursive, ctx).await
    }

    async fn create_dir(&self, path: &Path, recursive: bool, ctx: &ExecContext) -> ExecResult<()> {
        self.route(Some(path))?
            .create_dir(path, recursive, ctx)
            .await
    }
}

#[async_trait]
impl ProcessBackend for WorkspaceExecutor {
    async fn start_process(
        &self,
        spec: ProcessSpec,
        ctx: &ExecContext,
    ) -> ExecResult<Box<dyn ProcessHandle>> {
        let executor = self.route(spec.cwd.as_deref())?;
        executor.start_process(spec, ctx).await
    }

    fn can_readopt(&self) -> bool {
        self.base.executor.can_readopt()
    }

    async fn inspect_pid(&self, identity: PidIdentity) -> ProcessLiveness {
        self.base.executor.inspect_pid(identity).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn executor(managed: &Path) -> WorkspaceExecutor {
        WorkspaceExecutor::new(
            ExecutorId::new(),
            ExecutionConfig::default(),
            Arc::new(Redactor::new().unwrap()),
            managed,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn files_are_reachable_only_under_recorded_roots() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let ws = dir.path().join("ws");
        let other = dir.path().join("other");
        for d in [&managed, &ws, &other] {
            std::fs::create_dir(d).unwrap();
        }
        std::fs::write(ws.join("a.txt"), b"in workspace").unwrap();
        std::fs::write(other.join("b.txt"), b"elsewhere").unwrap();

        let exec = executor(&managed);
        exec.check_consistency().unwrap();
        let ctx = ExecContext::new();

        // Not recorded yet: denied before any I/O.
        assert!(matches!(
            exec.read_file(&ws.join("a.txt"), None, &ctx).await,
            Err(ExecutionError::PathDenied {
                reason: PathDenial::OutsideRoots,
                ..
            })
        ));

        exec.add_root(&ws).unwrap();
        exec.add_root(&ws).unwrap();
        assert_eq!(exec.roots().len(), 2);
        assert_eq!(
            exec.read_file(&ws.join("a.txt"), None, &ctx).await.unwrap(),
            b"in workspace"
        );
        assert!(matches!(
            exec.read_file(&other.join("b.txt"), None, &ctx).await,
            Err(ExecutionError::PathDenied { .. })
        ));
        // A traversal out of the root is caught by the inner path guard.
        assert!(
            exec.read_file(&ws.join("../other/b.txt"), None, &ctx)
                .await
                .is_err()
        );
        assert!(matches!(
            exec.read_file(Path::new("relative.txt"), None, &ctx).await,
            Err(ExecutionError::PathDenied {
                reason: PathDenial::Invalid,
                ..
            })
        ));

        exec.remove_root(&ws);
        assert!(exec.read_file(&ws.join("a.txt"), None, &ctx).await.is_err());
    }

    #[tokio::test]
    async fn commands_need_a_working_directory_inside_a_root() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let ws = dir.path().join("ws");
        std::fs::create_dir(&managed).unwrap();
        std::fs::create_dir(&ws).unwrap();
        let exec = executor(&managed);
        exec.add_root(&ws).unwrap();
        let ctx = ExecContext::new();

        let mut spec = CommandSpec::argv(["sh", "-c", "pwd"]);
        spec.cwd = Some(ws.clone());
        let out = exec.execute_command(spec, &ctx).await.unwrap();
        let printed = out.stdout.trim().to_owned();
        assert_eq!(
            std::fs::canonicalize(printed).unwrap(),
            std::fs::canonicalize(&ws).unwrap()
        );

        let mut outside = CommandSpec::argv(["sh", "-c", "pwd"]);
        outside.cwd = Some(dir.path().to_path_buf());
        assert!(exec.execute_command(outside, &ctx).await.is_err());
        let no_cwd = CommandSpec::argv(["sh", "-c", "pwd"]);
        assert!(exec.execute_command(no_cwd, &ctx).await.is_err());
    }

    #[test]
    fn a_missing_root_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        std::fs::create_dir(&managed).unwrap();
        let exec = executor(&managed);
        assert!(exec.add_root(&dir.path().join("nope")).is_err());
    }

    #[test]
    fn sensitivity_follows_the_routed_policy_and_denies_unrouted_paths() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let ws = dir.path().join("ws");
        std::fs::create_dir(&managed).unwrap();
        std::fs::create_dir(&ws).unwrap();
        let exec = executor(&managed);
        exec.add_root(&ws).unwrap();
        let canonical = std::fs::canonicalize(&ws).unwrap();

        assert!(!exec.is_sensitive(&ws.join("src/main.rs")));
        assert!(!exec.is_sensitive(&canonical.join("src/main.rs")));
        assert!(!exec.is_sensitive(&ws.join(".env.example")));
        assert!(exec.is_sensitive(&ws.join(".env")));
        assert!(exec.is_sensitive(&canonical.join("config/.env.local")));
        assert!(exec.is_sensitive(&ws.join(".git/config")));
        assert!(exec.is_sensitive(&ws.join("keys/id_ed25519")));
        // Unrouted, relative or non-normal paths are denied.
        assert!(exec.is_sensitive(&dir.path().join("elsewhere/a.txt")));
        assert!(exec.is_sensitive(Path::new("src/main.rs")));
        assert!(exec.is_sensitive(&ws.join("../elsewhere/a.txt")));
    }
}
