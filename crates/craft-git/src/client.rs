//! [`GitClient`]: the hardened front door every git invocation passes through.
//!
//! The client wraps a [`GitCommandRunner`] and prepends the security-relevant
//! global options to every command (see [`static_overrides`]). For untrusted
//! repositories it additionally scans the repository's effective
//! configuration and neutralises executable entries it finds
//! ([`dynamic_overrides`]): `filter.*.clean/smudge/process`,
//! `diff.*.textconv/command`, `merge.*.driver`, `remote.*.uploadpack` ...
//!
//! Command-line `-c` overrides have the highest precedence in git, so they win
//! over repository-local `.git/config`, and git propagates them to child
//! processes (submodule helpers, hooks if enabled) through
//! `GIT_CONFIG_PARAMETERS`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::error::{GitError, GitResult};
use crate::runner::{
    DEFAULT_MAX_OUTPUT, DEFAULT_TIMEOUT, GitCommandRunner, GitInvocation, GitOutput,
    LocalGitRunner, RunnerConfig, null_device, subcommand_of,
};

/// A name and email used for commits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitIdentity {
    /// Display name.
    pub name: String,
    /// Email address.
    pub email: String,
}

impl GitIdentity {
    /// Create an identity, rejecting values that could corrupt a commit
    /// header (`<`, `>`, newlines, NUL) or are empty.
    ///
    /// # Errors
    /// [`GitError::InvalidCommit`].
    pub fn new(name: impl Into<String>, email: impl Into<String>) -> GitResult<Self> {
        let name = name.into();
        let email = email.into();
        let bad = |s: &str| {
            s.trim().is_empty() || s.chars().any(|c| c.is_control() || c == '<' || c == '>')
        };
        if bad(&name) || bad(&email) {
            return Err(GitError::InvalidCommit(
                "invalid author/committer identity".into(),
            ));
        }
        Ok(Self { name, email })
    }

    /// Identity used for craft-internal commits (snapshots) when none is configured.
    #[must_use]
    pub fn craft() -> Self {
        Self {
            name: "craft".to_owned(),
            email: "craft@localhost".to_owned(),
        }
    }

    pub(crate) fn env(&self, author: bool, committer: bool) -> Vec<(String, String)> {
        let mut v = Vec::new();
        if author {
            v.push(("GIT_AUTHOR_NAME".to_owned(), self.name.clone()));
            v.push(("GIT_AUTHOR_EMAIL".to_owned(), self.email.clone()));
        }
        if committer {
            v.push(("GIT_COMMITTER_NAME".to_owned(), self.name.clone()));
            v.push(("GIT_COMMITTER_EMAIL".to_owned(), self.email.clone()));
        }
        v
    }
}

/// Whether repository hooks may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HookPolicy {
    /// Hooks never run (`core.hooksPath` points at the null device). Default.
    #[default]
    Disabled,
    /// Use the repository's own hooks. Hooks are arbitrary code: treat
    /// operations that may fire them as shell execution for permission
    /// purposes.
    Repository,
}

/// How much to trust repository-local configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RepoTrust {
    /// Scan and neutralise executable repository config before each command.
    #[default]
    Untrusted,
    /// Skip the per-command scan (static hardening still applies).
    Trusted,
}

/// Behavioural options shared by every operation of a [`GitClient`].
#[derive(Debug, Clone)]
pub struct GitOptions {
    /// Trust level for repository-local config.
    pub trust: RepoTrust,
    /// Hook policy.
    pub hooks: HookPolicy,
    /// Default identity for commits (author and committer).
    pub identity: Option<GitIdentity>,
    /// Default timeout for an invocation.
    pub timeout: Duration,
    /// Default stdout capture cap.
    pub max_output: usize,
    /// Credential helper to use (default none: credentials are never prompted).
    pub credential_helper: Option<String>,
    /// Directories treated as safe (`safe.directory`) despite ownership.
    pub safe_directories: Vec<PathBuf>,
}

impl Default for GitOptions {
    fn default() -> Self {
        Self {
            trust: RepoTrust::Untrusted,
            hooks: HookPolicy::Disabled,
            identity: None,
            timeout: DEFAULT_TIMEOUT,
            max_output: DEFAULT_MAX_OUTPUT,
            credential_helper: None,
            safe_directories: Vec::new(),
        }
    }
}

/// Per-call tweaks (crate internal).
#[derive(Debug, Clone)]
pub(crate) struct Call {
    pub env: Vec<(String, String)>,
    pub stdin: Option<Vec<u8>>,
    pub timeout: Option<Duration>,
    pub max_output: Option<usize>,
    /// Scan repository config for executable entries first.
    pub scan: bool,
    pub extra_config: Vec<(String, String)>,
}

impl Call {
    /// A call that may run filters/drivers (scans untrusted config).
    pub fn heavy() -> Self {
        Self {
            env: Vec::new(),
            stdin: None,
            timeout: None,
            max_output: None,
            scan: true,
            extra_config: Vec::new(),
        }
    }

    /// A plumbing call that cannot execute repository-configured programs.
    pub fn light() -> Self {
        Self {
            scan: false,
            ..Self::heavy()
        }
    }

    pub fn with_env(mut self, env: Vec<(String, String)>) -> Self {
        self.env = env;
        self
    }

    pub fn with_stdin(mut self, stdin: Vec<u8>) -> Self {
        self.stdin = Some(stdin);
        self
    }

    pub fn with_max_output(mut self, n: usize) -> Self {
        self.max_output = Some(n);
        self
    }

    pub fn with_config(mut self, key: &str, value: &str) -> Self {
        self.extra_config.push((key.to_owned(), value.to_owned()));
        self
    }
}

/// Convert owned/borrowed strs into an argv vector.
macro_rules! argv {
    ($($a:expr),* $(,)?) => { vec![$(String::from($a)),*] };
}
pub(crate) use argv;

/// Hardened entry point for running git. Cheap to clone.
#[derive(Debug, Clone)]
pub struct GitClient {
    runner: Arc<dyn GitCommandRunner>,
    options: Arc<GitOptions>,
    cancel: CancellationToken,
}

impl GitClient {
    /// Client over an arbitrary runner (for example an Executor-backed one).
    #[must_use]
    pub fn new(runner: Arc<dyn GitCommandRunner>, options: GitOptions) -> Self {
        Self {
            runner,
            options: Arc::new(options),
            cancel: CancellationToken::new(),
        }
    }

    /// Client that runs the host `git` binary.
    #[must_use]
    pub fn local(runner_config: RunnerConfig, options: GitOptions) -> Self {
        Self::new(Arc::new(LocalGitRunner::new(runner_config)), options)
    }

    /// A client whose invocations are cancelled by `token`.
    #[must_use]
    pub fn with_cancel(&self, token: CancellationToken) -> Self {
        Self {
            cancel: token,
            ..self.clone()
        }
    }

    /// The options in effect.
    #[must_use]
    pub fn options(&self) -> &GitOptions {
        &self.options
    }

    /// The cancellation token governing invocations of this client.
    #[must_use]
    pub fn cancel_token(&self) -> &CancellationToken {
        &self.cancel
    }

    /// Identity to use for craft-internal commits.
    pub(crate) fn identity_or_craft(&self) -> GitIdentity {
        self.options
            .identity
            .clone()
            .unwrap_or_else(GitIdentity::craft)
    }

    /// Run a command, returning its output whatever the exit code.
    pub(crate) async fn exec(
        &self,
        cwd: &Path,
        args: Vec<String>,
        call: Call,
    ) -> GitResult<GitOutput> {
        let mut config = static_overrides(&self.options);
        config.extend(call.extra_config.iter().cloned());
        if self.options.trust == RepoTrust::Untrusted && call.scan {
            config.extend(self.dynamic_overrides(cwd).await?);
        }
        let mut argv = vec!["--no-pager".to_owned(), "--literal-pathspecs".to_owned()];
        for (k, v) in &config {
            argv.push("-c".to_owned());
            argv.push(format!("{k}={v}"));
        }
        argv.extend(args);
        self.run_raw(cwd, argv, call).await
    }

    async fn run_raw(&self, cwd: &Path, argv: Vec<String>, call: Call) -> GitResult<GitOutput> {
        let mut env = call.env;
        if let Some(id) = &self.options.identity {
            // Defaults; explicit per-call values take precedence.
            for (k, v) in id.env(true, true) {
                if !env.iter().any(|(n, _)| *n == k) {
                    env.push((k, v));
                }
            }
        }
        let inv = GitInvocation {
            cwd: cwd.to_path_buf(),
            args: argv,
            env,
            timeout: call.timeout.unwrap_or(self.options.timeout),
            stdin: call.stdin,
            max_output: call.max_output.unwrap_or(self.options.max_output),
            cancel: self.cancel.clone(),
        };
        let mut attempt = 0u32;
        loop {
            let out = self.runner.run(inv.clone()).await?;
            if !out.success() && attempt < 5 && looks_like_lock_contention(&out) {
                attempt += 1;
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_millis(40 * u64::from(attempt))) => {}
                    () = self.cancel.cancelled() => return Err(GitError::Cancelled),
                }
                continue;
            }
            return Ok(out);
        }
    }

    /// Run a command and require exit status 0.
    pub(crate) async fn exec_ok(
        &self,
        cwd: &Path,
        args: Vec<String>,
        call: Call,
    ) -> GitResult<GitOutput> {
        let command = subcommand_of(&args);
        let out = self.exec(cwd, args, call).await?;
        if out.success() {
            Ok(out)
        } else {
            Err(classify_failure(&command, cwd, &out))
        }
    }

    /// Neutralise executable entries in the effective repository config.
    async fn dynamic_overrides(&self, cwd: &Path) -> GitResult<Vec<(String, String)>> {
        let mut argv = vec!["--no-pager".to_owned()];
        for (k, v) in static_overrides(&self.options) {
            argv.push("-c".to_owned());
            argv.push(format!("{k}={v}"));
        }
        argv.extend(argv!("config", "-z", "--list", "--name-only"));
        let out = self.run_raw(cwd, argv, Call::light()).await?;
        if !out.success() {
            // Not in a repository, or config unreadable: nothing repo-local to neutralise.
            return Ok(Vec::new());
        }
        let names: Vec<String> = out
            .stdout
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        dynamic_overrides(&names)
    }
}

fn looks_like_lock_contention(out: &GitOutput) -> bool {
    let e = String::from_utf8_lossy(&out.stderr);
    e.contains(".lock': File exists") || e.contains(".lock\": File exists")
}

/// Map a failed command to the most specific error.
pub(crate) fn classify_failure(command: &str, cwd: &Path, out: &GitOutput) -> GitError {
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("not a git repository") {
        return GitError::NotARepo {
            path: cwd.to_path_buf(),
        };
    }
    if stderr.contains("dubious ownership") {
        return GitError::UnsafeRepository {
            path: cwd.to_path_buf(),
        };
    }
    GitError::command_failed(command, out.code, &out.stderr)
}

/// The hardening `-c key=value` pairs applied to **every** invocation.
///
/// | Setting | Why |
/// |---|---|
/// | `core.fsmonitor=false` | fsmonitor hook runs an arbitrary command on `status` |
/// | `core.hooksPath=<null>` | hooks disabled (unless [`HookPolicy::Repository`]) |
/// | `core.sshCommand`, `core.pager`, `core.editor`, `core.askPass`, `sequence.editor` | repo-local config must not choose programs |
/// | `protocol.ext.allow=never` | `ext::` transport executes commands |
/// | `credential.helper=` | repo-local credential helpers are programs; reset the list |
/// | `commit.gpgSign=false`, `log.showSignature=false` | would run gpg |
/// | `submodule.recurse=false`, `fetch.recurseSubmodules=false` | no implicit submodule traversal |
/// | `gc.auto=0`, `maintenance.auto=false` | no detached background processes |
#[must_use]
pub fn static_overrides(options: &GitOptions) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = vec![
        ("core.fsmonitor".into(), "false".into()),
        ("core.pager".into(), "cat".into()),
        ("core.editor".into(), "true".into()),
        ("core.askPass".into(), String::new()),
        ("sequence.editor".into(), "true".into()),
        ("core.sshCommand".into(), "ssh -o BatchMode=yes".into()),
        ("protocol.ext.allow".into(), "never".into()),
        ("credential.helper".into(), String::new()),
        ("commit.gpgSign".into(), "false".into()),
        ("tag.gpgSign".into(), "false".into()),
        ("log.showSignature".into(), "false".into()),
        ("submodule.recurse".into(), "false".into()),
        ("fetch.recurseSubmodules".into(), "false".into()),
        ("gc.auto".into(), "0".into()),
        ("maintenance.auto".into(), "false".into()),
        ("color.ui".into(), "never".into()),
        ("i18n.logOutputEncoding".into(), "UTF-8".into()),
    ];
    if options.hooks == HookPolicy::Disabled {
        v.push(("core.hooksPath".into(), null_device().into()));
    }
    if let Some(helper) = &options.credential_helper {
        v.push(("credential.helper".into(), helper.clone()));
    }
    for dir in &options.safe_directories {
        v.push(("safe.directory".into(), dir.to_string_lossy().into_owned()));
    }
    v
}

/// Compute neutralising overrides for the executable entries named in
/// `config_names` (the output of `git config --list --name-only`).
///
/// # Errors
/// [`GitError::Unsupported`] if an executable entry has a name that cannot be
/// expressed safely as a `-c` argument (it contains `=` or a newline); the
/// operation is refused rather than run with the entry active.
pub fn dynamic_overrides(config_names: &[String]) -> GitResult<Vec<(String, String)>> {
    let mut out: Vec<(String, String)> = Vec::new();
    for name in config_names {
        let lower_var = match name.rsplit_once('.') {
            Some((_, v)) => v.to_ascii_lowercase(),
            None => continue,
        };
        let section = name
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let has_sub = name.matches('.').count() >= 2;
        let neutral: Option<&str> = match (section.as_str(), lower_var.as_str(), has_sub) {
            ("filter", "clean" | "smudge" | "process", true) => Some(""),
            ("filter", "required", true) => Some("false"),
            ("diff", "textconv" | "command", true) => Some(""),
            ("merge", "driver", true) => Some(""),
            ("remote", "vcs" | "proxy", true) => Some(""),
            ("remote", "uploadpack", true) => Some("git-upload-pack"),
            ("remote", "receivepack", true) => Some("git-receive-pack"),
            ("trailer", "command" | "cmd", true) => Some(""),
            ("difftool" | "mergetool", "cmd" | "path", true) => Some(""),
            ("gpg", "program", _) => Some("gpg"),
            _ => None,
        };
        if let Some(value) = neutral {
            if name.contains('=') || name.contains('\n') {
                return Err(GitError::Unsupported(
                    "repository configuration contains an executable entry with an unsafe name"
                        .into(),
                ));
            }
            if !out.iter().any(|(k, _)| k == name) {
                out.push((name.clone(), value.to_owned()));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn static_overrides_cover_critical_settings() {
        let v = static_overrides(&GitOptions::default());
        let get = |k: &str| v.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(get("core.fsmonitor").as_deref(), Some("false"));
        assert_eq!(get("core.hooksPath").as_deref(), Some(null_device()));
        assert_eq!(get("protocol.ext.allow").as_deref(), Some("never"));
        assert_eq!(get("credential.helper").as_deref(), Some(""));
        assert_eq!(get("commit.gpgSign").as_deref(), Some("false"));
    }

    #[test]
    fn hooks_repository_policy_removes_hookspath() {
        let o = GitOptions {
            hooks: HookPolicy::Repository,
            ..GitOptions::default()
        };
        assert!(
            static_overrides(&o)
                .iter()
                .all(|(k, _)| k != "core.hooksPath")
        );
    }

    #[test]
    fn dynamic_overrides_neutralise_executable_entries() {
        let v = dynamic_overrides(&names(&[
            "core.repositoryformatversion",
            "filter.evil.clean",
            "filter.evil.smudge",
            "filter.evil.process",
            "filter.evil.required",
            "diff.drv.textconv",
            "diff.drv.command",
            "diff.drv.binary",
            "merge.m.driver",
            "remote.origin.uploadpack",
            "remote.origin.url",
            "filter.my.dotted.name.clean",
        ]))
        .unwrap();
        let keys: Vec<&str> = v.iter().map(|(k, _)| k.as_str()).collect();
        for k in [
            "filter.evil.clean",
            "filter.evil.smudge",
            "filter.evil.process",
            "filter.evil.required",
            "diff.drv.textconv",
            "diff.drv.command",
            "merge.m.driver",
            "remote.origin.uploadpack",
            "filter.my.dotted.name.clean",
        ] {
            assert!(keys.contains(&k), "missing {k}");
        }
        assert!(!keys.contains(&"diff.drv.binary"));
        assert!(!keys.contains(&"remote.origin.url"));
        assert_eq!(
            v.iter()
                .find(|(k, _)| k == "filter.evil.required")
                .map(|(_, v)| v.as_str()),
            Some("false")
        );
    }

    #[test]
    fn unrepresentable_executable_names_refuse() {
        let e = dynamic_overrides(&names(&["filter.a=b.clean"])).unwrap_err();
        assert!(matches!(e, GitError::Unsupported(_)));
        // Non-executable weird names are fine.
        assert!(
            dynamic_overrides(&names(&["branch.a=b.remote"]))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn identity_validation() {
        assert!(GitIdentity::new("A B", "a@b.c").is_ok());
        for (n, e) in [
            ("", "a@b"),
            ("a", ""),
            ("a<b", "a@b"),
            ("a\nb", "a@b"),
            ("a", "a>b"),
        ] {
            assert!(GitIdentity::new(n, e).is_err());
        }
    }
}
