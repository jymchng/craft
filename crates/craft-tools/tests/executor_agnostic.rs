//! AC-016: a custom `Executor` registered later works with the tools
//! unchanged, and every file, command and git call goes through it.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use craft_application::ports::{ToolExecutionRepo, ToolHost, ToolHostError, ToolOutcomeStatus};
use craft_domain::ids::{ExecutorId, ToolExecutionId};
use craft_execution::{
    CommandExecutor, CommandOutput, CommandSpec, DirListing, ExecContext, Executor,
    ExecutorCapabilities, ExecutorKind, FileStat, FileSystem, ListOptions, LocalExecutor,
    WriteOptions, WriteOutcome,
};
use serde_json::json;

use common::{Harness, HarnessOptions, completed, tools_harness};

/// A custom backend: delegates to a local executor but counts every call.
#[derive(Debug)]
struct CountingExecutor {
    id: ExecutorId,
    inner: LocalExecutor,
    commands: AtomicUsize,
    files: AtomicUsize,
}

#[async_trait]
impl Executor for CountingExecutor {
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
impl CommandExecutor for CountingExecutor {
    async fn execute_command(
        &self,
        spec: CommandSpec,
        ctx: &ExecContext,
    ) -> craft_execution::Result<CommandOutput> {
        self.commands.fetch_add(1, Ordering::SeqCst);
        self.inner
            .commands()
            .unwrap()
            .execute_command(spec, ctx)
            .await
    }
}

#[async_trait]
impl FileSystem for CountingExecutor {
    async fn read_file(
        &self,
        path: &Path,
        max_bytes: Option<u64>,
        ctx: &ExecContext,
    ) -> craft_execution::Result<Vec<u8>> {
        self.files.fetch_add(1, Ordering::SeqCst);
        self.inner
            .files()
            .unwrap()
            .read_file(path, max_bytes, ctx)
            .await
    }
    async fn write_file(
        &self,
        path: &Path,
        contents: &[u8],
        options: WriteOptions,
        ctx: &ExecContext,
    ) -> craft_execution::Result<WriteOutcome> {
        self.files.fetch_add(1, Ordering::SeqCst);
        self.inner
            .files()
            .unwrap()
            .write_file(path, contents, options, ctx)
            .await
    }
    async fn list_files(
        &self,
        path: &Path,
        options: ListOptions,
        ctx: &ExecContext,
    ) -> craft_execution::Result<DirListing> {
        self.files.fetch_add(1, Ordering::SeqCst);
        self.inner
            .files()
            .unwrap()
            .list_files(path, options, ctx)
            .await
    }
    async fn stat(&self, path: &Path, ctx: &ExecContext) -> craft_execution::Result<FileStat> {
        self.files.fetch_add(1, Ordering::SeqCst);
        self.inner.files().unwrap().stat(path, ctx).await
    }
    async fn remove(
        &self,
        path: &Path,
        recursive: bool,
        ctx: &ExecContext,
    ) -> craft_execution::Result<()> {
        self.inner
            .files()
            .unwrap()
            .remove(path, recursive, ctx)
            .await
    }
    async fn create_dir(
        &self,
        path: &Path,
        recursive: bool,
        ctx: &ExecContext,
    ) -> craft_execution::Result<()> {
        self.inner
            .files()
            .unwrap()
            .create_dir(path, recursive, ctx)
            .await
    }
}

fn custom_executor(h: &Harness) -> Arc<CountingExecutor> {
    let policy = Arc::new(
        craft_execution::ExecutionPolicy::builder([h.root()])
            .build()
            .unwrap(),
    );
    Arc::new(CountingExecutor {
        id: ExecutorId::new(),
        inner: LocalExecutor::new(policy),
        commands: AtomicUsize::new(0),
        files: AtomicUsize::new(0),
    })
}

#[tokio::test]
async fn a_custom_executor_registered_later_works_with_the_tools_unchanged() {
    let h = Harness::with(HarnessOptions {
        rules: craft_domain::entities::PermissionCategory::ALL
            .iter()
            .map(|c| common::rule(craft_domain::entities::PolicyEffect::Allow, *c))
            .collect(),
        register_executor: false,
        ..HarnessOptions::default()
    });
    craft_tools::register_builtins(&h.registry, &craft_tools::BuiltinConfig::default()).unwrap();

    // Before any executor exists the host reports a configuration error and
    // persists nothing: the call is retryable.
    let err = h
        .runtime
        .begin(
            h.call("fs_write", json!({"path": "a.txt", "content": "x"})),
            h.ctx(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ToolHostError::Configuration(_)), "{err:?}");
    assert!(h.store.all_events(&h.session_id).is_empty());

    // Register the custom executor afterwards: no tool changes needed.
    let exec = custom_executor(&h);
    let id = h.executors.register_default(exec.clone()).unwrap();
    assert_eq!(&id, exec.id());

    let tool_id = ToolExecutionId::new();
    let w = completed(
        h.runtime
            .begin(
                h.call_with_id(
                    "fs_write",
                    json!({"path": "a.txt", "content": "hello\n"}),
                    tool_id,
                ),
                h.ctx(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(w.status, ToolOutcomeStatus::Succeeded, "{}", w.model_text);
    assert_eq!(
        h.store
            .get(&tool_id)
            .await
            .unwrap()
            .execution_backend
            .as_deref(),
        Some("custom")
    );
    let r = completed(h.begin("fs_read", json!({"path": "a.txt"})).await);
    assert_eq!(r.model_text, "hello\n");
    let s = completed(
        h.begin("shell_run", json!({"argv": ["cat", "a.txt"]}))
            .await,
    );
    assert!(s.model_text.contains("hello"), "{}", s.model_text);
    let l = completed(h.begin("fs_list", json!({})).await);
    assert!(l.model_text.contains("a.txt"));
    let g = completed(h.begin("fs_grep", json!({"pattern": "hello"})).await);
    assert!(g.model_text.contains("a.txt:1"));

    assert!(
        exec.files.load(Ordering::SeqCst) >= 4,
        "files went through the executor"
    );
    assert!(
        exec.commands.load(Ordering::SeqCst) >= 1,
        "commands went through the executor"
    );
}

#[tokio::test]
async fn git_runs_through_the_executor() {
    let h = tools_harness();
    let root = h.root();
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["config", "user.name", "T"],
        vec!["config", "user.email", "t@example.invalid"],
    ] {
        let st = std::process::Command::new("git")
            .args(&args)
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(st.success());
    }
    let exec = custom_executor(&h);
    let id = h.executors.register(exec.clone()).unwrap();
    let mut ctx = h.ctx();
    ctx.workspace.executor_id = Some(id);
    let before = exec.commands.load(Ordering::SeqCst);
    let out = completed(
        h.runtime
            .begin(h.call("git_status", json!({})), ctx)
            .await
            .unwrap(),
    );
    assert_eq!(
        out.status,
        ToolOutcomeStatus::Succeeded,
        "{}",
        out.model_text
    );
    assert!(
        exec.commands.load(Ordering::SeqCst) > before,
        "git must be run via CommandExecutor"
    );
}

#[tokio::test]
async fn executors_without_a_capability_fail_the_tool_cleanly() {
    // An executor with files but no commands: shell_run reports `unsupported`.
    #[derive(Debug)]
    struct FilesOnly(CountingExecutor);
    #[async_trait]
    impl Executor for FilesOnly {
        fn id(&self) -> &ExecutorId {
            self.0.id()
        }
        fn kind(&self) -> ExecutorKind {
            ExecutorKind::Custom
        }
        fn capabilities(&self) -> ExecutorCapabilities {
            ExecutorCapabilities {
                files: true,
                ..ExecutorCapabilities::default()
            }
        }
        fn files(&self) -> Option<&dyn FileSystem> {
            Some(&self.0)
        }
    }
    let h = tools_harness();
    let exec = Arc::new(FilesOnly(CountingExecutor {
        id: ExecutorId::new(),
        inner: LocalExecutor::new(Arc::new(
            craft_execution::ExecutionPolicy::builder([h.root()])
                .build()
                .unwrap(),
        )),
        commands: AtomicUsize::new(0),
        files: AtomicUsize::new(0),
    }));
    let id = h.executors.register(exec).unwrap();
    let mut ctx = h.ctx();
    ctx.workspace.executor_id = Some(id);
    let out = completed(
        h.runtime
            .begin(h.call("shell_run", json!({"argv": ["true"]})), ctx.clone())
            .await
            .unwrap(),
    );
    assert_eq!(out.error_code.as_deref(), Some("execution.unsupported"));
    let ok = completed(
        h.runtime
            .begin(h.call("fs_list", json!({})), ctx)
            .await
            .unwrap(),
    );
    assert_eq!(ok.status, ToolOutcomeStatus::Succeeded);
}
