//! Integration tests for the container executor against a real Docker
//! daemon. They SKIP (with a printed reason) when the daemon is unreachable
//! or no small image is already present locally. Nothing is ever pulled.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use craft_domain::ids::ExecutorId;
use craft_execution::container::{
    ContainerConfig, ContainerExecutor, NetworkMode, cleanup_orphans,
};
use craft_execution::{
    CommandSpec, DestroyOptions, EnvPolicy, ExecContext, ExecutionError, ExecutionPolicy, Executor,
    ExecutorKind, HostEnv, ListOptions, MemoryAuditSink, OutputChunk, ProcessLimits, Termination,
    WorkspaceSpec, WriteOptions,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn docker(args: &[&str]) -> bool {
    Command::new("docker")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn docker_available() -> Result<(), String> {
    Command::new("docker")
        .arg("info")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("docker binary not runnable: {e}"))
        .and_then(|s| {
            if s.success() {
                Ok(())
            } else {
                Err("`docker info` failed (daemon unreachable)".to_owned())
            }
        })
}

fn local_image() -> Result<&'static str, String> {
    ["alpine:3.20", "alpine:latest"]
        .into_iter()
        .find(|i| docker(&["image", "inspect", i]))
        .ok_or_else(|| {
            "neither alpine:3.20 nor alpine:latest is present locally (not pulling)".to_owned()
        })
}

/// Removes the container even if the test fails.
struct Cleanup(String);

impl Drop for Cleanup {
    fn drop(&mut self) {
        docker(&["rm", "-f", &self.0]);
    }
}

struct Setup {
    executor: Arc<ContainerExecutor>,
    audit: Arc<MemoryAuditSink>,
    policy: Arc<ExecutionPolicy>,
    dir: tempfile::TempDir,
    id: ExecutorId,
    _cleanup: Cleanup,
}

impl Setup {
    fn host(&self) -> &Path {
        self.dir.path()
    }

    async fn start(&self) {
        self.executor
            .workspaces()
            .unwrap()
            .create_workspace(WorkspaceSpec::at(self.host()), &ExecContext::new())
            .await
            .unwrap();
    }

    async fn run(&self, spec: CommandSpec) -> craft_execution::CommandOutput {
        self.executor
            .commands()
            .unwrap()
            .execute_command(spec, &ExecContext::new())
            .await
            .unwrap()
    }
}

fn setup_with(
    customize: impl FnOnce(&mut ContainerConfig),
    env_policy: EnvPolicy,
) -> Option<Setup> {
    if let Err(reason) = docker_available() {
        eprintln!("SKIPPED: {reason}");
        return None;
    }
    let image = match local_image() {
        Ok(i) => i,
        Err(reason) => {
            eprintln!("SKIPPED: {reason}");
            return None;
        }
    };
    let dir = tempfile::tempdir().unwrap();
    let audit = Arc::new(MemoryAuditSink::new(500));
    let policy = Arc::new(
        ExecutionPolicy::builder([dir.path().to_path_buf()])
            .host_env(HostEnv::Fixed(BTreeMap::new()))
            .env_policy(env_policy)
            .limits(ProcessLimits {
                kill_grace: Duration::from_millis(500),
                ..ProcessLimits::default()
            })
            .audit_sink(audit.clone())
            .build()
            .unwrap(),
    );
    let mut config = ContainerConfig::new(image);
    customize(&mut config);
    let id = ExecutorId::new();
    let cleanup = Cleanup(format!("craft-{id}"));
    let executor = Arc::new(ContainerExecutor::new(id, config, policy.clone()));
    Some(Setup {
        executor,
        audit,
        policy,
        dir,
        id,
        _cleanup: cleanup,
    })
}

fn setup() -> Option<Setup> {
    setup_with(|_| {}, EnvPolicy::default())
}

macro_rules! require {
    ($e:expr) => {
        match $e {
            Some(v) => v,
            None => return,
        }
    };
}

fn container_exists(name: &str) -> bool {
    docker(&["inspect", name])
}

#[tokio::test]
async fn lifecycle_create_exec_destroy() {
    let s = require!(setup());
    // Nothing is started implicitly.
    let err = s
        .executor
        .commands()
        .unwrap()
        .execute_command(CommandSpec::argv(["true"]), &ExecContext::new())
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::InvalidState(_)), "{err}");
    assert!(!s.executor.is_started());

    s.start().await;
    assert!(s.executor.is_started());
    assert!(container_exists(s.executor.container_name()));
    // Starting twice is refused.
    let err = s
        .executor
        .workspaces()
        .unwrap()
        .create_workspace(WorkspaceSpec::at(s.host()), &ExecContext::new())
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::InvalidState(_)), "{err}");

    let out = s.run(CommandSpec::argv(["echo", "$(id); `x` && y"])).await;
    assert!(out.success());
    assert_eq!(out.stdout.trim(), "$(id); `x` && y");
    let out = s.run(CommandSpec::shell("echo a; exit 3")).await;
    assert_eq!((out.stdout.trim(), out.exit_code), ("a", Some(3)));
    let out = s.run(CommandSpec::argv(["pwd"])).await;
    assert_eq!(out.stdout.trim(), "/workspace");

    let info = s
        .executor
        .workspaces()
        .unwrap()
        .inspect_workspace(s.host(), &ExecContext::new())
        .await
        .unwrap();
    assert!(info.exists);
    assert_eq!(
        info.backend_id.as_deref(),
        Some(s.executor.container_name())
    );

    s.executor
        .workspaces()
        .unwrap()
        .destroy_workspace(s.host(), DestroyOptions::default(), &ExecContext::new())
        .await
        .unwrap();
    assert!(!container_exists(s.executor.container_name()));
    assert!(!s.executor.is_started());
    let err = s
        .executor
        .commands()
        .unwrap()
        .execute_command(CommandSpec::argv(["true"]), &ExecContext::new())
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::InvalidState(_)));
}

#[tokio::test]
async fn host_mount_must_be_inside_policy_roots() {
    let s = require!(setup());
    let err = s
        .executor
        .workspaces()
        .unwrap()
        .create_workspace(WorkspaceSpec::at("/etc"), &ExecContext::new())
        .await
        .unwrap_err();
    assert!(err.is_denied(), "{err}");
    assert!(!container_exists(s.executor.container_name()));
}

#[tokio::test]
async fn environment_and_cwd() {
    let s = require!(setup_with(
        |_| {},
        EnvPolicy::default().grant(["DEPLOY_TOKEN"])
    ));
    s.start().await;
    std::fs::create_dir(s.host().join("sub")).unwrap();
    let out = s
        .run(
            CommandSpec::shell("echo \"$PLAIN|$DEPLOY_TOKEN|$OTHER_SECRET|$HOME\"")
                .env("PLAIN", "x y; $(id)")
                .env("DEPLOY_TOKEN", "dummy-token-1")
                .env("OTHER_SECRET", "dummy-secret-2"),
        )
        .await;
    let line = out.stdout.trim();
    assert!(line.starts_with("x y; $(id)|dummy-token-1||"), "{line}");
    let rec = s
        .audit
        .records()
        .into_iter()
        .rfind(|r| r.action == craft_execution::AuditAction::Command)
        .unwrap();
    assert_eq!(rec.env_stripped, vec!["OTHER_SECRET".to_owned()]);
    let json = serde_json::to_string(&s.audit.records()).unwrap();
    assert!(!json.contains("dummy-token-1") && !json.contains("dummy-secret-2"));

    let out = s.run(CommandSpec::argv(["pwd"]).cwd("sub")).await;
    assert_eq!(out.stdout.trim(), "/workspace/sub");
    for bad in ["..", "/etc", "sub/../.."] {
        let err = s
            .executor
            .commands()
            .unwrap()
            .execute_command(CommandSpec::argv(["pwd"]).cwd(bad), &ExecContext::new())
            .await
            .unwrap_err();
        assert!(err.is_denied(), "{bad}: {err}");
    }
}

#[tokio::test]
async fn bind_mount_is_visible_both_ways() {
    let s = require!(setup());
    s.start().await;
    std::fs::write(s.host().join("from_host.txt"), "host says hi").unwrap();
    let out = s.run(CommandSpec::argv(["cat", "from_host.txt"])).await;
    assert_eq!(out.stdout, "host says hi");
    let out = s
        .run(CommandSpec::shell("echo container > from_container.txt"))
        .await;
    assert!(out.success());
    assert_eq!(
        std::fs::read_to_string(s.host().join("from_container.txt")).unwrap(),
        "container\n"
    );
}

#[tokio::test]
async fn stdin_is_forwarded() {
    let s = require!(setup());
    s.start().await;
    let out = s
        .run(CommandSpec::argv(["cat"]).stdin(b"through stdin".to_vec()))
        .await;
    assert_eq!(out.stdout, "through stdin");
}

#[tokio::test]
async fn file_operations_roundtrip_and_confinement() {
    let s = require!(setup());
    s.start().await;
    let fs = s.executor.files().unwrap();
    let ctx = ExecContext::new();

    // Write with parents, read back (binary-safe), overwrite semantics.
    let binary: Vec<u8> = (0..=255u8).chain([0, 10, 13, 255]).collect();
    let outcome = fs
        .write_file(
            Path::new("a/b/data.bin"),
            &binary,
            WriteOptions {
                create_parents: true,
                overwrite: true,
            },
            &ctx,
        )
        .await
        .unwrap();
    assert!(outcome.created);
    assert_eq!(outcome.bytes_written, binary.len() as u64);
    assert_eq!(
        fs.read_file(Path::new("a/b/data.bin"), None, &ctx)
            .await
            .unwrap(),
        binary
    );
    // Visible on the host through the mount.
    assert_eq!(
        std::fs::read(s.host().join("a/b/data.bin")).unwrap(),
        binary
    );
    let again = fs
        .write_file(
            Path::new("a/b/data.bin"),
            b"v2",
            WriteOptions::default(),
            &ctx,
        )
        .await
        .unwrap();
    assert!(!again.created);
    let err = fs
        .write_file(
            Path::new("a/b/data.bin"),
            b"v3",
            WriteOptions {
                create_parents: false,
                overwrite: false,
            },
            &ctx,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::AlreadyExists { .. }), "{err}");
    let err = fs
        .write_file(Path::new("nope/x"), b"v", WriteOptions::default(), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::NotFound { .. }), "{err}");
    assert_eq!(
        fs.read_file(Path::new("a/b/data.bin"), None, &ctx)
            .await
            .unwrap(),
        b"v2"
    );

    // Atomicity leaves no temporary files.
    let listing = fs
        .list_files(
            Path::new("."),
            ListOptions {
                recursive: true,
                max_entries: 100,
            },
            &ctx,
        )
        .await
        .unwrap();
    let paths: Vec<&str> = listing.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["a", "a/b", "a/b/data.bin"]);
    assert!(!paths.iter().any(|p| p.contains(".craft-tmp")));
    let non_recursive = fs
        .list_files(Path::new("a"), ListOptions::default(), &ctx)
        .await
        .unwrap();
    assert_eq!(non_recursive.entries.len(), 1);
    assert_eq!(non_recursive.entries[0].path, "b");
    let capped = fs
        .list_files(
            Path::new("."),
            ListOptions {
                recursive: true,
                max_entries: 1,
            },
            &ctx,
        )
        .await
        .unwrap();
    assert!(capped.truncated && capped.entries.len() == 1);

    // stat / mkdir / remove.
    let st = fs.stat(Path::new("a/b/data.bin"), &ctx).await.unwrap();
    assert_eq!((st.kind, st.size), (craft_execution::FileKind::File, 2));
    assert!(st.modified.is_some() && !st.readonly);
    fs.create_dir(Path::new("d1/d2"), true, &ctx).await.unwrap();
    assert!(s.host().join("d1/d2").is_dir());
    let err = fs
        .create_dir(Path::new("d1"), false, &ctx)
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::AlreadyExists { .. }), "{err}");
    let err = fs.remove(Path::new("d1"), false, &ctx).await.unwrap_err();
    assert!(
        !err.is_denied(),
        "non-empty dir without recursive fails: {err}"
    );
    fs.remove(Path::new("d1"), true, &ctx).await.unwrap();
    assert!(!s.host().join("d1").exists());
    let err = fs.remove(Path::new("d1"), true, &ctx).await.unwrap_err();
    assert!(matches!(err, ExecutionError::NotFound { .. }));
    let err = fs
        .read_file(Path::new("missing.txt"), None, &ctx)
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::NotFound { .. }), "{err}");

    // Removing a symlink removes the link, never the target.
    std::fs::write(s.host().join("target.txt"), "keep").unwrap();
    s.run(CommandSpec::argv(["ln", "-s", "target.txt", "link"]))
        .await;
    fs.remove(Path::new("link"), false, &ctx).await.unwrap();
    assert!(s.host().join("target.txt").exists());
    assert!(std::fs::symlink_metadata(s.host().join("link")).is_err());

    // Size cap.
    fs.write_file(
        Path::new("big.txt"),
        &[b'x'; 2048],
        WriteOptions::default(),
        &ctx,
    )
    .await
    .unwrap();
    let err = fs
        .read_file(Path::new("big.txt"), Some(100), &ctx)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            ExecutionError::TooLarge {
                limit: 100,
                size: 2048,
                ..
            }
        ),
        "{err}"
    );
    assert_eq!(
        fs.read_file(Path::new("big.txt"), Some(2048), &ctx)
            .await
            .unwrap()
            .len(),
        2048
    );

    // Confinement and sensitive paths (lexical, container side).
    for bad in [
        "../outside",
        "/etc/passwd",
        "a/../../x",
        ".env",
        "sub/.ssh/id_rsa",
    ] {
        let r = fs.read_file(Path::new(bad), None, &ctx).await;
        assert!(
            r.as_ref().is_err_and(ExecutionError::is_denied),
            "{bad}: {r:?}"
        );
        let w = fs
            .write_file(Path::new(bad), b"x", WriteOptions::default(), &ctx)
            .await;
        assert!(
            w.as_ref().is_err_and(ExecutionError::is_denied),
            "{bad}: {w:?}"
        );
    }
    let err = fs.remove(Path::new("."), true, &ctx).await.unwrap_err();
    assert!(err.is_denied(), "{err}");
    assert!(
        fs.list_files(Path::new("/etc"), ListOptions::default(), &ctx)
            .await
            .unwrap_err()
            .is_denied()
    );

    // Mutations and denials are audited.
    let actions: Vec<_> = s.audit.records().iter().map(|r| r.action).collect();
    assert!(actions.contains(&craft_execution::AuditAction::FileWrite));
    assert!(actions.contains(&craft_execution::AuditAction::FileRemove));
    assert!(actions.contains(&craft_execution::AuditAction::DirCreate));
    assert!(actions.contains(&craft_execution::AuditAction::ReadDenied));
}

#[tokio::test]
async fn hostile_file_names_are_inert() {
    let s = require!(setup());
    s.start().await;
    let fs = s.executor.files().unwrap();
    let ctx = ExecContext::new();
    let name = "x'; touch pwned; echo '$(touch pwned2)";
    fs.write_file(Path::new(name), b"safe", WriteOptions::default(), &ctx)
        .await
        .unwrap();
    assert_eq!(
        fs.read_file(Path::new(name), None, &ctx).await.unwrap(),
        b"safe"
    );
    assert!(!s.host().join("pwned").exists());
    assert!(!s.host().join("pwned2").exists());
    fs.remove(Path::new(name), false, &ctx).await.unwrap();
    // A name that looks like an option is still just a file name.
    fs.write_file(Path::new("-rf"), b"o", WriteOptions::default(), &ctx)
        .await
        .unwrap();
    assert!(s.host().join("-rf").exists());
}

#[tokio::test]
async fn output_is_truncated_with_flags() {
    let s = require!(setup());
    s.start().await;
    let out = s
        .run(CommandSpec::shell("head -c 50000 /dev/zero | tr '\\0' a").max_output_bytes(1000))
        .await;
    assert!(out.success());
    assert_eq!(out.stdout.len(), 1000);
    assert!(out.stdout_truncated);
    assert_eq!(out.stdout_total_bytes, 50_000);
}

async fn assert_no_sleep(s: &Setup, marker: &str) {
    for _ in 0..30 {
        let ps = s.run(CommandSpec::argv(["ps", "-o", "args"])).await;
        if !ps.stdout.contains(marker) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let ps = s.run(CommandSpec::argv(["ps", "-o", "pid,args"])).await;
    panic!(
        "process `{marker}` survived in the container:\n{}",
        ps.stdout
    );
}

#[tokio::test]
async fn timeout_kills_the_whole_tree_inside_the_container() {
    let s = require!(setup());
    s.start().await;
    let started = std::time::Instant::now();
    let out = s
        .run(CommandSpec::shell("sleep 7654 & sleep 7655; wait").timeout(Duration::from_secs(2)))
        .await;
    assert_eq!(out.termination, Termination::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_no_sleep(&s, "sleep 7654").await;
    assert_no_sleep(&s, "sleep 7655").await;
    // The pid file wrapper cleaned up after itself.
    let out = s
        .run(CommandSpec::shell(
            "ls /tmp/.craft-exec-* 2>/dev/null | wc -l",
        ))
        .await;
    // Only this very command's own pid file remains.
    assert_eq!(out.stdout.trim(), "1");
}

#[tokio::test]
async fn cancellation_kills_the_tree_inside_the_container() {
    let s = require!(setup());
    s.start().await;
    let (tx, mut rx) = mpsc::channel::<OutputChunk>(8);
    let token = CancellationToken::new();
    let ctx = ExecContext::new()
        .with_cancel(token.clone())
        .with_output(tx);
    let exec = s.executor.clone();
    let task = tokio::spawn(async move {
        exec.commands()
            .unwrap()
            .execute_command(
                CommandSpec::shell("echo up; sleep 8765 & sleep 8766; wait"),
                &ctx,
            )
            .await
    });
    // Deterministic: "up" is printed before the sleeps start.
    let chunk = rx.recv().await.unwrap();
    assert_eq!(String::from_utf8_lossy(&chunk.data).trim(), "up");
    token.cancel();
    let out = task.await.unwrap().unwrap();
    assert_eq!(out.termination, Termination::Cancelled);
    assert_no_sleep(&s, "sleep 8765").await;
    assert_no_sleep(&s, "sleep 8766").await;
}

#[tokio::test]
async fn concurrent_execs() {
    let s = require!(setup());
    s.start().await;
    let mut tasks = Vec::new();
    for i in 0..8 {
        let exec = s.executor.clone();
        tasks.push(tokio::spawn(async move {
            exec.commands()
                .unwrap()
                .execute_command(
                    CommandSpec::argv(["echo", &i.to_string()]),
                    &ExecContext::new(),
                )
                .await
                .unwrap()
        }));
    }
    for (i, t) in tasks.into_iter().enumerate() {
        assert_eq!(t.await.unwrap().stdout.trim(), i.to_string());
    }
}

#[tokio::test]
async fn read_only_rootfs_and_non_root_user() {
    let s = require!(setup_with(
        |c| {
            c.read_only_rootfs = true;
            c.user = Some("1234:1234".to_owned());
        },
        EnvPolicy::default(),
    ));
    // The non-root user needs access to the bind-mounted directory.
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(s.host(), std::fs::Permissions::from_mode(0o777)).unwrap();
    }
    s.start().await;
    let out = s.run(CommandSpec::argv(["id", "-u"])).await;
    assert_eq!(out.stdout.trim(), "1234");
    let out = s.run(CommandSpec::shell("touch /etc/craft-test")).await;
    assert!(!out.success(), "rootfs must be read-only: {out:?}");
    let out = s
        .run(CommandSpec::shell("touch /tmp/ok && touch /workspace/ok"))
        .await;
    assert!(out.success(), "tmpfs and workspace stay writable: {out:?}");
    // The wrapper's pid file lives on the tmpfs, so tree kill still works.
    let out = s
        .run(CommandSpec::shell("sleep 6543 & wait").timeout(Duration::from_secs(1)))
        .await;
    assert_eq!(out.termination, Termination::TimedOut);
    assert_no_sleep(&s, "sleep 6543").await;
    // Capabilities are dropped.
    let out = s
        .run(CommandSpec::shell("grep CapEff /proc/self/status"))
        .await;
    assert!(out.stdout.contains("0000000000000000"), "{}", out.stdout);
}

#[tokio::test]
async fn network_none_has_only_loopback() {
    let s = require!(setup_with(
        |c| c.network = NetworkMode::None,
        EnvPolicy::default()
    ));
    s.start().await;
    let out = s.run(CommandSpec::shell("ls /sys/class/net")).await;
    assert_eq!(out.stdout.trim(), "lo");
}

#[tokio::test]
async fn resource_limit_flags_are_applied() {
    let s = require!(setup_with(
        |c| {
            c.memory = Some("64m".to_owned());
            c.cpus = Some(0.5);
            c.pids_limit = Some(64);
        },
        EnvPolicy::default()
    ));
    s.start().await;
    assert!(s.executor.capabilities().resource_limits);
    let inspect = |field: &str| {
        let out = Command::new("docker")
            .args(["inspect", "--format", field, s.executor.container_name()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    assert_eq!(inspect("{{.HostConfig.Memory}}"), "67108864");
    assert_eq!(inspect("{{.HostConfig.NanoCpus}}"), "500000000");
    assert_eq!(inspect("{{.HostConfig.PidsLimit}}"), "64");
    assert_eq!(inspect("{{.HostConfig.NetworkMode}}"), "bridge");
    let out = s.run(CommandSpec::argv(["echo", "ok"])).await;
    assert!(out.success());
}

#[tokio::test]
async fn hardening_flags_are_applied() {
    let s = require!(setup());
    s.start().await;
    let inspect = |field: &str| {
        let out = Command::new("docker")
            .args(["inspect", "--format", field, s.executor.container_name()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    assert!(inspect("{{.HostConfig.CapDrop}}").contains("ALL"));
    assert!(inspect("{{.HostConfig.SecurityOpt}}").contains("no-new-privileges"));
    assert_eq!(
        inspect("{{index .Config.Labels \"craft.managed\"}}"),
        "true"
    );
    assert_eq!(
        inspect("{{index .Config.Labels \"craft.executor\"}}"),
        s.id.to_string()
    );
}

#[tokio::test]
async fn audit_redacts_secrets_in_commands() {
    let s = require!(setup());
    s.start().await;
    // Assembled at runtime so no key-shaped literal exists in source.
    let secret = format!("{}{}", "dummy-secret-", "value-424242");
    s.policy.redactor().register_secret(&secret);
    let out = s.run(CommandSpec::argv(["echo", &secret])).await;
    assert!(out.success());
    let json = serde_json::to_string(&s.audit.records()).unwrap();
    assert!(!json.contains(&secret), "{json}");
    assert!(json.contains("[REDACTED]"));
}

#[tokio::test]
async fn shutdown_is_idempotent_and_removes_the_container() {
    let s = require!(setup());
    s.executor.shutdown().await.unwrap(); // never started: no-op
    s.start().await;
    s.executor.shutdown().await.unwrap();
    assert!(!container_exists(s.executor.container_name()));
    s.executor.shutdown().await.unwrap();
}

#[tokio::test]
async fn orphans_are_found_by_label_and_removed() {
    let s = require!(setup());
    s.start().await;
    let name = s.executor.container_name().to_owned();
    // Simulate a crashed daemon: the executor never runs its cleanup.
    let id = s.id;
    // Leaking one strong reference means Drop never runs.
    std::mem::forget(s.executor.clone());
    assert!(container_exists(&name));
    // A different executor's id matches nothing.
    let none = cleanup_orphans("docker", Some(&ExecutorId::new()))
        .await
        .unwrap();
    assert!(none.is_empty());
    let removed = cleanup_orphans("docker", Some(&id)).await.unwrap();
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert!(!container_exists(&name));
}

#[tokio::test]
async fn drop_removes_a_running_container_best_effort() {
    let s = require!(setup());
    s.start().await;
    let name = s.executor.container_name().to_owned();
    let Setup {
        executor,
        _cleanup,
        dir,
        ..
    } = s;
    drop(executor);
    for _ in 0..100 {
        if !container_exists(&name) {
            drop(dir);
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("container {name} survived executor drop");
}

#[tokio::test]
async fn unsupported_capabilities_are_reported_honestly() {
    let s = require!(setup());
    assert_eq!(s.executor.kind(), ExecutorKind::Container);
    s.executor.check_consistency().unwrap();
    let caps = s.executor.capabilities();
    assert!(caps.commands && caps.files && caps.workspaces);
    assert!(!caps.processes && !caps.snapshots && !caps.pty && !caps.sandboxed);
    assert!(caps.filesystem_isolation && caps.network_policy);
    assert!(s.executor.processes().is_none());
    assert!(s.executor.snapshots().is_none());
}
