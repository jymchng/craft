//! Tests of the process seam: timeouts, cancellation, bounded output, the
//! sanitised environment, and a fake runner standing in for an Executor.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use common::runner_config;
use craft_git::{
    GitClient, GitCommandRunner, GitError, GitInvocation, GitOptions, GitOutput, GitRepo,
    LocalGitRunner, StatusOptions,
};
use tokio_util::sync::CancellationToken;

/// An invocation that runs `script` through a git alias: slow but hook-free
/// and fully deterministic.
fn alias_invocation(cwd: &std::path::Path, script: &str) -> GitInvocation {
    GitInvocation::new(
        cwd,
        vec!["-c".into(), format!("alias.slow=!{script}"), "slow".into()],
    )
}

fn runner() -> LocalGitRunner {
    LocalGitRunner::new(runner_config())
}

#[tokio::test]
async fn timeout_kills_the_process_and_its_children() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let pidfile = tmp.path().join("pid");
    let mut inv = alias_invocation(
        tmp.path(),
        &format!("echo $$ > '{}'; exec sleep 60", pidfile.display()),
    );
    inv.timeout = Duration::from_millis(600);
    let started = Instant::now();
    let err = runner().run(inv).await.unwrap_err();
    assert!(matches!(err, GitError::Timeout(_)), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(20));

    // The grandchild (`sleep`) must be gone too (process group kill).
    #[cfg(target_os = "linux")]
    {
        let pid = std::fs::read_to_string(&pidfile).unwrap();
        let proc_dir = std::path::PathBuf::from(format!("/proc/{}", pid.trim()));
        let mut gone = false;
        for _ in 0..50 {
            // A zombie still has a /proc entry; check the state.
            match std::fs::read_to_string(proc_dir.join("stat")) {
                Err(_) => {
                    gone = true;
                    break;
                }
                Ok(s) if s.contains(") Z ") => {
                    gone = true;
                    break;
                }
                Ok(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
        assert!(gone, "child process {} survived the timeout", pid.trim());
    }
}

#[tokio::test]
async fn cancellation_stops_a_running_invocation() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let mut inv = alias_invocation(tmp.path(), "exec sleep 60");
    let token = CancellationToken::new();
    inv.cancel = token.clone();
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        token.cancel();
    });
    let started = Instant::now();
    let err = runner().run(inv).await.unwrap_err();
    canceller.await.unwrap();
    assert!(matches!(err, GitError::Cancelled), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(20));

    // An already-cancelled token never spawns anything.
    let inv = alias_invocation(tmp.path(), "exec sleep 60");
    inv.cancel.cancel();
    assert!(matches!(runner().run(inv).await, Err(GitError::Cancelled)));
}

#[tokio::test]
async fn stdout_is_bounded_but_fully_drained() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let mut inv = alias_invocation(tmp.path(), "yes abcdefghij | head -c 2000000");
    inv.max_output = 1000;
    let out = runner().run(inv).await.unwrap();
    assert!(out.success(), "{:?}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.stdout.len(), 1000);
    assert!(out.stdout_truncated);
}

#[tokio::test]
async fn stdin_is_delivered_and_exit_codes_are_reported() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let mut inv = GitInvocation::new(tmp.path(), vec!["hash-object".into(), "--stdin".into()]);
    inv.stdin = Some(b"hello\n".to_vec());
    // Not a repository, but hash-object without -w works anywhere.
    let out = runner().run(inv).await.unwrap();
    assert!(out.success());
    assert_eq!(
        out.stdout_lossy().trim(),
        "ce013625030ba8dba906f756967f9e9ca394464a"
    );

    let out = runner()
        .run(GitInvocation::new(
            tmp.path(),
            vec!["rev-parse".into(), "--git-dir".into()],
        ))
        .await
        .unwrap();
    assert_eq!(out.code, Some(128));
    assert!(!out.stderr.is_empty());
}

#[tokio::test]
async fn child_environment_is_an_allow_list_with_hardening_vars() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    // cargo sets CARGO_* variables for tests; they must not reach git.
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
    let out = runner()
        .run(alias_invocation(tmp.path(), "env"))
        .await
        .unwrap();
    let env = out.stdout_lossy();
    assert!(
        !env.contains("CARGO_"),
        "inherited variables leaked:\n{env}"
    );
    for expected in [
        "GIT_TERMINAL_PROMPT=0",
        "LC_ALL=C",
        "GIT_OPTIONAL_LOCKS=0",
        "GIT_CONFIG_NOSYSTEM=1",
        "GIT_PAGER=cat",
        "GIT_ALLOW_PROTOCOL=https:ssh:file",
    ] {
        assert!(
            env.lines().any(|l| l == expected),
            "missing {expected} in:\n{env}"
        );
    }
    assert!(
        !env.lines()
            .any(|l| l.starts_with("GIT_DIR=") || l.starts_with("GIT_INDEX_FILE="))
    );
}

#[tokio::test]
async fn disallowed_environment_overrides_are_refused() {
    require_git!();
    let tmp = tempfile::tempdir().unwrap();
    let mut inv = GitInvocation::new(tmp.path(), vec!["--version".into()]);
    inv.env = vec![("GIT_DIR".into(), "/elsewhere".into())];
    assert!(matches!(
        runner().run(inv).await,
        Err(GitError::UnsafeEnv(_))
    ));
}

/// Records invocations and answers like a tiny git.
#[derive(Debug, Default)]
struct FakeRunner {
    seen: Mutex<Vec<GitInvocation>>,
    block_until_cancelled: bool,
}

#[async_trait]
impl GitCommandRunner for FakeRunner {
    async fn run(&self, inv: GitInvocation) -> Result<GitOutput, GitError> {
        self.seen.lock().unwrap().push(inv.clone());
        if self.block_until_cancelled {
            inv.cancel.cancelled().await;
            return Err(GitError::Cancelled);
        }
        let has = |s: &str| inv.args.iter().any(|a| a == s);
        let stdout: &[u8] = if has("--is-bare-repository") {
            b"false\n/fake/.git\n/fake/.git\n"
        } else if has("--show-toplevel") {
            b"/fake\n"
        } else if has("status") {
            b"# branch.oid (initial)\0# branch.head main\0"
        } else {
            b""
        };
        Ok(GitOutput {
            code: Some(0),
            stdout: stdout.to_vec(),
            ..GitOutput::default()
        })
    }
}

#[tokio::test]
async fn every_invocation_through_a_custom_runner_is_hardened_argv() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeRunner::default());
    let client = GitClient::new(fake.clone(), GitOptions::default());
    let repo = GitRepo::discover(&client, tmp.path()).await.unwrap();
    assert_eq!(repo.root(), std::path::Path::new("/fake"));
    let st = repo.status(StatusOptions::default()).await.unwrap();
    assert_eq!(st.branch.head.as_deref(), Some("main"));

    let seen = fake.seen.lock().unwrap();
    assert!(seen.len() >= 4);
    for inv in seen.iter() {
        assert_eq!(inv.args[0], "--no-pager", "{:?}", inv.args);
        let joined = inv.args.join(" ");
        assert!(joined.contains("-c core.fsmonitor=false"), "{joined}");
        assert!(joined.contains("-c core.hooksPath=/dev/null"), "{joined}");
        assert!(joined.contains("-c protocol.ext.allow=never"), "{joined}");
        // No shell strings: every element is a discrete argument.
        assert!(inv.args.iter().all(|a| !a.contains('\0')));
    }
    // The status call also ran the config scan before the real command.
    let status_pos = seen
        .iter()
        .position(|i| i.args.iter().any(|a| a == "status"))
        .unwrap();
    assert!(seen[status_pos - 1].args.iter().any(|a| a == "--name-only"));
}

#[tokio::test]
async fn cancelling_a_client_cancels_its_operations() {
    let tmp = tempfile::tempdir().unwrap();
    let blocking = GitClient::new(
        Arc::new(FakeRunner {
            block_until_cancelled: true,
            ..FakeRunner::default()
        }),
        GitOptions::default(),
    );
    let token = CancellationToken::new();
    let scoped = blocking.with_cancel(token.clone());
    let path = tmp.path().to_path_buf();
    let task = tokio::spawn(async move { GitRepo::discover(&scoped, &path).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!task.is_finished());
    token.cancel();
    let res = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(res, Err(GitError::Cancelled)));
}

#[tokio::test]
async fn lock_contention_is_retried_then_succeeds() {
    #[derive(Debug, Default)]
    struct Flaky {
        calls: Mutex<u32>,
    }
    #[async_trait]
    impl GitCommandRunner for Flaky {
        async fn run(&self, _inv: GitInvocation) -> Result<GitOutput, GitError> {
            let mut n = self.calls.lock().unwrap();
            *n += 1;
            if *n < 3 {
                Ok(GitOutput {
                    code: Some(128),
                    stderr: b"fatal: Unable to create '/r/.git/index.lock': File exists.".to_vec(),
                    ..GitOutput::default()
                })
            } else {
                Ok(GitOutput {
                    code: Some(0),
                    stdout: b"abc\n".to_vec(),
                    ..GitOutput::default()
                })
            }
        }
    }
    let flaky = Arc::new(Flaky::default());
    let client = GitClient::new(flaky.clone(), GitOptions::default());
    let tmp = tempfile::tempdir().unwrap();
    let res = GitRepo::discover(&client, tmp.path()).await;
    // The scripted output is not valid discovery output, but the retries ran.
    assert!(res.is_err());
    assert_eq!(*flaky.calls.lock().unwrap(), 3);
}
