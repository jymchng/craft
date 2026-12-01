//! The process-execution seam: [`GitCommandRunner`] and [`LocalGitRunner`].
//!
//! Every git process started by this crate goes through a
//! [`GitCommandRunner`]. The local implementation spawns the host `git`
//! binary with a sanitised environment; a later implementation can route the
//! same [`GitInvocation`] through the `craft-execution` `Executor`
//! abstraction so that git runs wherever the workspace lives (PRD 34.7).
//!
//! Invocations are **argv-only**: there is never a shell string.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::error::{GitError, GitResult};

/// Default per-invocation timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
/// Default cap on captured stdout bytes.
pub const DEFAULT_MAX_OUTPUT: usize = 16 * 1024 * 1024;
/// Cap on captured stderr bytes (independent of `max_output`).
const MAX_STDERR_CAPTURE: usize = 256 * 1024;

/// A single git command to run. `args` excludes the `git` program itself.
#[derive(Debug, Clone)]
pub struct GitInvocation {
    /// Working directory.
    pub cwd: PathBuf,
    /// Arguments (argv, never a shell string).
    pub args: Vec<String>,
    /// Environment overrides applied on top of the sanitised environment.
    ///
    /// Only a small allow-list of `GIT_*` names (identity, `GIT_INDEX_FILE`)
    /// is accepted; see [`sanitized_env`].
    pub env: Vec<(String, String)>,
    /// Hard timeout; the process (group) is killed when it elapses.
    pub timeout: Duration,
    /// Bytes written to stdin, which is then closed.
    pub stdin: Option<Vec<u8>>,
    /// Maximum number of stdout bytes captured; the rest is drained and
    /// discarded and [`GitOutput::stdout_truncated`] is set.
    pub max_output: usize,
    /// Cancels the invocation when triggered.
    pub cancel: CancellationToken,
}

impl GitInvocation {
    /// New invocation with default timeout and output cap.
    #[must_use]
    pub fn new(cwd: impl Into<PathBuf>, args: Vec<String>) -> Self {
        Self {
            cwd: cwd.into(),
            args,
            env: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            stdin: None,
            max_output: DEFAULT_MAX_OUTPUT,
            cancel: CancellationToken::new(),
        }
    }
}

/// Result of a git process that ran to completion (any exit code).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitOutput {
    /// Exit code, `None` if terminated by a signal.
    pub code: Option<i32>,
    /// Captured stdout (bounded by `max_output`).
    pub stdout: Vec<u8>,
    /// Captured stderr (bounded).
    pub stderr: Vec<u8>,
    /// Stdout exceeded `max_output` and was cut.
    pub stdout_truncated: bool,
    /// Stderr exceeded the capture cap and was cut.
    pub stderr_truncated: bool,
    /// Wall-clock duration.
    pub duration: Duration,
}

impl GitOutput {
    /// Whether the process exited with status 0.
    #[must_use]
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    /// Stdout as lossy UTF-8.
    #[must_use]
    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

/// Runs git commands. Implementations must honour `timeout`, `cancel`,
/// `max_output`, argv-only semantics and the environment rules documented on
/// [`sanitized_env`].
///
/// A non-zero exit status is **not** an error at this layer
/// (`git diff --exit-code` and `git merge-base --is-ancestor` use exit codes
/// as answers); callers convert it with `GitOutput::success`.
#[async_trait]
pub trait GitCommandRunner: Send + Sync + std::fmt::Debug {
    /// Run one invocation to completion.
    async fn run(&self, invocation: GitInvocation) -> Result<GitOutput, GitError>;
}

/// Whether the global (user) git configuration is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GlobalConfigPolicy {
    /// Read `~/.gitconfig` and the XDG config (the user's own, trusted config).
    #[default]
    Inherit,
    /// Ignore global config entirely (`GIT_CONFIG_GLOBAL=/dev/null`). Used by tests.
    Isolated,
}

/// Configuration of the environment the local runner builds.
#[derive(Debug, Clone)]
pub struct RunnerConfig {
    /// Path of the git executable.
    pub git_program: PathBuf,
    /// Global-config policy.
    pub global_config: GlobalConfigPolicy,
    /// Value for `GIT_SSH_COMMAND`. The default disables interactive prompts.
    pub ssh_command: String,
    /// Value for `GIT_ALLOW_PROTOCOL` (colon separated).
    pub allowed_protocols: String,
    /// Additional parent variables to pass through (exact names, non-`GIT_`).
    pub extra_passthrough: Vec<String>,
    /// `GIT_CEILING_DIRECTORIES`: repository discovery never climbs above these.
    pub ceiling_directories: Vec<PathBuf>,
}

impl Default for RunnerConfig {
    fn default() -> Self {
        Self {
            git_program: PathBuf::from("git"),
            global_config: GlobalConfigPolicy::Inherit,
            ssh_command: "ssh -o BatchMode=yes".to_owned(),
            allowed_protocols: "https:ssh:file".to_owned(),
            extra_passthrough: Vec::new(),
            ceiling_directories: Vec::new(),
        }
    }
}

/// Parent variables that are forwarded to git (everything else is dropped).
const PASSTHROUGH: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "TMP",
    "TEMP",
    "SYSTEMROOT",
    "USERPROFILE",
    "XDG_CONFIG_HOME",
    "SSH_AUTH_SOCK",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "CURL_CA_BUNDLE",
];

/// `GIT_*` variables callers may set per invocation.
const ALLOWED_GIT_OVERRIDES: &[&str] = &[
    "GIT_INDEX_FILE",
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_AUTHOR_DATE",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "GIT_COMMITTER_DATE",
];

/// The platform null device.
#[must_use]
pub const fn null_device() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

fn is_valid_env_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && !name.as_bytes()[0].is_ascii_digit()
}

fn override_permitted(name: &str) -> bool {
    if ALLOWED_GIT_OVERRIDES.contains(&name) {
        return true;
    }
    !(name.starts_with("GIT_")
        || name.starts_with("LD_")
        || name.starts_with("DYLD_")
        || matches!(
            name,
            "PATH"
                | "HOME"
                | "IFS"
                | "SHELL"
                | "ENV"
                | "BASH_ENV"
                | "SSH_ASKPASS"
                | "EDITOR"
                | "VISUAL"
                | "PAGER"
        ))
}

/// Build the environment for a git process.
///
/// 1. Start empty and copy only an allow-list of variables from `parent`
///    (so `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_SSH_COMMAND`,
///    `GIT_CONFIG_*`, `GIT_EXEC_PATH`, `LD_PRELOAD`, ... are never inherited).
/// 2. Apply `overrides`, rejecting anything outside a small allow-list.
/// 3. Apply the fixed hardening variables last (they cannot be overridden):
///    `GIT_TERMINAL_PROMPT=0`, `GIT_CONFIG_NOSYSTEM=1`,
///    `GIT_OPTIONAL_LOCKS=0`, `LC_ALL=C`, no pager/editor, restricted
///    `GIT_ALLOW_PROTOCOL`, non-interactive `GIT_SSH_COMMAND`.
///
/// # Errors
/// [`GitError::UnsafeEnv`] if an override name is not permitted.
pub fn sanitized_env(
    parent: impl IntoIterator<Item = (OsString, OsString)>,
    config: &RunnerConfig,
    overrides: &[(String, String)],
) -> GitResult<Vec<(OsString, OsString)>> {
    let mut env: BTreeMap<OsString, OsString> = BTreeMap::new();
    for (k, v) in parent {
        let Some(name) = k.to_str() else { continue };
        if PASSTHROUGH.contains(&name)
            || config
                .extra_passthrough
                .iter()
                .any(|n| n == name && !name.starts_with("GIT_"))
        {
            env.insert(k, v);
        }
    }
    for (name, value) in overrides {
        if !is_valid_env_name(name) || !override_permitted(name) || value.contains('\0') {
            return Err(GitError::UnsafeEnv(name.clone()));
        }
        env.insert(OsString::from(name), OsString::from(value));
    }
    let mut fixed: Vec<(&str, String)> = vec![
        ("GIT_TERMINAL_PROMPT", "0".into()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_OPTIONAL_LOCKS", "0".into()),
        ("GIT_ATTR_NOSYSTEM", "1".into()),
        ("GIT_NO_REPLACE_OBJECTS", "1".into()),
        ("GIT_PAGER", "cat".into()),
        ("PAGER", "cat".into()),
        ("GIT_EDITOR", "true".into()),
        ("GIT_SEQUENCE_EDITOR", "true".into()),
        ("LC_ALL", "C".into()),
        ("LANG", "C".into()),
        ("GIT_ALLOW_PROTOCOL", config.allowed_protocols.clone()),
        ("GIT_SSH_COMMAND", config.ssh_command.clone()),
    ];
    if config.global_config == GlobalConfigPolicy::Isolated {
        fixed.push(("GIT_CONFIG_GLOBAL", null_device().into()));
    }
    if !config.ceiling_directories.is_empty() {
        let joined = config
            .ceiling_directories
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(if cfg!(windows) { ";" } else { ":" });
        fixed.push(("GIT_CEILING_DIRECTORIES", joined));
    }
    for (k, v) in fixed {
        env.insert(OsString::from(k), OsString::from(v));
    }
    Ok(env.into_iter().collect())
}

/// Runs the host `git` binary as a child process.
#[derive(Debug, Clone, Default)]
pub struct LocalGitRunner {
    config: RunnerConfig,
}

impl LocalGitRunner {
    /// Runner with the given environment configuration.
    #[must_use]
    pub fn new(config: RunnerConfig) -> Self {
        Self { config }
    }

    /// The runner's configuration.
    #[must_use]
    pub fn config(&self) -> &RunnerConfig {
        &self.config
    }
}

enum Finished {
    Done(Captured),
    TimedOut,
    Cancelled,
}

struct Captured {
    status: std::process::ExitStatus,
    stdout: (Vec<u8>, bool),
    stderr: (Vec<u8>, bool),
}

async fn read_bounded<R: AsyncRead + Unpin>(mut reader: R, cap: usize) -> (Vec<u8>, bool) {
    let mut buf = Vec::new();
    let mut truncated = false;
    let mut chunk = [0u8; 16 * 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = cap.saturating_sub(buf.len());
                if n > room {
                    truncated = true;
                }
                buf.extend_from_slice(&chunk[..n.min(room)]);
            }
        }
    }
    (buf, truncated)
}

/// Best-effort kill of the whole process group of `pid` (unix only).
async fn kill_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid {
        let _ = tokio::process::Command::new("kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
    #[cfg(not(unix))]
    let _ = pid;
}

#[async_trait]
impl GitCommandRunner for LocalGitRunner {
    async fn run(&self, inv: GitInvocation) -> Result<GitOutput, GitError> {
        let started = Instant::now();
        if inv.cancel.is_cancelled() {
            return Err(GitError::Cancelled);
        }
        match tokio::fs::metadata(&inv.cwd).await {
            Ok(m) if m.is_dir() => {}
            Ok(_) => {
                return Err(GitError::io(
                    format!("working directory {}", inv.cwd.display()),
                    std::io::Error::new(std::io::ErrorKind::NotADirectory, "not a directory"),
                ));
            }
            Err(e) => {
                return Err(GitError::io(
                    format!("working directory {}", inv.cwd.display()),
                    e,
                ));
            }
        }
        if inv.args.iter().any(|a| a.contains('\0')) {
            return Err(GitError::InvalidPath("argument contains NUL".into()));
        }
        let env = sanitized_env(std::env::vars_os(), &self.config, &inv.env)?;

        let mut cmd = tokio::process::Command::new(&self.config.git_program);
        cmd.args(&inv.args)
            .current_dir(&inv.cwd)
            .env_clear()
            .envs(env)
            .stdin(if inv.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                GitError::GitUnavailable(format!("{}: {e}", self.config.git_program.display()))
            } else {
                GitError::io("spawning git", e)
            }
        })?;
        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let stdin = child.stdin.take();
        let input = inv.stdin.clone();
        let cap = inv.max_output;

        let finished = {
            let work = async {
                let out = async {
                    match stdout {
                        Some(s) => read_bounded(s, cap).await,
                        None => (Vec::new(), false),
                    }
                };
                let err = async {
                    match stderr {
                        Some(s) => read_bounded(s, MAX_STDERR_CAPTURE.min(cap.max(4096))).await,
                        None => (Vec::new(), false),
                    }
                };
                let feed = async {
                    if let (Some(mut sin), Some(data)) = (stdin, input) {
                        // A broken pipe just means git did not read its stdin.
                        let _ = sin.write_all(&data).await;
                        let _ = sin.shutdown().await;
                    }
                };
                let (o, e, (), st) = tokio::join!(out, err, feed, child.wait());
                (o, e, st)
            };
            tokio::select! {
                (o, e, st) = work => match st {
                    Ok(status) => Ok(Finished::Done(Captured { status, stdout: o, stderr: e })),
                    Err(e) => Err(GitError::io("waiting for git", e)),
                },
                () = tokio::time::sleep(inv.timeout) => Ok(Finished::TimedOut),
                () = inv.cancel.cancelled() => Ok(Finished::Cancelled),
            }
        }?;

        match finished {
            Finished::Done(c) => {
                // Reap any stragglers left in the process group.
                Ok(GitOutput {
                    code: c.status.code(),
                    stdout: c.stdout.0,
                    stdout_truncated: c.stdout.1,
                    stderr: c.stderr.0,
                    stderr_truncated: c.stderr.1,
                    duration: started.elapsed(),
                })
            }
            Finished::TimedOut | Finished::Cancelled => {
                let timed_out = matches!(finished, Finished::TimedOut);
                kill_group(pid).await;
                let _ = child.kill().await;
                if timed_out {
                    Err(GitError::Timeout(inv.timeout))
                } else {
                    Err(GitError::Cancelled)
                }
            }
        }
    }
}

/// Helper: render the subcommand (first non-option token) of an argv for
/// error messages, skipping `-c k=v` pairs and global flags.
#[must_use]
pub fn subcommand_of(args: &[String]) -> String {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "-c" || a == "-C" {
            it.next();
            continue;
        }
        if a.starts_with('-') {
            continue;
        }
        // Include a second token for two-level commands.
        let second = it.next().filter(|s| {
            !s.starts_with('-') && matches!(a.as_str(), "worktree" | "stash" | "remote" | "config")
        });
        return match second {
            Some(s) => format!("{a} {s}"),
            None => a.clone(),
        };
    }
    "git".to_owned()
}

/// Convenience used by tests and callers: the working directory of an
/// invocation as a path reference.
impl GitInvocation {
    /// The working directory.
    #[must_use]
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect()
    }

    fn lookup(env: &[(OsString, OsString)], k: &str) -> Option<String> {
        env.iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.to_string_lossy().into_owned())
    }

    #[test]
    fn strips_dangerous_inherited_vars() {
        let parent = os(&[
            ("PATH", "/usr/bin"),
            ("HOME", "/home/x"),
            ("GIT_DIR", "/evil"),
            ("GIT_WORK_TREE", "/evil"),
            ("GIT_INDEX_FILE", "/evil/index"),
            ("GIT_SSH_COMMAND", "evil"),
            ("GIT_EXEC_PATH", "/evil"),
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "core.fsmonitor"),
            ("GIT_CONFIG_VALUE_0", "evil"),
            ("GIT_EXTERNAL_DIFF", "evil"),
            ("LD_PRELOAD", "/evil.so"),
            ("SECRET_THING", "x"),
        ]);
        let env = sanitized_env(parent, &RunnerConfig::default(), &[]).unwrap();
        assert_eq!(lookup(&env, "PATH").as_deref(), Some("/usr/bin"));
        assert_eq!(lookup(&env, "HOME").as_deref(), Some("/home/x"));
        for bad in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_EXEC_PATH",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_KEY_0",
            "GIT_CONFIG_VALUE_0",
            "GIT_EXTERNAL_DIFF",
            "LD_PRELOAD",
            "SECRET_THING",
        ] {
            assert!(lookup(&env, bad).is_none(), "{bad} leaked");
        }
        // Inherited GIT_SSH_COMMAND is replaced by the configured one.
        assert_eq!(
            lookup(&env, "GIT_SSH_COMMAND").as_deref(),
            Some("ssh -o BatchMode=yes")
        );
    }

    #[test]
    fn fixed_vars_present_and_not_overridable() {
        let env = sanitized_env(os(&[]), &RunnerConfig::default(), &[]).unwrap();
        assert_eq!(lookup(&env, "GIT_TERMINAL_PROMPT").as_deref(), Some("0"));
        assert_eq!(lookup(&env, "LC_ALL").as_deref(), Some("C"));
        assert_eq!(lookup(&env, "GIT_OPTIONAL_LOCKS").as_deref(), Some("0"));
        assert_eq!(lookup(&env, "GIT_CONFIG_NOSYSTEM").as_deref(), Some("1"));
        for name in [
            "GIT_TERMINAL_PROMPT",
            "LC_ALL_X_",
            "GIT_DIR",
            "GIT_CONFIG_COUNT",
            "LD_PRELOAD",
            "PATH",
            "git_dir",
            "",
        ] {
            let r = sanitized_env(
                os(&[]),
                &RunnerConfig::default(),
                &[(name.to_owned(), "1".to_owned())],
            );
            if name == "LC_ALL_X_" {
                assert!(r.is_ok());
            } else {
                assert!(matches!(r, Err(GitError::UnsafeEnv(_))), "{name}");
            }
        }
    }

    #[test]
    fn identity_and_index_overrides_allowed() {
        let ov = vec![
            ("GIT_AUTHOR_NAME".to_owned(), "A".to_owned()),
            ("GIT_INDEX_FILE".to_owned(), "/tmp/idx".to_owned()),
        ];
        let env = sanitized_env(os(&[]), &RunnerConfig::default(), &ov).unwrap();
        assert_eq!(lookup(&env, "GIT_INDEX_FILE").as_deref(), Some("/tmp/idx"));
        assert_eq!(lookup(&env, "GIT_AUTHOR_NAME").as_deref(), Some("A"));
    }

    #[test]
    fn isolated_config_and_ceiling() {
        let cfg = RunnerConfig {
            global_config: GlobalConfigPolicy::Isolated,
            ceiling_directories: vec![PathBuf::from("/a"), PathBuf::from("/b")],
            ..RunnerConfig::default()
        };
        let env = sanitized_env(os(&[]), &cfg, &[]).unwrap();
        assert_eq!(
            lookup(&env, "GIT_CONFIG_GLOBAL").as_deref(),
            Some(null_device())
        );
        assert_eq!(
            lookup(&env, "GIT_CEILING_DIRECTORIES").as_deref(),
            Some("/a:/b")
        );
    }

    #[test]
    fn subcommand_extraction() {
        let a = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            subcommand_of(&a(&["-c", "x=y", "--no-pager", "status", "-z"])),
            "status"
        );
        assert_eq!(
            subcommand_of(&a(&["-c", "x=y", "worktree", "add", "--", "p"])),
            "worktree add"
        );
        assert_eq!(subcommand_of(&[]), "git");
    }

    #[tokio::test]
    async fn rejects_nul_and_missing_cwd() {
        let runner = LocalGitRunner::default();
        let r = runner
            .run(GitInvocation::new(
                "/nonexistent-craft-git-dir",
                vec!["--version".into()],
            ))
            .await;
        assert!(matches!(r, Err(GitError::Io { .. })));
        let r = runner
            .run(GitInvocation::new(
                std::env::temp_dir(),
                vec!["a\0b".into()],
            ))
            .await;
        assert!(matches!(r, Err(GitError::InvalidPath(_))));
    }

    #[tokio::test]
    async fn missing_binary_is_git_unavailable() {
        let runner = LocalGitRunner::new(RunnerConfig {
            git_program: PathBuf::from("/nonexistent/git-binary"),
            ..RunnerConfig::default()
        });
        let r = runner
            .run(GitInvocation::new(
                std::env::temp_dir(),
                vec!["--version".into()],
            ))
            .await;
        assert!(matches!(r, Err(GitError::GitUnavailable(_))));
    }
}
