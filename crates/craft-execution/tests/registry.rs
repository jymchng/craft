//! AC-016: a compatible executor registered later works with tools unchanged.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use craft_domain::ids::ExecutorId;
use craft_execution::{
    Capability, CommandExecutor, CommandOutput, CommandSpec, DirListing, ExecContext,
    ExecutionError, Executor, ExecutorCapabilities, ExecutorExt, ExecutorKind, ExecutorRegistry,
    FileKind, FileStat, FileSystem, ListOptions, Result, Termination, WriteOptions, WriteOutcome,
};

/// An in-memory executor, as an extension crate might provide.
#[derive(Debug)]
struct MemoryExecutor {
    id: ExecutorId,
    files: Mutex<BTreeMap<String, Vec<u8>>>,
}

impl MemoryExecutor {
    fn new() -> Self {
        Self {
            id: ExecutorId::new(),
            files: Mutex::new(BTreeMap::new()),
        }
    }
}

impl Executor for MemoryExecutor {
    fn id(&self) -> &ExecutorId {
        &self.id
    }
    fn kind(&self) -> ExecutorKind {
        ExecutorKind::Custom
    }
    fn capabilities(&self) -> ExecutorCapabilities {
        ExecutorCapabilities {
            commands: true,
            files: true,
            ..ExecutorCapabilities::default()
        }
    }
    fn commands(&self) -> Option<&dyn CommandExecutor> {
        Some(self)
    }
    fn files(&self) -> Option<&dyn FileSystem> {
        Some(self)
    }
}

#[async_trait]
impl CommandExecutor for MemoryExecutor {
    async fn execute_command(
        &self,
        spec: CommandSpec,
        _ctx: &ExecContext,
    ) -> Result<CommandOutput> {
        // "echo" only: enough to prove the abstraction is sufficient.
        let craft_execution::Invocation::Argv { argv } = &spec.invocation else {
            return Err(ExecutionError::CommandRejected("argv only".into()));
        };
        Ok(CommandOutput {
            termination: Termination::Exited,
            exit_code: Some(0),
            signal: None,
            stdout: format!("{}\n", argv[1..].join(" ")),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            stdout_total_bytes: 0,
            stderr_total_bytes: 0,
            duration: Duration::ZERO,
        })
    }
}

#[async_trait]
impl FileSystem for MemoryExecutor {
    async fn read_file(
        &self,
        path: &Path,
        _max: Option<u64>,
        _ctx: &ExecContext,
    ) -> Result<Vec<u8>> {
        self.files
            .lock()
            .unwrap()
            .get(&path.display().to_string())
            .cloned()
            .ok_or_else(|| ExecutionError::NotFound {
                path: path.display().to_string(),
            })
    }
    async fn write_file(
        &self,
        path: &Path,
        contents: &[u8],
        _options: WriteOptions,
        _ctx: &ExecContext,
    ) -> Result<WriteOutcome> {
        let created = self
            .files
            .lock()
            .unwrap()
            .insert(path.display().to_string(), contents.to_vec())
            .is_none();
        Ok(WriteOutcome {
            bytes_written: contents.len() as u64,
            created,
            path: path.to_path_buf(),
        })
    }
    async fn list_files(&self, _p: &Path, _o: ListOptions, _c: &ExecContext) -> Result<DirListing> {
        Err(ExecutionError::unsupported(Capability::Files))
    }
    async fn stat(&self, path: &Path, _ctx: &ExecContext) -> Result<FileStat> {
        let files = self.files.lock().unwrap();
        let data =
            files
                .get(&path.display().to_string())
                .ok_or_else(|| ExecutionError::NotFound {
                    path: path.display().to_string(),
                })?;
        Ok(FileStat {
            kind: FileKind::File,
            size: data.len() as u64,
            modified: None,
            readonly: false,
        })
    }
    async fn remove(&self, path: &Path, _r: bool, _ctx: &ExecContext) -> Result<()> {
        self.files
            .lock()
            .unwrap()
            .remove(&path.display().to_string());
        Ok(())
    }
    async fn create_dir(&self, _p: &Path, _r: bool, _c: &ExecContext) -> Result<()> {
        Ok(())
    }
}

/// A "tool": written once against the abstraction, never against a backend.
async fn greet_tool(executor: &dyn Executor) -> Result<String> {
    let ctx = ExecContext::new();
    let files = executor.require_files()?;
    files
        .write_file(
            Path::new("greeting.txt"),
            b"hello",
            WriteOptions::default(),
            &ctx,
        )
        .await?;
    let content = files
        .read_file(Path::new("greeting.txt"), None, &ctx)
        .await?;
    let out = executor
        .require_commands()?
        .execute_command(
            CommandSpec::argv(["echo", &String::from_utf8_lossy(&content)]),
            &ctx,
        )
        .await?;
    Ok(out.stdout.trim().to_owned())
}

#[tokio::test]
async fn tool_runs_unchanged_on_local_and_later_registered_executors() {
    let registry = ExecutorRegistry::new();
    let local = common::fixture();
    let local_id = registry.register_default(local.executor.clone()).unwrap();

    // The tool works against the default executor...
    let default = registry.default_executor().unwrap();
    assert_eq!(greet_tool(&*default).await.unwrap(), "hello");

    // ...and against an executor registered later, without any change.
    let memory_id = registry.register(Arc::new(MemoryExecutor::new())).unwrap();
    let memory = registry.get(&memory_id).unwrap();
    assert_eq!(greet_tool(&*memory).await.unwrap(), "hello");

    let summaries = registry.list();
    assert_eq!(summaries.len(), 2);
    assert!(summaries[0].is_default && summaries[0].id == local_id);
    assert_eq!(summaries[1].kind, ExecutorKind::Custom);
}

#[tokio::test]
async fn missing_capabilities_return_unsupported_never_pretend() {
    let memory = MemoryExecutor::new();
    for (result, cap) in [
        (memory.require_processes().err(), Capability::Processes),
        (memory.require_workspaces().err(), Capability::Workspaces),
        (memory.require_snapshots().err(), Capability::Snapshots),
    ] {
        match result {
            Some(ExecutionError::Unsupported { capability }) => assert_eq!(capability, cap),
            other => panic!("expected Unsupported({cap}), got {other:?}"),
        }
    }
    assert!(!memory.capabilities().sandboxed);
    assert!(!memory.capabilities().supports(Capability::Pty));
}

#[test]
fn registry_rules() {
    let registry = ExecutorRegistry::new();
    assert!(registry.default_executor().is_err(), "no implicit default");
    let a = Arc::new(MemoryExecutor::new());
    let id = registry.register(a.clone()).unwrap();
    assert!(
        registry.default_executor().is_err(),
        "register does not choose a default"
    );
    assert!(matches!(
        registry.register(a),
        Err(ExecutionError::AlreadyExists { .. })
    ));
    registry.set_default(&id).unwrap();
    assert_eq!(*registry.default_executor().unwrap().id(), id);
    assert!(registry.set_default(&ExecutorId::new()).is_err());
    registry.unregister(&id).unwrap();
    assert!(registry.default_executor().is_err());
    assert!(registry.get(&id).is_err());
    assert!(registry.unregister(&id).is_err());
}

#[test]
fn inconsistent_executors_are_rejected_at_registration() {
    #[derive(Debug)]
    struct Liar(ExecutorId);
    impl Executor for Liar {
        fn id(&self) -> &ExecutorId {
            &self.0
        }
        fn kind(&self) -> ExecutorKind {
            ExecutorKind::Custom
        }
        fn capabilities(&self) -> ExecutorCapabilities {
            ExecutorCapabilities {
                commands: true,
                ..ExecutorCapabilities::default()
            }
        }
    }
    let registry = ExecutorRegistry::new();
    let err = registry
        .register(Arc::new(Liar(ExecutorId::new())))
        .unwrap_err();
    assert!(matches!(err, ExecutionError::InvalidState(_)), "{err}");
}

#[tokio::test]
async fn shutdown_all_visits_every_executor() {
    let registry = ExecutorRegistry::new();
    registry.register(Arc::new(MemoryExecutor::new())).unwrap();
    registry
        .register(common::fixture().executor.clone())
        .unwrap();
    assert!(registry.shutdown_all().await.is_empty());
}
