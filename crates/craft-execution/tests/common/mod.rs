//! Shared helpers for integration tests.
#![allow(clippy::unwrap_used, clippy::expect_used)]
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use craft_execution::{
    ExecutionPolicy, ExecutionPolicyBuilder, HostEnv, LocalExecutor, MemoryAuditSink, ProcessLimits,
};

/// A temp workspace plus an executor over it.
pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub root: PathBuf,
    pub audit: Arc<MemoryAuditSink>,
    pub executor: Arc<LocalExecutor>,
    pub policy: Arc<ExecutionPolicy>,
}

pub fn host_env() -> HostEnv {
    let mut env = BTreeMap::new();
    env.insert(
        "PATH".to_owned(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned()),
    );
    env.insert("GITHUB_TOKEN".to_owned(), "dummy-host-token".to_owned());
    env.insert("UNLISTED".to_owned(), "nope".to_owned());
    env.insert("LANG".to_owned(), "C".to_owned());
    HostEnv::Fixed(env)
}

pub fn fast_limits() -> ProcessLimits {
    ProcessLimits {
        kill_grace: Duration::from_millis(300),
        ..ProcessLimits::default()
    }
}

pub fn builder(root: PathBuf, audit: &Arc<MemoryAuditSink>) -> ExecutionPolicyBuilder {
    ExecutionPolicy::builder([root])
        .host_env(host_env())
        .limits(fast_limits())
        .audit_sink(audit.clone())
}

pub fn fixture() -> Fixture {
    fixture_with(|b| b)
}

pub fn fixture_with(f: impl FnOnce(ExecutionPolicyBuilder) -> ExecutionPolicyBuilder) -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    let audit = Arc::new(MemoryAuditSink::new(1000));
    let policy = Arc::new(f(builder(root.clone(), &audit)).build().expect("policy"));
    let executor = Arc::new(LocalExecutor::new(policy.clone()));
    Fixture {
        dir,
        root,
        audit,
        executor,
        policy,
    }
}

/// Whether a live (non-zombie) process exists.
#[cfg(target_os = "linux")]
pub fn process_alive(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(text) => text
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().next().map(str::to_owned))
            .is_some_and(|state| state != "Z" && state != "X"),
        Err(_) => false,
    }
}

/// True if `pid` is still present in `/proc` at all (zombie included).
#[cfg(target_os = "linux")]
pub fn pid_exists(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// Fallback liveness check for non-Linux Unix systems.
#[cfg(all(unix, not(target_os = "linux")))]
pub fn process_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Fallback presence check for non-Linux Unix systems.
#[cfg(all(unix, not(target_os = "linux")))]
pub fn pid_exists(pid: u32) -> bool {
    process_alive(pid)
}

/// Poll until the process is dead (not running; zombies count as dead).
pub async fn assert_dies(pid: u32, what: &str) {
    for _ in 0..200 {
        if !process_alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{what} (pid {pid}) is still alive");
}
