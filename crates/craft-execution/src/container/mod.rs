//! Container execution over the Docker-compatible CLI.
//!
//! [`ContainerExecutor`] drives the `docker` (or `podman`) **binary**; there is
//! no daemon API client. One executor owns at most one long-lived container
//! that bind-mounts a host workspace read-write at a fixed path
//! ([`ContainerConfig::workdir`]). Commands and file operations run through
//! `docker exec`.
//!
//! # Lifecycle (explicit)
//!
//! 1. [`WorkspaceProvisioner::create_workspace`] starts the container
//!    (`docker run -d`). The host directory to mount must resolve inside the
//!    policy's allowed roots.
//! 2. Commands and file operations require a running container and otherwise
//!    fail with `InvalidState`; nothing is started implicitly.
//! 3. [`WorkspaceProvisioner::destroy_workspace`] and [`Executor::shutdown`]
//!    run `docker rm -f` (idempotent). `Drop` is only a *safety net*: if the
//!    executor is dropped while its container still runs, a best-effort
//!    blocking `rm -f` is started on a detached thread and a warning is
//!    logged. Containers are labelled `craft.executor=<id>` and
//!    `craft.managed=true`; [`cleanup_orphans`] removes leftovers after a
//!    daemon crash.
//!
//! # Isolation, honestly
//!
//! The container runs with all capabilities dropped, `no-new-privileges`, an
//! optional read-only root filesystem, resource limits, a restricted network
//! and only the workspace mounted. That is real isolation from the host
//! file system and (with `NetworkMode::None`) the network, but it is only as
//! strong as the container runtime and kernel: `sandboxed` is therefore
//! reported `false`, and a hostile workload should still be treated as
//! hostile (use rootless runtimes or VM-backed runtimes for that).
//!
//! # Process-tree termination
//!
//! Killing the `docker exec` client does **not** kill the process inside the
//! container. Every command therefore runs under a small wrapper that records
//! the process-group id of the exec session in a pid file under `/tmp`; on
//! timeout or cancellation the executor runs a second `docker exec` that sends
//! `SIGTERM` to that group, waits for the grace period, then `SIGKILL`s it.
//! Limits: a descendant that moves itself into another process group or
//! session escapes; if `/tmp` is not writable the pid file cannot be written
//! and only the client is killed. Destroying the container is the ultimate
//! cleanup. Commands are not re-run on failure.
//!
//! # Requirements and caveats
//!
//! * The image must provide a POSIX `sh` and the BusyBox/coreutils utilities
//!   listed in the `scripts` module (`stat`, `head`, `od`, `tr`, `find`,
//!   `mktemp`, ...). Distroless images do not work for file operations.
//! * Container path checks are lexical (see `paths`): the container
//!   file system is the boundary, not host-side symlink resolution.
//! * `stat` does not follow a final symlink (it reports the link).
//! * A command that cannot be started inside the container (for example a
//!   missing program) surfaces as exit status 126/127 with the shell's
//!   message, not as a `Spawn` error as with the local executor.
//! * Not implemented: managed processes ([`ProcessBackend`]), snapshots, PTYs.
//!   They return `Unsupported`.

mod argv;
mod config;
mod paths;
mod scripts;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::ids::ExecutorId;
use tokio::sync::Semaphore;

pub use config::{ContainerConfig, NetworkMode};

use self::argv::{DockerInvocation, ExecRequest};
use crate::error::{ExecutionError, Result};
use crate::executor::{
    CommandExecutor, CommandOutput, CommandSpec, DestroyOptions, DirEntryInfo, DirListing,
    ExecContext, Executor, ExecutorCapabilities, ExecutorKind, FileKind, FileStat, FileSystem,
    Invocation, ListOptions, Termination, WorkspaceInfo, WorkspaceProvisioner, WorkspaceSpec,
    WriteOptions, WriteOutcome,
};
use crate::policy::{AccessKind, AuditAction, AuditDraft, AuditOutcome, ExecutionPolicy};
use crate::runner::{RunRequest, run_command};

/// Upper bound for lifecycle operations (`run`, `rm`, `inspect`).
const LIFECYCLE_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug)]
enum State {
    Idle,
    Running { host: PathBuf },
}

/// Executes commands and file operations inside a container. See the module
/// documentation for lifecycle, isolation and limits.
#[derive(Debug)]
pub struct ContainerExecutor {
    id: ExecutorId,
    name: String,
    config: Arc<ContainerConfig>,
    policy: Arc<ExecutionPolicy>,
    permits: Arc<Semaphore>,
    state: Arc<Mutex<State>>,
    // Serialises create/destroy/shutdown (held across awaits).
    lifecycle: tokio::sync::Mutex<()>,
}

fn client_env(names: &[String]) -> BTreeMap<String, String> {
    names
        .iter()
        .filter_map(|n| {
            let v = std::env::var(n).ok()?;
            Some((n.clone(), v))
        })
        .collect()
}

impl ContainerExecutor {
    /// Create an executor. No container exists until
    /// [`WorkspaceProvisioner::create_workspace`] is called. `policy`'s roots
    /// bound which host directories may be mounted.
    #[must_use]
    pub fn new(id: ExecutorId, config: ContainerConfig, policy: Arc<ExecutionPolicy>) -> Self {
        let permits = Arc::new(Semaphore::new(policy.limits().max_concurrent_processes));
        Self {
            name: argv::container_name(&id),
            id,
            config: Arc::new(config),
            policy,
            permits,
            state: Arc::new(Mutex::new(State::Idle)),
            lifecycle: tokio::sync::Mutex::new(()),
        }
    }

    /// The container name (`craft-<executor id>`).
    #[must_use]
    pub fn container_name(&self) -> &str {
        &self.name
    }

    /// Whether the executor believes its container is running.
    #[must_use]
    pub fn is_started(&self) -> bool {
        matches!(
            *self.state.lock().unwrap_or_else(PoisonError::into_inner),
            State::Running { .. }
        )
    }

    fn require_running(&self) -> Result<()> {
        if self.is_started() {
            Ok(())
        } else {
            Err(ExecutionError::InvalidState(
                "container is not started; call create_workspace first".to_owned(),
            ))
        }
    }

    fn set_state(&self, state: State) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = state;
    }

    async fn cli(
        &self,
        inv: DockerInvocation,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
        max_output: usize,
        ctx: &ExecContext,
    ) -> Result<CommandOutput> {
        let mut env = client_env(&self.config.client_env);
        env.extend(inv.env);
        run_command(
            RunRequest {
                program: self.config.cli.clone(),
                args: inv.args,
                env,
                cwd: None,
                stdin,
                timeout: Some(timeout),
                max_output,
                kill_grace: self.policy.limits().kill_grace,
            },
            ctx,
        )
        .await
    }

    /// Run a lifecycle command; non-zero exit becomes `Backend`.
    async fn lifecycle_cli(&self, inv: DockerInvocation, ctx: &ExecContext) -> Result<String> {
        let out = self
            .cli(inv, None, LIFECYCLE_TIMEOUT, 64 * 1024, ctx)
            .await?;
        match out.termination {
            Termination::Cancelled => return Err(ExecutionError::Cancelled),
            Termination::TimedOut => return Err(ExecutionError::TimedOut),
            Termination::Exited => {}
        }
        if out.success() {
            Ok(out.stdout.trim().to_owned())
        } else {
            Err(self.backend_error(&self.config.cli, &out))
        }
    }

    fn backend_error(&self, what: &str, out: &CommandOutput) -> ExecutionError {
        let detail: String = out.stderr.trim().chars().take(500).collect();
        ExecutionError::Backend(format!(
            "{what} failed (status {}): {}",
            out.exit_code
                .map_or_else(|| "signal".to_owned(), |c| c.to_string()),
            self.policy.redact(&detail)
        ))
    }

    fn acquire_slot(&self) -> Result<tokio::sync::OwnedSemaphorePermit> {
        Arc::clone(&self.permits)
            .try_acquire_owned()
            .map_err(|_| ExecutionError::LimitExceeded {
                limit: "max_concurrent_processes",
                max: self.policy.limits().max_concurrent_processes as u64,
            })
    }

    fn container_path(&self, path: &Path, write: bool) -> Result<String> {
        paths::resolve(&self.config.workdir, path, &self.config.sensitive, write)
    }

    /// Run a fixed script inside the container with positional arguments.
    async fn script(
        &self,
        script: &str,
        args: &[String],
        stdin: Option<Vec<u8>>,
        max_output: usize,
        ctx: &ExecContext,
    ) -> Result<CommandOutput> {
        self.require_running()?;
        let mut command = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            script.to_owned(),
            "sh".to_owned(),
        ];
        command.extend(args.iter().cloned());
        let env = BTreeMap::new();
        let inv = argv::exec(
            &ExecRequest {
                container: &self.name,
                workdir: &self.config.workdir,
                interactive: stdin.is_some(),
                env: &env,
                command: &command,
            },
            &self.config.client_env,
        )?;
        let timeout = self.policy.effective_timeout(None);
        let out = self.cli(inv, stdin, timeout, max_output, ctx).await?;
        match out.termination {
            Termination::Cancelled => Err(ExecutionError::Cancelled),
            Termination::TimedOut => Err(ExecutionError::TimedOut),
            Termination::Exited => Ok(out),
        }
    }

    fn script_failure(&self, out: &CommandOutput, shown: &Path, limit: u64) -> ExecutionError {
        let path = shown.display().to_string();
        match out.exit_code {
            Some(scripts::EXIT_NOT_FOUND) => ExecutionError::NotFound { path },
            Some(scripts::EXIT_WRONG_KIND) => {
                ExecutionError::InvalidInput(format!("`{path}` is not of the expected kind"))
            }
            Some(scripts::EXIT_TOO_LARGE) => ExecutionError::TooLarge {
                path,
                size: out.stderr.trim().parse().unwrap_or(limit.saturating_add(1)),
                limit,
            },
            Some(scripts::EXIT_IS_DIR) => {
                ExecutionError::InvalidInput(format!("`{path}` is a directory"))
            }
            Some(scripts::EXIT_EXISTS) => ExecutionError::AlreadyExists { path },
            _ => self.backend_error("container file operation", out),
        }
    }

    fn finish<T>(
        &self,
        ctx: &ExecContext,
        action: AuditAction,
        target: &str,
        audit_success: bool,
        detail: Option<String>,
        result: Result<T>,
    ) -> Result<T> {
        match result {
            Ok(v) => {
                if audit_success {
                    let mut draft =
                        AuditDraft::new(action, target.to_owned(), AuditOutcome::Success);
                    draft.detail = detail;
                    self.policy.emit(&self.id, &ctx.actor, draft);
                }
                Ok(v)
            }
            Err(e) => {
                // Reads that merely fail are not audited; denials always are.
                if audit_success || e.is_denied() {
                    let action = if audit_success {
                        action
                    } else {
                        AuditAction::ReadDenied
                    };
                    Err(self
                        .policy
                        .audit_error(&self.id, &ctx.actor, action, target, e))
                } else {
                    Err(e)
                }
            }
        }
    }

    /// Kill the in-container process group recorded in `pid_file`.
    async fn kill_group(&self, pid_file: &str) {
        let grace_tenths = (self.policy.limits().kill_grace.as_millis() / 100).max(1);
        let command = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            scripts::KILL_GROUP.to_owned(),
            "sh".to_owned(),
            pid_file.to_owned(),
            grace_tenths.to_string(),
        ];
        let env = BTreeMap::new();
        let Ok(inv) = argv::exec(
            &ExecRequest {
                container: &self.name,
                workdir: &self.config.workdir,
                interactive: false,
                env: &env,
                command: &command,
            },
            &self.config.client_env,
        ) else {
            return;
        };
        let budget = self.policy.limits().kill_grace + Duration::from_secs(10);
        // A fresh context: the caller's token is already cancelled.
        if let Err(e) = self.cli(inv, None, budget, 4096, &ExecContext::new()).await {
            tracing::warn!(error = %e, container = %self.name, "in-container process-group kill failed");
        }
    }

    async fn run_command_inner(
        &self,
        spec: &CommandSpec,
        ctx: &ExecContext,
        meta: &mut CommandMeta,
    ) -> Result<CommandOutput> {
        self.policy.check_invocation(&spec.invocation)?;
        self.require_running()?;
        let cwd = match &spec.cwd {
            Some(c) => self.container_path(c, false)?,
            None => self.config.workdir.clone(),
        };
        meta.cwd = cwd.clone();
        // Only caller-requested variables reach the container: the daemon's
        // own environment is meaningless inside it.
        let built =
            self.policy
                .env_policy()
                .build(&BTreeMap::new(), &spec.env, self.policy.redactor());
        meta.env_names = built.names();
        meta.env_stripped = built.stripped_names();

        let pid_file = format!("/tmp/.craft-exec-{}.pid", uuid::Uuid::now_v7().simple());
        let mut command = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            scripts::EXEC_WRAPPER.to_owned(),
            "sh".to_owned(),
            pid_file.clone(),
        ];
        match &spec.invocation {
            Invocation::Argv { argv } => command.extend(argv.iter().cloned()),
            Invocation::Shell { script } => {
                command.extend(["sh".to_owned(), "-c".to_owned(), script.clone()]);
            }
        }
        let inv = argv::exec(
            &ExecRequest {
                container: &self.name,
                workdir: &cwd,
                interactive: spec.stdin.is_some(),
                env: &built.vars,
                command: &command,
            },
            &self.config.client_env,
        )?;
        let _slot = self.acquire_slot()?;
        let timeout = self.policy.effective_timeout(spec.timeout);
        let max_output = self.policy.effective_output_limit(spec.max_output_bytes);
        let out = self
            .cli(inv, spec.stdin.clone(), timeout, max_output, ctx)
            .await?;
        if out.termination != Termination::Exited {
            self.kill_group(&pid_file).await;
        }
        // Failure of the CLI itself (not of the command).
        if out.termination == Termination::Exited
            && matches!(out.exit_code, Some(1 | 125 | 126))
            && out.stderr.starts_with("Error response from daemon")
        {
            return Err(self.backend_error("docker exec", &out));
        }
        Ok(out)
    }
}

#[derive(Default)]
struct CommandMeta {
    cwd: String,
    env_names: Vec<String>,
    env_stripped: Vec<String>,
}

#[async_trait]
impl Executor for ContainerExecutor {
    fn id(&self) -> &ExecutorId {
        &self.id
    }

    fn kind(&self) -> ExecutorKind {
        ExecutorKind::Container
    }

    fn capabilities(&self) -> ExecutorCapabilities {
        ExecutorCapabilities {
            commands: true,
            files: true,
            processes: false,
            workspaces: true,
            snapshots: false,
            pipes: true,
            pty: false,
            // Best effort through the pid-file wrapper (see module docs).
            process_tree_kill: true,
            survives_daemon_restart: false,
            resource_limits: self.config.has_resource_limits(),
            network_policy: true,
            filesystem_isolation: true,
            sandboxed: false,
        }
    }

    fn commands(&self) -> Option<&dyn CommandExecutor> {
        Some(self)
    }

    fn files(&self) -> Option<&dyn FileSystem> {
        Some(self)
    }

    fn workspaces(&self) -> Option<&dyn WorkspaceProvisioner> {
        Some(self)
    }

    async fn shutdown(&self) -> Result<()> {
        let _guard = self.lifecycle.lock().await;
        if !self.is_started() {
            return Ok(());
        }
        let inv = argv::remove(&self.name)?;
        let result = self
            .lifecycle_cli(inv, &ExecContext::new())
            .await
            .map(|_| ());
        // Whatever the outcome the container is no longer ours to use.
        self.set_state(State::Idle);
        result
    }
}

impl Drop for ContainerExecutor {
    fn drop(&mut self) {
        let running = matches!(
            *self.state.lock().unwrap_or_else(PoisonError::into_inner),
            State::Running { .. }
        );
        if !running {
            return;
        }
        tracing::warn!(
            container = %self.name,
            "ContainerExecutor dropped with a running container; removing it best-effort \
             (call shutdown() or destroy_workspace() explicitly)"
        );
        let cli = self.config.cli.clone();
        let name = self.name.clone();
        let env = client_env(&self.config.client_env);
        // Detached by necessity: Drop cannot await. The thread only runs one
        // short-lived `rm -f`.
        let _ = std::thread::Builder::new()
            .name("craft-container-cleanup".to_owned())
            .spawn(move || {
                let _ = std::process::Command::new(cli)
                    .args(["rm", "-f", &name])
                    .env_clear()
                    .envs(env)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            });
    }
}

#[async_trait]
impl CommandExecutor for ContainerExecutor {
    async fn execute_command(&self, spec: CommandSpec, ctx: &ExecContext) -> Result<CommandOutput> {
        let target = spec.invocation.display();
        let mut meta = CommandMeta::default();
        match self.run_command_inner(&spec, ctx, &mut meta).await {
            Ok(output) => {
                let outcome = match output.termination {
                    Termination::Exited => AuditOutcome::Success,
                    Termination::TimedOut => AuditOutcome::TimedOut,
                    Termination::Cancelled => AuditOutcome::Cancelled,
                };
                let mut draft = AuditDraft::new(AuditAction::Command, target, outcome);
                draft.cwd = Some(meta.cwd);
                draft.env_names = meta.env_names;
                draft.env_stripped = meta.env_stripped;
                draft.detail = Some(match output.exit_code {
                    Some(code) => format!("exit_code={code}"),
                    None => "no exit status".to_owned(),
                });
                draft.duration = Some(output.duration);
                self.policy.emit(&self.id, &ctx.actor, draft);
                Ok(output)
            }
            Err(e) => {
                Err(self
                    .policy
                    .audit_error(&self.id, &ctx.actor, AuditAction::Command, &target, e))
            }
        }
    }
}

fn parse_kind(text: &str) -> FileKind {
    match text {
        "regular file" | "regular empty file" => FileKind::File,
        "directory" => FileKind::Directory,
        "symbolic link" => FileKind::Symlink,
        _ => FileKind::Other,
    }
}

fn check_cancelled(ctx: &ExecContext) -> Result<()> {
    if ctx.cancel.is_cancelled() {
        Err(ExecutionError::Cancelled)
    } else {
        Ok(())
    }
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let bytes = text.trim().as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    bytes
        .chunks_exact(2)
        .map(|pair| Some(nibble(pair[0])? << 4 | nibble(pair[1])?))
        .collect()
}

#[async_trait]
impl FileSystem for ContainerExecutor {
    async fn read_file(
        &self,
        path: &Path,
        max_bytes: Option<u64>,
        ctx: &ExecContext,
    ) -> Result<Vec<u8>> {
        check_cancelled(ctx)?;
        let target = path.display().to_string();
        let result = async {
            let abs = self.container_path(path, false)?;
            let cap = self.policy.limits().max_file_bytes;
            let limit = max_bytes.unwrap_or(cap).min(cap);
            // Hex output is two characters per byte.
            let max_output = usize::try_from(limit.saturating_add(1).saturating_mul(2))
                .unwrap_or(usize::MAX)
                .saturating_add(64);
            let out = self
                .script(
                    scripts::READ,
                    &[abs, limit.to_string()],
                    None,
                    max_output,
                    ctx,
                )
                .await?;
            if out.exit_code != Some(0) {
                return Err(self.script_failure(&out, path, limit));
            }
            let data = decode_hex(&out.stdout)
                .ok_or_else(|| ExecutionError::Backend("malformed read output".to_owned()))?;
            if data.len() as u64 > limit {
                return Err(ExecutionError::TooLarge {
                    path: target.clone(),
                    size: data.len() as u64,
                    limit,
                });
            }
            Ok(data)
        }
        .await;
        self.finish(ctx, AuditAction::ReadDenied, &target, false, None, result)
    }

    async fn write_file(
        &self,
        path: &Path,
        contents: &[u8],
        options: WriteOptions,
        ctx: &ExecContext,
    ) -> Result<WriteOutcome> {
        check_cancelled(ctx)?;
        let target = path.display().to_string();
        let result = async {
            let abs = self.container_path(path, true)?;
            let cap = self.policy.limits().max_file_bytes;
            if contents.len() as u64 > cap {
                return Err(ExecutionError::TooLarge {
                    path: target.clone(),
                    size: contents.len() as u64,
                    limit: cap,
                });
            }
            let flag = |b: bool| if b { "1" } else { "0" }.to_owned();
            let out = self
                .script(
                    scripts::WRITE,
                    &[
                        abs.clone(),
                        flag(options.create_parents),
                        flag(options.overwrite),
                    ],
                    Some(contents.to_vec()),
                    256,
                    ctx,
                )
                .await?;
            if out.exit_code != Some(0) {
                return Err(self.script_failure(&out, path, cap));
            }
            Ok(WriteOutcome {
                bytes_written: contents.len() as u64,
                created: out.stdout.trim() == "created",
                path: PathBuf::from(abs),
            })
        }
        .await;
        let detail = result
            .as_ref()
            .ok()
            .map(|o| format!("bytes={} created={}", o.bytes_written, o.created));
        self.finish(ctx, AuditAction::FileWrite, &target, true, detail, result)
    }

    async fn list_files(
        &self,
        path: &Path,
        options: ListOptions,
        ctx: &ExecContext,
    ) -> Result<DirListing> {
        check_cancelled(ctx)?;
        let target = path.display().to_string();
        let result = async {
            let abs = self.container_path(path, false)?;
            let max_output = self.policy.limits().max_output_bytes;
            let out = self
                .script(
                    scripts::LIST,
                    &[
                        abs.clone(),
                        if options.recursive { "1" } else { "0" }.to_owned(),
                    ],
                    None,
                    max_output,
                    ctx,
                )
                .await?;
            if out.exit_code != Some(0) {
                return Err(self.script_failure(&out, path, 0));
            }
            let prefix = format!("{}/", abs.trim_end_matches('/'));
            let mut entries = Vec::new();
            let mut truncated = out.stdout_truncated;
            for line in out.stdout.lines() {
                let mut parts = line.splitn(3, '|');
                let (Some(kind), Some(size), Some(full)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                let Some(relative) = full.strip_prefix(&prefix) else {
                    continue;
                };
                if self.config.sensitive.is_denied(
                    Path::new(&self.config.workdir),
                    Path::new(full),
                    false,
                ) {
                    continue;
                }
                if entries.len() >= options.max_entries {
                    truncated = true;
                    break;
                }
                entries.push(DirEntryInfo {
                    path: relative.to_owned(),
                    kind: parse_kind(kind),
                    size: size.parse().unwrap_or(0),
                });
            }
            entries.sort_by(|a, b| a.path.cmp(&b.path));
            Ok(DirListing { entries, truncated })
        }
        .await;
        self.finish(ctx, AuditAction::ReadDenied, &target, false, None, result)
    }

    async fn stat(&self, path: &Path, ctx: &ExecContext) -> Result<FileStat> {
        check_cancelled(ctx)?;
        let target = path.display().to_string();
        let result = async {
            let abs = self.container_path(path, false)?;
            let out = self.script(scripts::STAT, &[abs], None, 4096, ctx).await?;
            if out.exit_code != Some(0) {
                return Err(self.script_failure(&out, path, 0));
            }
            let line = out.stdout.trim();
            let mut parts = line.splitn(4, '|');
            let (Some(kind), Some(size), Some(mtime), Some(mode)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return Err(ExecutionError::Backend("malformed stat output".to_owned()));
            };
            let mode = u32::from_str_radix(mode.trim(), 8).unwrap_or(0o644);
            Ok(FileStat {
                kind: parse_kind(kind),
                size: size.parse().unwrap_or(0),
                modified: mtime
                    .parse::<i64>()
                    .ok()
                    .and_then(|s| DateTime::<Utc>::from_timestamp(s, 0)),
                readonly: mode & 0o200 == 0,
            })
        }
        .await;
        self.finish(ctx, AuditAction::ReadDenied, &target, false, None, result)
    }

    async fn remove(&self, path: &Path, recursive: bool, ctx: &ExecContext) -> Result<()> {
        check_cancelled(ctx)?;
        let target = path.display().to_string();
        let result = async {
            let abs = self.container_path(path, true)?;
            if abs == self.config.workdir.trim_end_matches('/') {
                return Err(ExecutionError::PathDenied {
                    path: target.clone(),
                    reason: crate::error::PathDenial::WorkspaceRoot,
                });
            }
            let out = self
                .script(
                    scripts::REMOVE,
                    &[abs, if recursive { "1" } else { "0" }.to_owned()],
                    None,
                    4096,
                    ctx,
                )
                .await?;
            if out.exit_code == Some(0) {
                Ok(())
            } else {
                Err(self.script_failure(&out, path, 0))
            }
        }
        .await;
        self.finish(
            ctx,
            AuditAction::FileRemove,
            &target,
            true,
            Some(format!("recursive={recursive}")),
            result,
        )
    }

    async fn create_dir(&self, path: &Path, recursive: bool, ctx: &ExecContext) -> Result<()> {
        check_cancelled(ctx)?;
        let target = path.display().to_string();
        let result = async {
            let abs = self.container_path(path, true)?;
            let out = self
                .script(
                    scripts::MKDIR,
                    &[abs, if recursive { "1" } else { "0" }.to_owned()],
                    None,
                    4096,
                    ctx,
                )
                .await?;
            if out.exit_code == Some(0) {
                Ok(())
            } else {
                Err(self.script_failure(&out, path, 0))
            }
        }
        .await;
        self.finish(ctx, AuditAction::DirCreate, &target, true, None, result)
    }
}

fn describe_host(path: &Path, backend_id: Option<String>, exists: bool) -> WorkspaceInfo {
    WorkspaceInfo {
        path: path.to_path_buf(),
        exists,
        is_git_repository: path.join(".git").exists(),
        has_content: std::fs::read_dir(path).is_ok_and(|mut d| d.next().is_some()),
        backend_id,
    }
}

#[async_trait]
impl WorkspaceProvisioner for ContainerExecutor {
    /// Starts the container with `spec.path` (a host directory inside the
    /// policy roots, created if missing) mounted at the configured workdir.
    /// `spec.image` overrides the configured image. Never pulls explicitly;
    /// the runtime's own pull behaviour for a missing image applies.
    async fn create_workspace(
        &self,
        spec: WorkspaceSpec,
        ctx: &ExecContext,
    ) -> Result<WorkspaceInfo> {
        let target = spec.path.display().to_string();
        let result = async {
            let _guard = self.lifecycle.lock().await;
            if self.is_started() {
                return Err(ExecutionError::InvalidState(
                    "container already started".to_owned(),
                ));
            }
            let host = self
                .policy
                .guard()
                .resolve(&spec.path, AccessKind::Write)?
                .path;
            std::fs::create_dir_all(&host)
                .map_err(|e| ExecutionError::io("create_dir", host.display().to_string(), e))?;
            let image = spec
                .image
                .clone()
                .unwrap_or_else(|| self.config.image.clone());
            let inv = argv::run_container(
                &self.config,
                &self.id,
                &host,
                &image,
                &self.config.client_env,
            )?;
            if let Err(e) = self.lifecycle_cli(inv, ctx).await {
                // A timed-out or cancelled `run` may have left a container.
                if let Ok(rm) = argv::remove(&self.name) {
                    let _ = self.lifecycle_cli(rm, &ExecContext::new()).await;
                }
                return Err(e);
            }
            self.set_state(State::Running { host: host.clone() });
            Ok(describe_host(&host, Some(self.name.clone()), true))
        }
        .await;
        self.finish(
            ctx,
            AuditAction::WorkspaceCreate,
            &target,
            true,
            None,
            result,
        )
    }

    async fn inspect_workspace(&self, path: &Path, ctx: &ExecContext) -> Result<WorkspaceInfo> {
        let host = self.policy.guard().resolve(path, AccessKind::Read)?.path;
        if !self.is_started() {
            return Ok(describe_host(&host, None, false));
        }
        let inv = argv::inspect_running(&self.name)?;
        let running = match self.lifecycle_cli(inv, ctx).await {
            Ok(text) => text == "true",
            // The container vanished behind our back.
            Err(ExecutionError::Backend(_)) => false,
            Err(e) => return Err(e),
        };
        Ok(describe_host(&host, Some(self.name.clone()), running))
    }

    /// Removes the container (`rm -f`). The host directory is never touched,
    /// so `options.force` has no effect.
    async fn destroy_workspace(
        &self,
        path: &Path,
        _options: DestroyOptions,
        ctx: &ExecContext,
    ) -> Result<()> {
        let target = path.display().to_string();
        let result = async {
            let _guard = self.lifecycle.lock().await;
            let host = self.policy.guard().resolve(path, AccessKind::Write)?.path;
            {
                let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                match &*state {
                    State::Idle => {
                        return Err(ExecutionError::NotFound {
                            path: target.clone(),
                        });
                    }
                    State::Running { host: mounted } if *mounted != host => {
                        return Err(ExecutionError::InvalidInput(format!(
                            "`{target}` is not the mounted workspace"
                        )));
                    }
                    State::Running { .. } => {}
                }
            }
            let inv = argv::remove(&self.name)?;
            let result = self.lifecycle_cli(inv, ctx).await.map(|_| ());
            self.set_state(State::Idle);
            result
        }
        .await;
        self.finish(
            ctx,
            AuditAction::WorkspaceDestroy,
            &target,
            true,
            None,
            result,
        )
    }
}

/// Remove containers created by craft (`craft.managed=true`), or only those
/// of one executor (`craft.executor=<id>`), for example after a daemon crash.
/// Returns the removed container ids.
///
/// `cli` is the docker-compatible binary. The CLI inherits only the default
/// client environment variables.
///
/// # Errors
/// `Backend` when the runtime fails; `Spawn` when `cli` cannot be started.
pub async fn cleanup_orphans(cli: &str, executor_id: Option<&ExecutorId>) -> Result<Vec<String>> {
    let names: Vec<String> = config::DEFAULT_CLIENT_ENV
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let run = |args: Vec<String>| {
        let request = RunRequest {
            program: cli.to_owned(),
            args,
            env: client_env(&names),
            cwd: None,
            stdin: None,
            timeout: Some(LIFECYCLE_TIMEOUT),
            max_output: 1024 * 1024,
            kill_grace: Duration::from_secs(2),
        };
        async move {
            let started = Instant::now();
            let out = run_command(request, &ExecContext::new()).await?;
            if out.success() {
                Ok(out.stdout)
            } else {
                Err(ExecutionError::Backend(format!(
                    "{cli} exited with {:?} after {:?}: {}",
                    out.exit_code,
                    started.elapsed(),
                    out.stderr.trim().chars().take(300).collect::<String>()
                )))
            }
        }
    };
    let listing = run(argv::list_orphans(executor_id).args).await?;
    let ids: Vec<String> = listing.split_whitespace().map(str::to_owned).collect();
    if ids.is_empty() {
        return Ok(ids);
    }
    run(argv::remove_many(&ids)?.args).await?;
    Ok(ids)
}
