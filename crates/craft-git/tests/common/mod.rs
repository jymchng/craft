//! Shared helpers for the integration tests.
//!
//! Every repository created by the tests lives in a `tempfile` directory and
//! the runner ignores the user's global git configuration
//! (`GlobalConfigPolicy::Isolated`), so the tests neither depend on nor touch
//! the real craft repository or any user configuration.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use craft_git::{
    CommitRequest, GitClient, GitIdentity, GitOptions, GitRepo, GlobalConfigPolicy, RunnerConfig,
    UrlPolicy,
};

/// Skip the test (with a visible message) when no `git` binary is available.
#[macro_export]
macro_rules! require_git {
    () => {
        if !$crate::common::git_available() {
            eprintln!("SKIPPED: `git` executable not found on PATH");
            return;
        }
    };
}

pub fn git_available() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub fn runner_config() -> RunnerConfig {
    RunnerConfig {
        global_config: GlobalConfigPolicy::Isolated,
        ..RunnerConfig::default()
    }
}

pub fn options() -> GitOptions {
    GitOptions {
        identity: Some(GitIdentity::new("Test User", "test@example.com").unwrap()),
        ..GitOptions::default()
    }
}

pub fn client() -> GitClient {
    GitClient::local(runner_config(), options())
}

pub fn local_url_policy() -> UrlPolicy {
    UrlPolicy::with_local()
}

pub async fn write(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await.unwrap();
    }
    tokio::fs::write(path, content).await.unwrap();
}

pub async fn read(path: &Path) -> String {
    tokio::fs::read_to_string(path).await.unwrap()
}

/// A repository with `main` checked out and one commit containing
/// `README.md` and `src/lib.rs`.
pub async fn repo_with_commit(client: &GitClient, dir: &Path) -> GitRepo {
    let repo = GitRepo::init(client, dir, false, Some("main"))
        .await
        .unwrap();
    write(&repo.root().join("README.md"), "# demo\n").await;
    write(&repo.root().join("src/lib.rs"), "pub fn a() {}\n").await;
    repo.commit(&CommitRequest::all("initial commit"))
        .await
        .unwrap();
    repo
}

/// A bare repository containing one commit on `main` (a clone source).
pub async fn bare_source(client: &GitClient, base: &Path) -> PathBuf {
    let work = base.join("seed");
    let _seed = repo_with_commit(client, &work).await;
    let bare = base.join("source.git");
    let out = std::process::Command::new("git")
        .args(["clone", "--bare", "--quiet"])
        .arg(&work)
        .arg(&bare)
        .current_dir(base)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    bare
}

pub fn path_str(p: &Path) -> String {
    p.to_str().unwrap().to_owned()
}
