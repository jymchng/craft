//! Container executor configuration.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::policy::SensitivePaths;

/// Network attachment of the container.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkMode {
    /// `--network none`: no network at all.
    None,
    /// `--network bridge`: the runtime's default NAT network.
    #[default]
    Bridge,
    /// `--network host`: shares the host network namespace. Weakens
    /// isolation; use only deliberately.
    Host,
    /// A user-defined network by name (validated; `container:<id>` joins are
    /// not expressible).
    Named(String),
}

/// Configuration of a [`ContainerExecutor`](super::ContainerExecutor).
///
/// All fields are validated when the container is created; invalid values
/// fail with `ExecutionError::InvalidInput` before any process is spawned.
#[derive(Debug, Clone)]
pub struct ContainerConfig {
    /// Docker-compatible CLI binary (`docker`, `podman`, or an absolute path).
    pub cli: String,
    /// Default image.
    pub image: String,
    /// Absolute path inside the container where the host workspace is
    /// bind-mounted read-write and used as working directory.
    pub workdir: String,
    /// Memory limit (`--memory`), for example `512m` or `2g`.
    pub memory: Option<String>,
    /// CPU limit (`--cpus`).
    pub cpus: Option<f64>,
    /// Process-count limit (`--pids-limit`).
    pub pids_limit: Option<u32>,
    /// Network mode.
    pub network: NetworkMode,
    /// User to run as (`--user`), for example `1000:1000` or `nobody`.
    pub user: Option<String>,
    /// Drop every Linux capability (`--cap-drop ALL`). Default `true`.
    pub cap_drop_all: bool,
    /// Add `--security-opt no-new-privileges`. Default `true`.
    pub no_new_privileges: bool,
    /// Read-only root filesystem (`--read-only`, plus a `/tmp` tmpfs).
    pub read_only_rootfs: bool,
    /// Run a minimal init (`--init`) so orphaned processes are reaped.
    /// Default `true`.
    pub init: bool,
    /// Command that keeps the container alive between `exec`s.
    pub keepalive: Vec<String>,
    /// Container-level environment (names are validated; values are passed
    /// through the CLI environment, never argv, unless they collide with a
    /// client variable).
    pub env: BTreeMap<String, String>,
    /// Variables inherited by the **CLI client process** (not the container).
    pub client_env: Vec<String>,
    /// Sensitive-path denylist applied (lexically) to container file paths.
    pub sensitive: SensitivePaths,
}

impl ContainerConfig {
    /// Defaults: `docker`, bridge network, all capabilities dropped,
    /// `no-new-privileges`, init enabled, `/workspace`, `tail -f /dev/null`.
    #[must_use]
    pub fn new(image: impl Into<String>) -> Self {
        Self {
            cli: "docker".to_owned(),
            image: image.into(),
            workdir: "/workspace".to_owned(),
            memory: None,
            cpus: None,
            pids_limit: None,
            network: NetworkMode::default(),
            user: None,
            cap_drop_all: true,
            no_new_privileges: true,
            read_only_rootfs: false,
            init: true,
            keepalive: vec!["tail".to_owned(), "-f".to_owned(), "/dev/null".to_owned()],
            env: BTreeMap::new(),
            client_env: DEFAULT_CLIENT_ENV.iter().map(|s| (*s).to_owned()).collect(),
            sensitive: SensitivePaths::defaults(),
        }
    }

    /// Whether any resource limit is configured.
    #[must_use]
    pub const fn has_resource_limits(&self) -> bool {
        self.memory.is_some() || self.cpus.is_some() || self.pids_limit.is_some()
    }
}

/// Variables the CLI client inherits by default.
pub const DEFAULT_CLIENT_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "DOCKER_HOST",
    "DOCKER_CONFIG",
    "DOCKER_CONTEXT",
    "XDG_RUNTIME_DIR",
];
