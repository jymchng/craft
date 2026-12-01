//! An isolated craft installation: its own directories, configuration and
//! daemon, and a way to run `craft` commands against it.
//!
//! Every [`CraftHome`] lives in a fresh temporary directory. Commands run with
//! `CRAFT_CONFIG_DIR`, `CRAFT_DATA_DIR`, `CRAFT_STATE_DIR` and
//! `CRAFT_RUNTIME_DIR` pointing into it and with every other `CRAFT_*`
//! variable removed, so nothing leaks in from the developer's environment and
//! tests running in parallel never share a daemon. Dropping a home stops a
//! daemon still running in it (SIGTERM, then SIGKILL).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use craft_config::{
    CraftConfig, CredentialRef, PermissionPolicy, PermissionRuleConfig, ProviderConfig,
};
use serde_json::Value;
use tempfile::TempDir;

use crate::bins::binaries;
use crate::provider::{API_KEY, MODEL};

/// Upper bound for a one-shot command.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(180);

/// The outcome of one `craft` command.
#[derive(Debug, Clone)]
pub struct Run {
    /// The command line, for messages.
    pub args: Vec<String>,
    /// Exit code (`-1` when killed by a signal).
    pub code: i32,
    /// Standard output.
    pub stdout: String,
    /// Standard error.
    pub stderr: String,
}

impl Run {
    /// Panics unless the command exited 0.
    #[track_caller]
    pub fn ok(&self) -> &Self {
        assert_eq!(
            self.code,
            0,
            "`craft {}` exited {}\nstdout:\n{}\nstderr:\n{}",
            self.args.join(" "),
            self.code,
            self.stdout,
            self.stderr
        );
        self
    }

    /// Standard output as one JSON document.
    #[track_caller]
    #[must_use]
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|e| {
            panic!(
                "`craft {}`: stdout is not one JSON document ({e}):\n{}\nstderr:\n{}",
                self.args.join(" "),
                self.stdout,
                self.stderr
            )
        })
    }

    /// Standard output as JSON lines.
    #[track_caller]
    #[must_use]
    pub fn ndjson(&self) -> Vec<Value> {
        ndjson(&self.stdout)
    }

    /// The `error` member of the JSON error envelope on stderr.
    #[track_caller]
    #[must_use]
    pub fn error(&self) -> Value {
        let line = self.stderr.lines().last().unwrap_or_default();
        serde_json::from_str::<Value>(line).map_or_else(
            |e| {
                panic!(
                    "`craft {}`: stderr does not end in an error envelope ({e}):\n{}",
                    self.args.join(" "),
                    self.stderr
                )
            },
            |v| v["error"].clone(),
        )
    }
}

/// Parses JSON lines.
///
/// # Panics
///
/// On a line that is not JSON.
#[track_caller]
#[must_use]
pub fn ndjson(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|e| panic!("not a JSON line ({e}): {line}"))
        })
        .collect()
}

/// An isolated installation.
#[derive(Debug)]
pub struct CraftHome {
    root: TempDir,
    /// A git repository the tests use as the workspace directory.
    pub repo: PathBuf,
}

impl CraftHome {
    /// A fresh home with its directories (the runtime directory private, as
    /// the daemon requires) and an initialised git repository.
    ///
    /// # Panics
    ///
    /// On I/O errors.
    #[must_use]
    pub fn new() -> Self {
        // Short paths: the unix socket path must fit in `sun_path`.
        let root = tempfile::Builder::new()
            .prefix("craft-e2e")
            .tempdir_in(std::env::temp_dir())
            .unwrap_or_else(|e| panic!("tempdir: {e}"));
        for dir in ["config", "data", "state", "run"] {
            std::fs::create_dir_all(root.path().join(dir))
                .unwrap_or_else(|e| panic!("create {dir}: {e}"));
        }
        // Private, as `craft init` creates them (`craft doctor` checks it).
        #[cfg(unix)]
        for dir in ["config", "data", "state", "run"] {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                root.path().join(dir),
                std::fs::Permissions::from_mode(0o700),
            )
            .unwrap_or_else(|e| panic!("chmod {dir}: {e}"));
        }
        let repo = root.path().join("repo");
        git_repo(&repo, &[("README.md", "# demo\n")]);
        Self { root, repo }
    }

    /// The temporary root.
    #[must_use]
    pub fn root(&self) -> &Path {
        self.root.path()
    }

    /// The runtime directory (socket, pid file, locks).
    #[must_use]
    pub fn runtime_dir(&self) -> PathBuf {
        self.root.path().join("run")
    }

    /// The daemon socket.
    #[must_use]
    pub fn socket(&self) -> PathBuf {
        self.runtime_dir().join("craft.sock")
    }

    /// The user configuration file.
    #[must_use]
    pub fn config_file(&self) -> PathBuf {
        self.root.path().join("config").join("config.toml")
    }

    /// The environment of every process started in this home.
    #[must_use]
    pub fn env(&self) -> Vec<(String, OsString)> {
        let root = self.root.path();
        vec![
            ("CRAFT_CONFIG_DIR".into(), root.join("config").into()),
            ("CRAFT_DATA_DIR".into(), root.join("data").into()),
            ("CRAFT_STATE_DIR".into(), root.join("state").into()),
            ("CRAFT_RUNTIME_DIR".into(), root.join("run").into()),
            (
                "CRAFT_DAEMON_BIN".into(),
                binaries().daemon.clone().into_os_string(),
            ),
        ]
    }

    /// Names of inherited variables that must not reach the processes.
    #[must_use]
    pub fn scrubbed_env() -> Vec<String> {
        std::env::vars_os()
            .filter_map(|(k, _)| k.into_string().ok())
            .filter(|k| k.starts_with("CRAFT_") || k == "NO_COLOR" || k == "XDG_RUNTIME_DIR")
            .collect()
    }

    /// Writes the user configuration file.
    ///
    /// # Panics
    ///
    /// On I/O or serialisation errors.
    pub fn write_config(&self, config: &CraftConfig) {
        let text = config
            .to_toml_string()
            .unwrap_or_else(|e| panic!("config to TOML: {e}"));
        std::fs::write(self.config_file(), text).unwrap_or_else(|e| panic!("write config: {e}"));
    }

    /// Appends raw TOML to the user configuration file.
    ///
    /// # Panics
    ///
    /// On I/O errors.
    pub fn append_config(&self, toml: &str) {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.config_file())
            .unwrap_or_else(|e| panic!("open config: {e}"));
        file.write_all(toml.as_bytes())
            .unwrap_or_else(|e| panic!("append config: {e}"));
    }

    /// A configuration whose only provider is the scripted one at
    /// `base_url`. The key is read from a private file in this home.
    ///
    /// # Panics
    ///
    /// On I/O errors.
    #[must_use]
    pub fn provider_config(&self, base_url: &str, rules: Vec<PermissionRuleConfig>) -> CraftConfig {
        let key_file = self.root.path().join("api-key");
        std::fs::write(&key_file, API_KEY).unwrap_or_else(|e| panic!("key file: {e}"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600))
                .unwrap_or_else(|e| panic!("chmod key file: {e}"));
        }
        let mut config = CraftConfig::default();
        config.providers.push(ProviderConfig {
            name: "mock".to_owned(),
            kind: "openai_compatible".to_owned(),
            base_url: Some(base_url.to_owned()),
            api_key: Some(CredentialRef::File(key_file)),
            default_model: Some(MODEL.to_owned()),
            ..ProviderConfig::default()
        });
        config.agent.default_provider = Some("mock".to_owned());
        config.agent.default_model = Some(MODEL.to_owned());
        config.permissions.default_policy = PermissionPolicy::Ask;
        config.permissions.rules = rules;
        config.shutdown.deadline_seconds = 20;
        config.shutdown.connection_drain_seconds = 5;
        config.server.background.worker_shutdown_timeout_seconds = 10;
        config.retry.max_attempts = 2;
        config.retry.initial_backoff_ms = 10;
        config.retry.max_backoff_ms = 50;
        config
    }

    /// A `craft` command in this home (stdin closed, output captured).
    #[must_use]
    pub fn command<I, S>(&self, args: I) -> Command
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let mut command = Command::new(&binaries().craft);
        for key in Self::scrubbed_env() {
            command.env_remove(key);
        }
        command
            .envs(self.env())
            .args(args)
            .current_dir(&self.repo)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// Runs `craft <args>` to completion (bounded by [`COMMAND_TIMEOUT`]).
    ///
    /// # Panics
    ///
    /// When the command cannot be started or does not finish in time.
    #[must_use]
    pub fn craft(&self, args: &[&str]) -> Run {
        let child = self
            .command(args)
            .spawn()
            .unwrap_or_else(|e| panic!("spawn craft: {e}"));
        finish(args, child, COMMAND_TIMEOUT)
    }

    /// Runs `craft --json <args>`, requires exit 0, returns the document.
    #[track_caller]
    #[must_use]
    pub fn json(&self, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let run = self.craft(&all);
        run.ok();
        run.json()
    }

    /// `craft daemon start` (background, no TCP listener: parallel tests
    /// must not compete for a port).
    #[track_caller]
    pub fn start_daemon(&self) -> Value {
        self.json(&["daemon", "start", "--wait-timeout", "120", "--", "--no-tcp"])
    }

    /// The pid recorded in the daemon's pid file, if any.
    #[must_use]
    pub fn daemon_pid(&self) -> Option<i32> {
        let text = std::fs::read_to_string(self.runtime_dir().join("craftd.pid")).ok()?;
        let record: Value = serde_json::from_str(&text).ok()?;
        record["pid"].as_i64().and_then(|p| i32::try_from(p).ok())
    }

    /// Creates a project, a workspace on [`Self::repo`] and a session through
    /// the CLI. Returns `(project, workspace, session)` ids.
    #[track_caller]
    #[must_use]
    pub fn scenario(&self, title: &str) -> (String, String, String) {
        let project = self.json(&["project", "create", &format!("{title}-project")]);
        let project_id = id_of(&project, "project");
        let workspace = self.json(&[
            "workspace",
            "create",
            "--project",
            &project_id,
            "--name",
            "main",
            "--dir",
            self.repo.to_str().unwrap_or_default(),
        ]);
        let workspace_id = id_of(&workspace, "workspace");
        let session = self.json(&[
            "session",
            "create",
            "--project",
            &project_id,
            "--workspace",
            &workspace_id,
            "--title",
            title,
        ]);
        let session_id = id_of(&session, "session");
        (project_id, workspace_id, session_id)
    }

    /// Polls `craft session inspect` until `done` accepts the document.
    ///
    /// # Panics
    ///
    /// After `timeout`, with the last document.
    #[track_caller]
    pub fn wait_inspect(
        &self,
        session: &str,
        what: &str,
        timeout: Duration,
        mut done: impl FnMut(&Value) -> bool,
    ) -> Value {
        let deadline = Instant::now() + timeout;
        loop {
            let doc = self.json(&["session", "inspect", session]);
            if done(&doc) {
                return doc;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}; last `session inspect`:\n{doc:#}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Stops a daemon that is still running: SIGTERM, then SIGKILL.
    pub fn kill_daemon(&self) {
        #[cfg(unix)]
        if let Some(pid) = self.daemon_pid() {
            use nix::sys::signal::{Signal, kill};
            use nix::unistd::Pid;
            let pid = Pid::from_raw(pid);
            if kill(pid, Signal::SIGTERM).is_ok() {
                let deadline = Instant::now() + Duration::from_secs(10);
                while kill(pid, None).is_ok() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                }
                let _ = kill(pid, Signal::SIGKILL);
            }
        }
    }
}

impl Default for CraftHome {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for CraftHome {
    fn drop(&mut self) {
        self.kill_daemon();
        // A failing test shows what the daemon logged: the directory is
        // about to be deleted.
        if std::thread::panicking() {
            let log = self
                .root
                .path()
                .join("state")
                .join("logs")
                .join("daemon.log");
            if let Ok(text) = std::fs::read_to_string(&log) {
                let lines: Vec<&str> = text.lines().collect();
                let tail = lines[lines.len().saturating_sub(60)..].join("\n");
                eprintln!("---- last lines of {} ----\n{tail}", log.display());
            }
        }
    }
}

/// The `id` of `data.<kind>` or `data` in a `--json` envelope.
///
/// # Panics
///
/// When there is none.
#[track_caller]
#[must_use]
pub fn id_of(doc: &Value, kind: &str) -> String {
    let data = &doc["data"];
    data[kind]["id"]
        .as_str()
        .or_else(|| data["id"].as_str())
        .unwrap_or_else(|| panic!("no {kind} id in {doc:#}"))
        .to_owned()
}

/// Waits for `child` (output piped) with a deadline; kills it on timeout.
///
/// # Panics
///
/// On timeout or I/O errors.
#[must_use]
pub fn finish(args: &[&str], child: Child, timeout: Duration) -> Run {
    let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel::<std::io::Result<Output>>();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let output = match rx.recv_timeout(timeout) {
        Ok(Ok(output)) => output,
        Ok(Err(e)) => panic!("`craft {}`: {e}", args.join(" ")),
        Err(_) => {
            #[cfg(unix)]
            if let Ok(raw) = i32::try_from(pid) {
                let _ = nix::sys::signal::kill(
                    nix::unistd::Pid::from_raw(raw),
                    nix::sys::signal::Signal::SIGKILL,
                );
            }
            panic!(
                "`craft {}` did not finish within {timeout:?}",
                args.join(" ")
            )
        }
    };
    Run {
        args,
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// Creates a git repository at `dir` with one commit containing `files`.
///
/// # Panics
///
/// When git is missing or fails.
pub fn git_repo(dir: &Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(dir).unwrap_or_else(|e| panic!("repo dir: {e}"));
    for (name, content) in files {
        std::fs::write(dir.join(name), content).unwrap_or_else(|e| panic!("write {name}: {e}"));
    }
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_AUTHOR_NAME", "craft test")
            .env("GIT_AUTHOR_EMAIL", "craft-test@example.invalid")
            .env("GIT_COMMITTER_NAME", "craft test")
            .env("GIT_COMMITTER_EMAIL", "craft-test@example.invalid")
            .output()
            .unwrap_or_else(|e| panic!("git is not installed: {e}"));
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "--allow-empty", "-m", "initial"]);
}
