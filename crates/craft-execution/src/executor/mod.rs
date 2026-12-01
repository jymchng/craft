//! The backend-agnostic, capability-based executor abstraction.
//!
//! Tools talk to an [`Executor`], never to `std::fs`, `std::process` or a
//! concrete backend. An executor declares what it can do through
//! [`ExecutorCapabilities`] and exposes each group of operations as an optional
//! sub-trait object: [`CommandExecutor`], [`FileSystem`], [`ProcessBackend`],
//! [`WorkspaceProvisioner`], [`Snapshotter`]. A missing sub-trait is reported
//! with [`ExecutionError::Unsupported`](crate::ExecutionError::Unsupported);
//! backends never pretend.
//!
//! PTYs are a distinct capability ([`ExecutorCapabilities::pty`]) and are not
//! implemented by any backend in this crate.

use std::fmt;
use std::path::Path;

use async_trait::async_trait;
use craft_domain::ids::ExecutorId;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::error::{Capability, ExecutionError, Result};
use crate::policy::Actor;

mod command;
mod files;
mod process;
mod workspace;

pub use command::{CommandOutput, CommandSpec, Invocation, OutputChunk, StreamKind, Termination};
pub use files::{
    DirEntryInfo, DirListing, FileKind, FileStat, ListOptions, WriteOptions, WriteOutcome,
};
pub use process::{
    OutputReader, PidIdentity, ProcessExit, ProcessHandle, ProcessLiveness, ProcessOutput,
    ProcessSpec, Signal,
};
pub use workspace::{DestroyOptions, SnapshotInfo, SnapshotRequest, WorkspaceInfo, WorkspaceSpec};

/// Backend family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutorKind {
    /// Runs on the daemon's host as the daemon's user.
    Local,
    /// Runs inside a container.
    Container,
    /// Runs on another machine.
    Remote,
    /// Provided by an extension.
    Custom,
}

impl From<craft_config::ExecutorKind> for ExecutorKind {
    fn from(kind: craft_config::ExecutorKind) -> Self {
        match kind {
            craft_config::ExecutorKind::Local => Self::Local,
            craft_config::ExecutorKind::Container => Self::Container,
            craft_config::ExecutorKind::Remote => Self::Remote,
        }
    }
}

/// What an executor supports. Declared, never inferred.
///
/// The five group flags (`commands` .. `snapshots`) must agree with which
/// sub-trait accessors return `Some`; [`Executor::check_consistency`] verifies
/// this and every executor in this crate is tested against it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct ExecutorCapabilities {
    /// [`CommandExecutor`] is available.
    pub commands: bool,
    /// [`FileSystem`] is available.
    pub files: bool,
    /// [`ProcessBackend`] is available.
    pub processes: bool,
    /// [`WorkspaceProvisioner`] is available.
    pub workspaces: bool,
    /// [`Snapshotter`] is available.
    pub snapshots: bool,
    /// Separate stdout/stderr pipes.
    pub pipes: bool,
    /// Pseudo-terminal support (distinct from pipes; AGENTS 10.1).
    pub pty: bool,
    /// The whole process tree is terminated on cancel/timeout.
    pub process_tree_kill: bool,
    /// Managed processes can be re-adopted after a daemon restart.
    pub survives_daemon_restart: bool,
    /// The backend enforces CPU/memory/pids limits.
    pub resource_limits: bool,
    /// The backend can restrict network access.
    pub network_policy: bool,
    /// The backend isolates the filesystem from the host.
    pub filesystem_isolation: bool,
    /// **Security sandbox.** `false` for the local executor: it applies
    /// policy checks but runs commands as the daemon's user and is not an
    /// isolation boundary.
    pub sandboxed: bool,
}

impl ExecutorCapabilities {
    /// Whether the group `capability` is declared.
    #[must_use]
    pub const fn supports(&self, capability: Capability) -> bool {
        match capability {
            Capability::Commands => self.commands,
            Capability::Files => self.files,
            Capability::Processes => self.processes,
            Capability::Workspaces => self.workspaces,
            Capability::Snapshots => self.snapshots,
            Capability::Pty => self.pty,
        }
    }
}

/// Per-call context: cancellation, attribution and optional live output.
#[derive(Clone)]
pub struct ExecContext {
    /// Cancelling this token aborts the operation. Commands kill their whole
    /// process tree.
    pub cancel: CancellationToken,
    /// Who is asking; recorded in audit records.
    pub actor: Actor,
    /// Optional live output channel. Chunks are sent with `try_send`: if the
    /// receiver is slow and the channel is full, chunks are dropped from the
    /// live stream (never from the captured output).
    pub output: Option<mpsc::Sender<OutputChunk>>,
}

impl ExecContext {
    /// A context with a fresh, un-cancelled token and an anonymous actor.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cancel: CancellationToken::new(),
            actor: Actor::anonymous(),
            output: None,
        }
    }

    /// Use the given cancellation token.
    #[must_use]
    pub fn with_cancel(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }

    /// Attribute the operation.
    #[must_use]
    pub fn with_actor(mut self, actor: Actor) -> Self {
        self.actor = actor;
        self
    }

    /// Stream live output to `tx`.
    #[must_use]
    pub fn with_output(mut self, tx: mpsc::Sender<OutputChunk>) -> Self {
        self.output = Some(tx);
        self
    }
}

impl Default for ExecContext {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for ExecContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExecContext")
            .field("cancelled", &self.cancel.is_cancelled())
            .field("actor", &self.actor)
            .field("streaming", &self.output.is_some())
            .finish()
    }
}

/// An execution backend.
#[async_trait]
pub trait Executor: Send + Sync + fmt::Debug {
    /// Stable identity of this executor instance.
    fn id(&self) -> &ExecutorId;

    /// Backend family.
    fn kind(&self) -> ExecutorKind;

    /// Declared capabilities.
    fn capabilities(&self) -> ExecutorCapabilities;

    /// Command execution, if supported.
    fn commands(&self) -> Option<&dyn CommandExecutor> {
        None
    }

    /// File operations, if supported.
    fn files(&self) -> Option<&dyn FileSystem> {
        None
    }

    /// Managed long-running processes, if supported.
    fn processes(&self) -> Option<&dyn ProcessBackend> {
        None
    }

    /// Workspace provisioning, if supported.
    fn workspaces(&self) -> Option<&dyn WorkspaceProvisioner> {
        None
    }

    /// Workspace snapshots, if supported.
    fn snapshots(&self) -> Option<&dyn Snapshotter> {
        None
    }

    /// Verify that declared capabilities agree with the accessors.
    ///
    /// # Errors
    /// Returns [`ExecutionError::InvalidState`] naming the first mismatch.
    fn check_consistency(&self) -> Result<()> {
        let caps = self.capabilities();
        let pairs = [
            (
                Capability::Commands,
                caps.commands,
                self.commands().is_some(),
            ),
            (Capability::Files, caps.files, self.files().is_some()),
            (
                Capability::Processes,
                caps.processes,
                self.processes().is_some(),
            ),
            (
                Capability::Workspaces,
                caps.workspaces,
                self.workspaces().is_some(),
            ),
            (
                Capability::Snapshots,
                caps.snapshots,
                self.snapshots().is_some(),
            ),
        ];
        for (cap, declared, present) in pairs {
            if declared != present {
                return Err(ExecutionError::InvalidState(format!(
                    "executor declares {cap}={declared} but accessor presence is {present}"
                )));
            }
        }
        Ok(())
    }

    /// Release backend resources (containers, connections). Idempotent.
    /// Executors with nothing to release use the default.
    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

/// Run bounded commands to completion.
#[async_trait]
pub trait CommandExecutor: Send + Sync {
    /// Run `spec` to completion, timeout or cancellation.
    ///
    /// Timeouts and cancellation are reported in
    /// [`CommandOutput::termination`], with partial output, not as errors.
    /// A non-zero exit is also not an error.
    ///
    /// # Errors
    /// Policy denial, spawn failure, resource limits, backend failure.
    async fn execute_command(&self, spec: CommandSpec, ctx: &ExecContext) -> Result<CommandOutput>;
}

/// Policy-checked file operations. Every path is validated.
#[async_trait]
pub trait FileSystem: Send + Sync {
    /// Read a whole file. Fails with `TooLarge` rather than truncating when the
    /// file exceeds `max_bytes` (`None` = policy default).
    ///
    /// # Errors
    /// Policy denial, not found, too large, I/O.
    async fn read_file(
        &self,
        path: &Path,
        max_bytes: Option<u64>,
        ctx: &ExecContext,
    ) -> Result<Vec<u8>>;

    /// Atomically write a file (temporary file in the same directory, then
    /// rename). Readers never observe a partial file.
    ///
    /// # Errors
    /// Policy denial, exists (when `overwrite` is false), I/O.
    async fn write_file(
        &self,
        path: &Path,
        contents: &[u8],
        options: WriteOptions,
        ctx: &ExecContext,
    ) -> Result<WriteOutcome>;

    /// List a directory.
    ///
    /// # Errors
    /// Policy denial, not found, not a directory, I/O.
    async fn list_files(
        &self,
        path: &Path,
        options: ListOptions,
        ctx: &ExecContext,
    ) -> Result<DirListing>;

    /// Metadata of a path (follows symlinks; the target must be allowed).
    ///
    /// # Errors
    /// Policy denial, not found, I/O.
    async fn stat(&self, path: &Path, ctx: &ExecContext) -> Result<FileStat>;

    /// Remove a file or directory. A symlink is removed itself, never its
    /// target. Workspace roots cannot be removed.
    ///
    /// # Errors
    /// Policy denial, not found, non-empty directory without `recursive`, I/O.
    async fn remove(&self, path: &Path, recursive: bool, ctx: &ExecContext) -> Result<()>;

    /// Create a directory (and parents when `recursive`).
    ///
    /// # Errors
    /// Policy denial, I/O.
    async fn create_dir(&self, path: &Path, recursive: bool, ctx: &ExecContext) -> Result<()>;
}

/// Start and supervise long-running processes.
///
/// This is the OS-mechanics layer. Output retention, lifecycle records and
/// events belong to [`ProcessManager`](crate::ProcessManager), which owns
/// handles returned here.
#[async_trait]
pub trait ProcessBackend: Send + Sync {
    /// Spawn `spec` and return its handle.
    ///
    /// # Errors
    /// Policy denial, spawn failure, resource limits.
    async fn start_process(
        &self,
        spec: ProcessSpec,
        ctx: &ExecContext,
    ) -> Result<Box<dyn ProcessHandle>>;

    /// Whether processes can be re-adopted by id after a daemon restart.
    /// `false` means reconciliation marks them lost.
    fn can_readopt(&self) -> bool {
        false
    }

    /// Ask the OS whether the recorded process still exists, guarding against
    /// pid reuse where the platform allows.
    async fn inspect_pid(&self, identity: PidIdentity) -> ProcessLiveness;
}

/// Create, describe and destroy workspaces.
#[async_trait]
pub trait WorkspaceProvisioner: Send + Sync {
    /// Create (or prepare) a workspace.
    ///
    /// # Errors
    /// Policy denial, I/O, backend failure.
    async fn create_workspace(
        &self,
        spec: WorkspaceSpec,
        ctx: &ExecContext,
    ) -> Result<WorkspaceInfo>;

    /// Describe a workspace.
    ///
    /// # Errors
    /// Policy denial, I/O.
    async fn inspect_workspace(&self, path: &Path, ctx: &ExecContext) -> Result<WorkspaceInfo>;

    /// Destroy a workspace. A workspace with content requires
    /// [`DestroyOptions::force`].
    ///
    /// # Errors
    /// Policy denial, not empty without `force`, I/O.
    async fn destroy_workspace(
        &self,
        path: &Path,
        options: DestroyOptions,
        ctx: &ExecContext,
    ) -> Result<()>;
}

/// Capture and restore workspace state.
///
/// The local implementation is a plain file copy; git workspaces should
/// prefer `craft-git` (stash or temporary refs), which understands history.
#[async_trait]
pub trait Snapshotter: Send + Sync {
    /// Capture a snapshot.
    ///
    /// # Errors
    /// Policy denial, size limits, I/O.
    async fn snapshot(&self, request: SnapshotRequest, ctx: &ExecContext) -> Result<SnapshotInfo>;

    /// Restore a snapshot over its workspace: files present in the snapshot
    /// are rewritten and files absent from it (other than excluded names) are
    /// removed.
    ///
    /// # Errors
    /// Policy denial, unknown snapshot, I/O.
    async fn restore(&self, snapshot: &SnapshotInfo, ctx: &ExecContext) -> Result<()>;
}
