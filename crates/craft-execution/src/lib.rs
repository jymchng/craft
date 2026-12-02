//! # craft-execution
//!
//! Capability-based execution backends for craft. Tools never touch
//! `std::fs`, `std::process` or a concrete backend; they receive an
//! [`Executor`] and use whichever of its capabilities it declares.
//!
//! | Module | Purpose |
//! |---|---|
//! | [`executor`] | the [`Executor`] trait, capability sub-traits and request/response types |
//! | [`policy`] | [`ExecutionPolicy`]: workspace roots, symlink-safe path resolution, sensitive paths, env filtering, limits, audit |
//! | [`local`] | [`LocalExecutor`]: host processes, process-tree kill, atomic file writes (**not a sandbox**) |
//! | [`process`] | [`ProcessManager`]: long-running processes with log ring buffers, events, shutdown and reconciliation |
//! | [`container`] | [`ContainerExecutor`] over the Docker-compatible CLI |
//! | [`remote`] | [`SshExecutor`] over the system `ssh` binary |
//! | [`registry`] | [`ExecutorRegistry`] |
//!
//! ## Example: run a command and write a file
//!
//! ```
//! use std::sync::Arc;
//! use craft_execution::{
//!     CommandSpec, ExecContext, Executor, ExecutionPolicy, LocalExecutor, WriteOptions,
//! };
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let workspace = std::env::temp_dir().join(format!("craft-doc-{}", std::process::id()));
//! std::fs::create_dir_all(&workspace)?;
//! let policy = Arc::new(ExecutionPolicy::builder([workspace.clone()]).build()?);
//! let executor = LocalExecutor::new(policy);
//! let ctx = ExecContext::new();
//!
//! // Tools only use the abstraction, and only the capabilities declared.
//! let files = executor.files().ok_or("files unsupported")?;
//! files
//!     .write_file("hello.txt".as_ref(), b"hi", WriteOptions::default(), &ctx)
//!     .await?;
//! # #[cfg(unix)]
//! # {
//! let commands = executor.commands().ok_or("commands unsupported")?;
//! let out = commands
//!     .execute_command(CommandSpec::argv(["cat", "hello.txt"]), &ctx)
//!     .await?;
//! assert_eq!(out.stdout, "hi");
//! # }
//!
//! // Escapes are refused.
//! assert!(files.read_file("../outside".as_ref(), None, &ctx).await.is_err());
//! # std::fs::remove_dir_all(&workspace)?;
//! # Ok(())
//! # }
//! ```
//!
//! ## Security model in one paragraph
//!
//! The local executor applies *policy* (confined working directory,
//! symlink-resolving path checks, filtered environment, time/output/concurrency
//! limits) but is **not a sandbox**: commands run as the daemon's user. See
//! [`policy`] for what is and is not enforced, and the container executor for
//! isolation. Every command, mutation and denial is reported to an
//! [`AuditSink`] after redaction.

#![warn(missing_docs)]

pub mod config;
pub mod container;
pub mod error;
pub mod executor;
pub mod local;
pub mod policy;
pub mod process;
pub mod registry;
pub mod remote;
pub mod runner;
pub mod sys;

pub use container::{ContainerConfig, ContainerExecutor, NetworkMode};
pub use error::{Capability, ExecutionError, PathDenial, Result};
pub use executor::{
    CommandExecutor, CommandOutput, CommandSpec, DestroyOptions, DirEntryInfo, DirListing,
    ExecContext, Executor, ExecutorCapabilities, ExecutorKind, FileKind, FileStat, FileSystem,
    Invocation, ListOptions, OutputChunk, OutputReader, PidIdentity, ProcessBackend, ProcessExit,
    ProcessHandle, ProcessLiveness, ProcessOutput, ProcessSpec, Signal, SnapshotInfo,
    SnapshotRequest, Snapshotter, StreamKind, Termination, WorkspaceInfo, WorkspaceProvisioner,
    WorkspaceSpec, WriteOptions, WriteOutcome,
};
pub use local::LocalExecutor;
pub use policy::{
    AccessKind, Actor, AuditAction, AuditDraft, AuditOutcome, AuditRecord, AuditSink,
    ChannelAuditSink, EnvPolicy, ExecutionPolicy, ExecutionPolicyBuilder, HostEnv, MemoryAuditSink,
    NullAuditSink, PathGuard, ProcessLimits, ResolvedPath, SensitivePaths,
};
pub use process::{
    ChannelProcessEventSink, LogBuffer, LogChunk, LogFileWriter, LogRead, LogSlice, ManagerConfig,
    MemoryProcessEventSink, NullProcessEventSink, OnShutdown, ProcessEvent, ProcessEventSink,
    ProcessManager, Reconciled, ShutdownReport, StartRequest, process_log_dir, read_log,
    remove_log, sweep_logs, tail_log,
};
pub use registry::{ExecutorExt, ExecutorRegistry, ExecutorSummary};
pub use remote::{SshConfig, SshExecutor};
