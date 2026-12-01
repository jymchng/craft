//! [`SshExecutor`]: command execution and file operations on a remote host
//! through the system `ssh` binary.
//!
//! # What is supported
//!
//! | Capability | Status |
//! |---|---|
//! | commands | yes (`ssh host <quoted command>`, bounded output, timeout, cancellation) |
//! | files | yes (read, atomic write, list, stat, remove, mkdir through fixed helper scripts) |
//! | processes (long-running, re-attachable) | **`Unsupported`** |
//! | workspaces (provision/destroy) | **`Unsupported`** |
//! | snapshots | **`Unsupported`** |
//! | PTY | no (`-t` is never passed; PTY is a distinct capability) |
//!
//! # Honest limits
//!
//! * **Not tested against a live host.** The test suite covers argument
//!   construction, quoting (round-tripped through a real local POSIX shell),
//!   validation and capability reporting. No test connects to a real SSH
//!   server; behaviour of the remote helper scripts on specific remote
//!   systems is unverified.
//! * **Not a sandbox.** Remote commands run as the remote user with that
//!   user's full privileges. The roots confine `cwd` and file operations only.
//! * **No reliable remote process-tree kill.** Timeout and cancellation kill
//!   the *local* `ssh` client (its process group). Without a PTY, `sshd` does
//!   not signal the remote command; it normally ends on its next write
//!   (`SIGPIPE`) or when it notices the closed channel, but a quiet remote
//!   process may keep running. `process_tree_kill` is therefore `false`.
//! * **Exit status 255** is `ssh`'s own failure code (connection refused, host
//!   key verification failed, ...). It is indistinguishable from a remote
//!   command that exits 255; command output is returned as is.
//! * **Environment values travel in the remote command line** and are visible
//!   to other users of the remote host through `ps`. Secret-looking variables
//!   are only forwarded when the [`ExecutionPolicy`] explicitly grants them.
//! * **TOCTOU.** File paths are checked lexically, then resolved on the
//!   remote with `realpath -m`, then the operation runs in a *separate*
//!   `ssh` call. A process on the remote that can modify the workspace
//!   between the calls (for example by swapping a directory for a symlink)
//!   can defeat the containment check. Use the container executor when the
//!   workspace content is untrusted.
//! * **Two round trips per file operation** (resolve, then act), plus one
//!   per executor to resolve the roots. Connection multiplexing
//!   (`ControlMaster`) is not configured here; configure it in the user's
//!   `ssh_config` if latency matters.
//! * The remote needs a POSIX login shell and `realpath -m`, `od`, `find`,
//!   `stat -c`, `mktemp`, `head -c` (GNU coreutils or BusyBox; stock macOS
//!   `realpath` lacks `-m`).
//! * Host keys are verified strictly (`StrictHostKeyChecking=yes`): the host
//!   must already be in `known_hosts` (or the configured file); craft never
//!   auto-accepts keys. Authentication is non-interactive (`BatchMode=yes`):
//!   key or agent only.
//!
//! # Example (argument construction only; no connection is made)
//!
//! ```
//! use std::path::PathBuf;
//! use craft_execution::remote::{SshConfig, argv};
//!
//! let mut config = SshConfig::new("build.example.org", [PathBuf::from("/srv/ws")]);
//! config.user = Some("deploy".into());
//! let args = argv::ssh_args(&config, "cd '/srv/ws' && exec env -- 'ls'").unwrap();
//! assert!(args.contains(&"BatchMode=yes".to_owned()));
//! assert_eq!(args[args.len() - 3], "--");
//! assert_eq!(args[args.len() - 2], "deploy@build.example.org");
//! ```

pub mod argv;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::ids::ExecutorId;
use tokio::sync::{OnceCell, Semaphore};

use crate::error::{ExecutionError, PathDenial, Result};
use crate::executor::{
    CommandExecutor, CommandOutput, CommandSpec, DirEntryInfo, DirListing, ExecContext, Executor,
    ExecutorCapabilities, ExecutorKind, FileKind, FileStat, FileSystem, ListOptions, Termination,
    WriteOptions, WriteOutcome,
};
use crate::policy::{
    AccessKind, AuditAction, AuditDraft, AuditOutcome, ExecutionPolicy, SensitivePaths,
};
use crate::runner::{RunRequest, run_command};

use self::argv::{
    EXIT_EXISTS, EXIT_IS_DIR, EXIT_NOT_FOUND, EXIT_TOO_LARGE, EXIT_WRONG_TYPE, SCRIPT_LIST,
    SCRIPT_MKDIR, SCRIPT_READ, SCRIPT_REALPATH, SCRIPT_REMOVE, SCRIPT_STAT, SCRIPT_WRITE,
};

/// Maximum directory depth of a recursive listing.
const MAX_LIST_DEPTH: u32 = 32;
/// Longest piece of remote stderr included in an error message.
const MAX_STDERR_IN_ERROR: usize = 500;

/// Connection and confinement settings for an [`SshExecutor`].
///
/// No credential material lives here: `identity_file` is a *path* to a private
/// key that the `ssh` client reads itself, and agent authentication goes
/// through `SSH_AUTH_SOCK`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshConfig {
    /// The `ssh` client binary (default `ssh`, resolved through `PATH`).
    pub ssh_binary: PathBuf,
    /// Destination host (name, IPv4 or IPv6 literal).
    pub host: String,
    /// Remote user; `None` uses the client's default.
    pub user: Option<String>,
    /// Remote port; `None` uses the client's default.
    pub port: Option<u16>,
    /// Absolute path of a private key file (`-i`, with `IdentitiesOnly=yes`).
    pub identity_file: Option<PathBuf>,
    /// Absolute path of an alternative `known_hosts` file.
    pub known_hosts_file: Option<PathBuf>,
    /// TCP connect timeout (`ConnectTimeout`, whole seconds, at least 1).
    pub connect_timeout: Duration,
    /// Absolute remote workspace roots. Non-empty; the first is the default
    /// working directory and the base for relative paths.
    pub remote_roots: Vec<PathBuf>,
    /// Names of local environment variables forwarded to the `ssh` client
    /// process (everything else is cleared).
    pub client_env_passthrough: Vec<String>,
}

impl SshConfig {
    /// A configuration for `host` confined to `remote_roots`, with defaults
    /// for everything else.
    #[must_use]
    pub fn new(host: impl Into<String>, remote_roots: impl IntoIterator<Item = PathBuf>) -> Self {
        Self {
            ssh_binary: PathBuf::from("ssh"),
            host: host.into(),
            user: None,
            port: None,
            identity_file: None,
            known_hosts_file: None,
            connect_timeout: Duration::from_secs(10),
            remote_roots: remote_roots.into_iter().collect(),
            client_env_passthrough: argv::DEFAULT_CLIENT_ENV
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
        }
    }

    /// The `[user@]host` destination argument.
    #[must_use]
    pub fn destination(&self) -> String {
        match &self.user {
            Some(user) => format!("{user}@{}", self.host),
            None => self.host.clone(),
        }
    }

    /// Validate every field.
    ///
    /// # Errors
    /// `InvalidInput` naming the offending field.
    pub fn validate(&self) -> Result<()> {
        argv::validate_host(&self.host)?;
        if let Some(user) = &self.user {
            argv::validate_user(user)?;
        }
        if self.port == Some(0) {
            return Err(ExecutionError::InvalidInput(
                "ssh port must not be 0".into(),
            ));
        }
        if self.ssh_binary.as_os_str().is_empty() {
            return Err(ExecutionError::InvalidInput("ssh binary is empty".into()));
        }
        if let Some(path) = &self.known_hosts_file {
            argv::validate_option_path("known_hosts_file", path)?;
        }
        if let Some(path) = &self.identity_file {
            argv::validate_option_path("identity_file", path)?;
        }
        for name in &self.client_env_passthrough {
            if !argv::is_valid_env_name(name) {
                return Err(ExecutionError::InvalidInput(format!(
                    "invalid client environment name `{}`",
                    name.escape_debug()
                )));
            }
        }
        self.normalized_roots().map(|_| ())
    }

    /// The configured roots as normalised absolute remote paths.
    ///
    /// # Errors
    /// `InvalidInput` when there are no roots or a root is relative or escapes.
    pub fn normalized_roots(&self) -> Result<Vec<String>> {
        if self.remote_roots.is_empty() {
            return Err(ExecutionError::InvalidInput(
                "at least one remote root is required".into(),
            ));
        }
        let mut roots = Vec::new();
        for root in &self.remote_roots {
            let text = root.to_str().ok_or_else(|| {
                ExecutionError::InvalidInput("remote root is not valid UTF-8".into())
            })?;
            if !text.starts_with('/') {
                return Err(ExecutionError::InvalidInput(format!(
                    "remote root `{text}` must be an absolute path"
                )));
            }
            let normalized = argv::normalize_remote_path(text, "/").map_err(|_| {
                ExecutionError::InvalidInput(format!("remote root `{text}` is invalid"))
            })?;
            if !roots.contains(&normalized) {
                roots.push(normalized);
            }
        }
        Ok(roots)
    }

    /// The environment given to the local `ssh` process.
    #[must_use]
    pub fn client_env(&self) -> BTreeMap<String, String> {
        self.client_env_passthrough
            .iter()
            .filter_map(|name| {
                let value = std::env::var_os(name)?.into_string().ok()?;
                Some((name.clone(), value))
            })
            .collect()
    }
}

/// Executes commands and file operations on a remote host over `ssh`.
///
/// See the [module documentation](self) for capabilities and limits.
#[derive(Debug)]
pub struct SshExecutor {
    id: ExecutorId,
    config: SshConfig,
    policy: Arc<ExecutionPolicy>,
    sensitive: SensitivePaths,
    permits: Arc<Semaphore>,
    /// Configured roots, lexically normalised.
    roots: Vec<String>,
    /// Roots after remote symlink resolution; resolved on first use.
    resolved_roots: OnceCell<Vec<String>>,
}

fn denied(shown: &str, reason: PathDenial) -> ExecutionError {
    ExecutionError::PathDenied {
        path: shown.to_owned(),
        reason,
    }
}

fn best_root<'a>(roots: &'a [String], path: &str) -> Option<&'a String> {
    roots
        .iter()
        .filter(|r| argv::path_within(path, r))
        .max_by_key(|r| r.len())
}

fn join_remote(parent: &str, name: &str) -> String {
    if parent == "/" {
        format!("/{name}")
    } else {
        format!("{parent}/{name}")
    }
}

impl SshExecutor {
    /// Create an executor.
    ///
    /// `policy` supplies limits, environment filtering, redaction and audit.
    /// Its *local* path roots are not used for remote paths (those come from
    /// [`SshConfig::remote_roots`]).
    ///
    /// # Errors
    /// Validation failures from [`SshConfig::validate`].
    pub fn new(config: SshConfig, policy: Arc<ExecutionPolicy>) -> Result<Self> {
        Self::with_id(ExecutorId::new(), config, policy)
    }

    /// Create an executor with a specific identity.
    ///
    /// # Errors
    /// Validation failures from [`SshConfig::validate`].
    pub fn with_id(
        id: ExecutorId,
        config: SshConfig,
        policy: Arc<ExecutionPolicy>,
    ) -> Result<Self> {
        config.validate()?;
        let roots = config.normalized_roots()?;
        let permits = Arc::new(Semaphore::new(policy.limits().max_concurrent_processes));
        Ok(Self {
            id,
            config,
            policy,
            sensitive: SensitivePaths::defaults(),
            permits,
            roots,
            resolved_roots: OnceCell::new(),
        })
    }

    /// Replace the sensitive-path denylist (defaults to
    /// [`SensitivePaths::defaults`]).
    #[must_use]
    pub fn with_sensitive_paths(mut self, sensitive: SensitivePaths) -> Self {
        self.sensitive = sensitive;
        self
    }

    /// The connection settings.
    #[must_use]
    pub const fn config(&self) -> &SshConfig {
        &self.config
    }

    fn quiet(ctx: &ExecContext) -> ExecContext {
        ExecContext {
            cancel: ctx.cancel.clone(),
            actor: ctx.actor.clone(),
            output: None,
        }
    }

    fn check_cancelled(ctx: &ExecContext) -> Result<()> {
        if ctx.cancel.is_cancelled() {
            Err(ExecutionError::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Run one `ssh` invocation through the shared runner.
    async fn ssh_run(
        &self,
        remote_command: &str,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
        max_output: usize,
        ctx: &ExecContext,
    ) -> Result<CommandOutput> {
        let args = argv::ssh_args(&self.config, remote_command)?;
        run_command(
            RunRequest {
                program: self.config.ssh_binary.to_string_lossy().into_owned(),
                args,
                env: self.config.client_env(),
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

    /// Run a fixed helper script with positional arguments.
    async fn helper(
        &self,
        script: &str,
        args: &[&str],
        stdin: Option<Vec<u8>>,
        max_output: usize,
        ctx: &ExecContext,
    ) -> Result<CommandOutput> {
        let command = argv::compose_helper_command(script, args)?;
        let out = self
            .ssh_run(
                &command,
                stdin,
                self.policy.limits().default_timeout,
                max_output,
                &Self::quiet(ctx),
            )
            .await?;
        match out.termination {
            Termination::Exited => Ok(out),
            Termination::TimedOut => Err(ExecutionError::TimedOut),
            Termination::Cancelled => Err(ExecutionError::Cancelled),
        }
    }

    /// Map a helper's exit status to an error.
    fn check(&self, out: &CommandOutput, shown: &str) -> Result<()> {
        match out.exit_code {
            Some(0) => Ok(()),
            Some(EXIT_NOT_FOUND) => Err(ExecutionError::NotFound {
                path: shown.to_owned(),
            }),
            Some(EXIT_EXISTS) => Err(ExecutionError::AlreadyExists {
                path: shown.to_owned(),
            }),
            Some(EXIT_IS_DIR) => Err(ExecutionError::InvalidInput(format!(
                "`{shown}` is a directory"
            ))),
            Some(EXIT_WRONG_TYPE) => Err(ExecutionError::InvalidInput(format!(
                "`{shown}` has the wrong file type for this operation"
            ))),
            other => {
                let mut stderr: String = self.policy.redact(out.stderr.trim());
                if stderr.len() > MAX_STDERR_IN_ERROR {
                    let mut end = MAX_STDERR_IN_ERROR;
                    while !stderr.is_char_boundary(end) {
                        end -= 1;
                    }
                    stderr.truncate(end);
                    stderr.push_str("...");
                }
                let who = if other == Some(255) {
                    "ssh connection failed"
                } else {
                    "remote helper failed"
                };
                Err(ExecutionError::Backend(match other {
                    Some(code) => format!("{who} (exit {code}): {stderr}"),
                    None => format!("{who} (terminated by signal): {stderr}"),
                }))
            }
        }
    }

    /// Resolve `path` on the remote with `realpath -m`.
    async fn remote_realpath(&self, path: &str, ctx: &ExecContext) -> Result<String> {
        let out = self
            .helper(SCRIPT_REALPATH, &[path], None, 16 * 1024, ctx)
            .await?;
        self.check(&out, path)?;
        let line = out.stdout.strip_suffix('\n').unwrap_or(&out.stdout);
        if !line.starts_with('/') || line.contains('\0') || line.contains('\n') {
            return Err(ExecutionError::Backend(
                "remote realpath returned an unusable path".to_owned(),
            ));
        }
        Ok(line.to_owned())
    }

    async fn resolved_roots(&self, ctx: &ExecContext) -> Result<&Vec<String>> {
        self.resolved_roots
            .get_or_try_init(|| async {
                let mut resolved = Vec::new();
                for root in &self.roots {
                    let real = self.remote_realpath(root, ctx).await?;
                    if !resolved.contains(&real) {
                        resolved.push(real);
                    }
                }
                Ok(resolved)
            })
            .await
    }

    /// Validate and resolve a remote path: lexical normalisation, containment
    /// in the configured roots and the sensitive denylist, then a remote
    /// `realpath -m` whose result must satisfy the same checks against the
    /// resolved roots.
    async fn resolve(
        &self,
        path: &Path,
        access: AccessKind,
        follow_final: bool,
        ctx: &ExecContext,
    ) -> Result<String> {
        let shown = path.display().to_string();
        let text = path
            .to_str()
            .ok_or_else(|| denied(&shown, PathDenial::Invalid))?;
        let lexical = argv::normalize_remote_path(text, &self.roots[0])
            .map_err(|reason| denied(&shown, reason))?;
        let write = access.is_write();
        let root = best_root(&self.roots, &lexical)
            .ok_or_else(|| denied(&shown, PathDenial::OutsideRoots))?;
        if self
            .sensitive
            .is_denied(Path::new(root), Path::new(&lexical), write)
        {
            return Err(denied(&shown, PathDenial::Sensitive));
        }
        if matches!(access, AccessKind::Remove) && self.roots.contains(&lexical) {
            return Err(denied(&shown, PathDenial::WorkspaceRoot));
        }

        let resolved = if follow_final {
            self.remote_realpath(&lexical, ctx).await?
        } else {
            let (parent, name) = argv::split_parent(&lexical)
                .ok_or_else(|| denied(&shown, PathDenial::WorkspaceRoot))?;
            join_remote(&self.remote_realpath(&parent, ctx).await?, &name)
        };

        let roots = self.resolved_roots(ctx).await?;
        let root =
            best_root(roots, &resolved).ok_or_else(|| denied(&shown, PathDenial::OutsideRoots))?;
        if matches!(access, AccessKind::Remove) && roots.contains(&resolved) {
            return Err(denied(&shown, PathDenial::WorkspaceRoot));
        }
        if self
            .sensitive
            .is_denied(Path::new(root), Path::new(&resolved), write)
        {
            return Err(denied(&shown, PathDenial::Sensitive));
        }
        Ok(resolved)
    }

    async fn resolve_audited(
        &self,
        ctx: &ExecContext,
        path: &Path,
        access: AccessKind,
        follow_final: bool,
        action: AuditAction,
    ) -> Result<String> {
        match self.resolve(path, access, follow_final, ctx).await {
            Ok(resolved) => Ok(resolved),
            Err(e) => Err(self.policy.audit_error(
                &self.id,
                &ctx.actor,
                action,
                &path.display().to_string(),
                e,
            )),
        }
    }

    fn finish_mutation<T>(
        &self,
        ctx: &ExecContext,
        action: AuditAction,
        path: &Path,
        detail: Option<String>,
        result: Result<T>,
    ) -> Result<T> {
        let target = format!("ssh://{}{}", self.config.destination(), path.display());
        match result {
            Ok(value) => {
                let mut draft = AuditDraft::new(action, target, AuditOutcome::Success);
                draft.detail = detail;
                self.policy.emit(&self.id, &ctx.actor, draft);
                Ok(value)
            }
            Err(e) => Err(self
                .policy
                .audit_error(&self.id, &ctx.actor, action, &target, e)),
        }
    }

    async fn run_user_command(
        &self,
        spec: &CommandSpec,
        ctx: &ExecContext,
        target: &str,
    ) -> Result<(CommandOutput, AuditDraft)> {
        self.policy.check_invocation(&spec.invocation)?;
        let cwd = match &spec.cwd {
            Some(cwd) => self.resolve(cwd, AccessKind::Cwd, true, ctx).await?,
            None => self.roots[0].clone(),
        };
        let built = self.policy.build_env(&spec.env);
        // Only variables the caller asked for travel to the remote; the
        // allow-listed *local* host variables stay local.
        let remote_env: BTreeMap<String, String> = built
            .vars
            .into_iter()
            .filter(|(name, _)| spec.env.contains_key(name))
            .collect();
        let command = argv::compose_remote_command(&cwd, &remote_env, &spec.invocation)?;
        let _slot = Arc::clone(&self.permits).try_acquire_owned().map_err(|_| {
            ExecutionError::LimitExceeded {
                limit: "max_concurrent_processes",
                max: self.policy.limits().max_concurrent_processes as u64,
            }
        })?;
        let output = self
            .ssh_run(
                &command,
                spec.stdin.clone(),
                self.policy.effective_timeout(spec.timeout),
                self.policy.effective_output_limit(spec.max_output_bytes),
                ctx,
            )
            .await?;
        let outcome = match output.termination {
            Termination::Exited => AuditOutcome::Success,
            Termination::TimedOut => AuditOutcome::TimedOut,
            Termination::Cancelled => AuditOutcome::Cancelled,
        };
        let mut draft = AuditDraft::new(AuditAction::Command, target.to_owned(), outcome);
        draft.cwd = Some(cwd);
        draft.env_names = remote_env.keys().cloned().collect();
        draft.env_stripped = built.stripped.iter().map(|(n, _)| n.clone()).collect();
        draft.detail = Some(match (output.exit_code, output.signal) {
            (Some(code), _) => format!("exit_code={code}"),
            (None, Some(sig)) => format!("signal={sig}"),
            (None, None) => "no exit status".to_owned(),
        });
        draft.duration = Some(output.duration);
        Ok((output, draft))
    }
}

#[async_trait]
impl Executor for SshExecutor {
    fn id(&self) -> &ExecutorId {
        &self.id
    }

    fn kind(&self) -> ExecutorKind {
        ExecutorKind::Remote
    }

    fn capabilities(&self) -> ExecutorCapabilities {
        ExecutorCapabilities {
            commands: true,
            files: true,
            processes: false,
            workspaces: false,
            snapshots: false,
            pipes: true,
            pty: false,
            // Killing the local ssh client does not reliably stop the remote
            // process tree (see the module documentation).
            process_tree_kill: false,
            survives_daemon_restart: false,
            resource_limits: false,
            network_policy: false,
            filesystem_isolation: false,
            sandboxed: false,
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
impl CommandExecutor for SshExecutor {
    async fn execute_command(&self, spec: CommandSpec, ctx: &ExecContext) -> Result<CommandOutput> {
        let target = format!(
            "ssh://{} {}",
            self.config.destination(),
            spec.invocation.display()
        );
        match self.run_user_command(&spec, ctx, &target).await {
            Ok((output, draft)) => {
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

#[async_trait]
impl FileSystem for SshExecutor {
    async fn read_file(
        &self,
        path: &Path,
        max_bytes: Option<u64>,
        ctx: &ExecContext,
    ) -> Result<Vec<u8>> {
        Self::check_cancelled(ctx)?;
        let shown = path.display().to_string();
        let resolved = self
            .resolve_audited(ctx, path, AccessKind::Read, true, AuditAction::ReadDenied)
            .await?;
        let cap = self.policy.limits().max_file_bytes;
        let limit = max_bytes.unwrap_or(cap).min(cap);
        let limit_text = limit.to_string();
        // Hex doubles the size; allow for it plus slack.
        let max_output = usize::try_from(limit)
            .unwrap_or(usize::MAX / 4)
            .saturating_mul(2)
            .saturating_add(64);
        let out = self
            .helper(
                SCRIPT_READ,
                &[&resolved, &limit_text],
                None,
                max_output,
                ctx,
            )
            .await?;
        if out.exit_code == Some(EXIT_TOO_LARGE) {
            return Err(ExecutionError::TooLarge {
                path: shown,
                size: out.stderr.trim().parse().unwrap_or(limit.saturating_add(1)),
                limit,
            });
        }
        self.check(&out, &shown)?;
        if out.truncated() {
            return Err(ExecutionError::TooLarge {
                path: shown,
                size: limit.saturating_add(1),
                limit,
            });
        }
        let data = argv::decode_hex(&out.stdout)?;
        if data.len() as u64 > limit {
            return Err(ExecutionError::TooLarge {
                path: shown,
                size: data.len() as u64,
                limit,
            });
        }
        Ok(data)
    }

    async fn write_file(
        &self,
        path: &Path,
        contents: &[u8],
        options: WriteOptions,
        ctx: &ExecContext,
    ) -> Result<WriteOutcome> {
        Self::check_cancelled(ctx)?;
        let shown = path.display().to_string();
        let resolved = self
            .resolve_audited(ctx, path, AccessKind::Write, true, AuditAction::FileWrite)
            .await?;
        let result = async {
            let out = self
                .helper(
                    SCRIPT_WRITE,
                    &[
                        &resolved,
                        if options.overwrite { "1" } else { "0" },
                        if options.create_parents { "1" } else { "0" },
                    ],
                    Some(contents.to_vec()),
                    4096,
                    ctx,
                )
                .await?;
            self.check(&out, &shown)?;
            Ok(WriteOutcome {
                bytes_written: contents.len() as u64,
                created: out.stdout.trim() == "created=1",
                path: PathBuf::from(&resolved),
            })
        }
        .await;
        let detail = result
            .as_ref()
            .ok()
            .map(|o| format!("bytes={} created={}", o.bytes_written, o.created));
        self.finish_mutation(ctx, AuditAction::FileWrite, path, detail, result)
    }

    async fn list_files(
        &self,
        path: &Path,
        options: ListOptions,
        ctx: &ExecContext,
    ) -> Result<DirListing> {
        Self::check_cancelled(ctx)?;
        let shown = path.display().to_string();
        let resolved = self
            .resolve_audited(ctx, path, AccessKind::List, true, AuditAction::ReadDenied)
            .await?;
        let depth = if options.recursive { MAX_LIST_DEPTH } else { 1 }.to_string();
        let out = self
            .helper(
                SCRIPT_LIST,
                &[&resolved, &depth],
                None,
                self.policy.limits().max_output_bytes,
                ctx,
            )
            .await?;
        self.check(&out, &shown)?;
        let roots = self.resolved_roots(ctx).await?;
        let root = best_root(roots, &resolved).cloned().unwrap_or_default();
        let mut lines: Vec<&str> = out.stdout.lines().collect();
        let mut truncated = out.stdout_truncated;
        if truncated {
            // The last line may be cut mid-way.
            lines.pop();
        }
        let prefix = format!("{}/", resolved.trim_end_matches('/'));
        let mut entries = Vec::new();
        for line in lines {
            let mut parts = line.splitn(3, '|');
            let (Some(kind), Some(size), Some(full)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Ok(size) = size.parse::<u64>() else {
                continue;
            };
            let Some(relative) = full.strip_prefix(&prefix) else {
                continue;
            };
            if relative.is_empty()
                || self
                    .sensitive
                    .is_denied(Path::new(&root), Path::new(full), false)
            {
                continue;
            }
            entries.push(DirEntryInfo {
                path: relative.to_owned(),
                kind: parse_kind(kind),
                size,
            });
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        if entries.len() > options.max_entries {
            entries.truncate(options.max_entries);
            truncated = true;
        }
        Ok(DirListing { entries, truncated })
    }

    async fn stat(&self, path: &Path, ctx: &ExecContext) -> Result<FileStat> {
        Self::check_cancelled(ctx)?;
        let shown = path.display().to_string();
        let resolved = self
            .resolve_audited(ctx, path, AccessKind::Read, true, AuditAction::ReadDenied)
            .await?;
        let out = self
            .helper(SCRIPT_STAT, &[&resolved], None, 4096, ctx)
            .await?;
        self.check(&out, &shown)?;
        let line = out.stdout.trim();
        let mut parts = line.splitn(4, '|');
        let (Some(kind), Some(size), Some(mtime), Some(mode)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(ExecutionError::Backend(
                "remote stat returned an unexpected format".to_owned(),
            ));
        };
        let size = size
            .parse()
            .map_err(|_| ExecutionError::Backend("remote stat: bad size".to_owned()))?;
        let mode = u32::from_str_radix(mode, 8)
            .map_err(|_| ExecutionError::Backend("remote stat: bad mode".to_owned()))?;
        Ok(FileStat {
            kind: parse_kind(kind),
            size,
            modified: mtime
                .parse::<i64>()
                .ok()
                .and_then(|secs| DateTime::<Utc>::from_timestamp(secs, 0)),
            readonly: mode & 0o222 == 0,
        })
    }

    async fn remove(&self, path: &Path, recursive: bool, ctx: &ExecContext) -> Result<()> {
        Self::check_cancelled(ctx)?;
        let shown = path.display().to_string();
        let resolved = self
            .resolve_audited(
                ctx,
                path,
                AccessKind::Remove,
                false,
                AuditAction::FileRemove,
            )
            .await?;
        let result = async {
            let out = self
                .helper(
                    SCRIPT_REMOVE,
                    &[&resolved, if recursive { "1" } else { "0" }],
                    None,
                    4096,
                    ctx,
                )
                .await?;
            self.check(&out, &shown)
        }
        .await;
        self.finish_mutation(
            ctx,
            AuditAction::FileRemove,
            path,
            Some(format!("recursive={recursive}")),
            result,
        )
    }

    async fn create_dir(&self, path: &Path, recursive: bool, ctx: &ExecContext) -> Result<()> {
        Self::check_cancelled(ctx)?;
        let shown = path.display().to_string();
        let resolved = self
            .resolve_audited(ctx, path, AccessKind::Write, true, AuditAction::DirCreate)
            .await?;
        let result = async {
            let out = self
                .helper(
                    SCRIPT_MKDIR,
                    &[&resolved, if recursive { "1" } else { "0" }],
                    None,
                    4096,
                    ctx,
                )
                .await?;
            self.check(&out, &shown)
        }
        .await;
        self.finish_mutation(ctx, AuditAction::DirCreate, path, None, result)
    }
}
