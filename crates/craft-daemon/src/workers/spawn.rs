//! Starting one `craft-worker` process: argv only (no shell, no PATH lookup:
//! the binary path is absolute), a minimal environment, its own process group,
//! stderr appended to a private log file, and the registration secret written
//! to its stdin (then closed). The secret never appears in argv or in the
//! environment, so it is not visible in `ps` output or `/proc/<pid>/environ`.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use craft_config::{CraftConfig, CredentialRef};
use craft_runtime::worker::remote::Secret;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};

/// Variables every worker gets (when the daemon has them): what tools and
/// git need to behave like they do in the daemon.
const BASE_ENVIRONMENT: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "LANG", "LC_ALL", "LC_CTYPE", "TZ", "TMPDIR",
];
/// Needed to reach the OS keyring (only when a keyring credential is used).
const KEYRING_ENVIRONMENT: &[&str] = &["DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR"];

/// How to start one worker process.
#[derive(Debug, Clone)]
pub struct SpawnSpec {
    /// Absolute path of `craft-worker`.
    pub binary: PathBuf,
    /// The worker socket.
    pub socket: PathBuf,
    /// Where the process's stderr (its log) is appended.
    pub log_file: PathBuf,
    /// The complete environment of the child.
    pub environment: Vec<(String, String)>,
}

/// The environment a worker needs, and nothing else: a fixed base set, the
/// variables `[execution] env_passthrough` hands to tools, and the variables
/// the configured provider credentials are read from.
#[must_use]
pub fn worker_environment(config: &CraftConfig) -> Vec<(String, String)> {
    let mut names: Vec<&str> = BASE_ENVIRONMENT.to_vec();
    names.extend(config.execution.env_passthrough.iter().map(String::as_str));
    let mut keyring = false;
    for p in config.providers.iter().filter(|p| p.enabled) {
        match &p.api_key {
            Some(CredentialRef::Env(name)) => names.push(name.as_str()),
            Some(CredentialRef::Keyring(_)) => keyring = true,
            _ => {}
        }
    }
    if keyring {
        names.extend_from_slice(KEYRING_ENVIRONMENT);
    }
    names.sort_unstable();
    names.dedup();
    names
        .into_iter()
        .filter_map(|n| std::env::var(n).ok().map(|v| (n.to_owned(), v)))
        .collect()
}

fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

impl SpawnSpec {
    /// Start the process for `slot` and hand it `secret` on stdin.
    ///
    /// # Errors
    ///
    /// The log file cannot be opened or the process cannot be started.
    pub async fn spawn(&self, slot: &str, secret: &Secret) -> std::io::Result<Child> {
        let log = open_log(&self.log_file)?;
        let mut cmd = Command::new(&self.binary);
        cmd.arg("--socket")
            .arg(&self.socket)
            .arg("--slot")
            .arg(slot)
            .env_clear()
            .envs(
                self.environment
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str())),
            )
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::from(log))
            .kill_on_drop(true);
        // Its own process group: a terminal's Ctrl-C reaches the daemon only,
        // which then stops the workers in order.
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            let mut line = secret.expose().as_bytes().to_vec();
            line.push(b'\n');
            let written = async {
                stdin.write_all(&line).await?;
                stdin.flush().await?;
                stdin.shutdown().await
            }
            .await;
            if let Err(e) = written {
                let _ = child.start_kill();
                return Err(e);
            }
        }
        Ok(child)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_is_an_allow_list() {
        let mut config = CraftConfig::default();
        config.execution.env_passthrough = vec!["CRAFT_TEST_PASSTHROUGH_NEVER_SET".to_owned()];
        let env = worker_environment(&config);
        // Only names from the allow list, never e.g. a provider key that is
        // not referenced by the configuration.
        for (k, _) in &env {
            assert!(
                BASE_ENVIRONMENT.contains(&k.as_str()) || k == "CRAFT_TEST_PASSTHROUGH_NEVER_SET",
                "{k} leaked into the worker environment"
            );
        }
    }
}
