//! Black-box tests for `SshExecutor`.
//!
//! IMPORTANT: none of these tests talk to a real SSH server. They cover
//! construction/validation, capability reporting, policy denials (which must
//! happen *before* any process is spawned), and an end-to-end run against a
//! **fake `ssh` shim** that skips the option list and executes the remote
//! command string locally with `/bin/sh`. The shim exercises the quoting, the
//! helper scripts and the result parsing, but proves nothing about real SSH
//! transport, host-key handling or remote-system differences.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;

use craft_execution::remote::{SshConfig, SshExecutor};
use craft_execution::{
    Capability, CommandSpec, ExecContext, ExecutionError, ExecutionPolicy, Executor, ExecutorKind,
    HostEnv, MemoryAuditSink, PathDenial, ProcessSpec, Termination, WriteOptions,
};

struct Setup {
    _local_root: tempfile::TempDir,
    audit: Arc<MemoryAuditSink>,
    policy: Arc<ExecutionPolicy>,
}

fn setup() -> Setup {
    let local_root = tempfile::tempdir().unwrap();
    let audit = Arc::new(MemoryAuditSink::new(100));
    let policy = Arc::new(
        ExecutionPolicy::builder([local_root.path().to_path_buf()])
            .host_env(HostEnv::Fixed(std::collections::BTreeMap::new()))
            .audit_sink(audit.clone())
            .build()
            .unwrap(),
    );
    Setup {
        _local_root: local_root,
        audit,
        policy,
    }
}

fn config_with_binary(binary: &str) -> SshConfig {
    let mut cfg = SshConfig::new("build.example.org", [PathBuf::from("/srv/ws")]);
    cfg.ssh_binary = PathBuf::from(binary);
    cfg
}

const MISSING_BINARY: &str = "/nonexistent/craft-test-ssh";

#[test]
fn construction_validates_configuration() {
    let s = setup();
    let ok = SshConfig::new("example.org", [PathBuf::from("/srv/ws")]);
    assert!(SshExecutor::new(ok.clone(), s.policy.clone()).is_ok());

    let mut bad = ok.clone();
    bad.host = "-oProxyCommand=evil".into();
    assert!(SshExecutor::new(bad, s.policy.clone()).is_err());

    let mut bad = ok.clone();
    bad.user = Some("a b".into());
    assert!(SshExecutor::new(bad, s.policy.clone()).is_err());

    let mut bad = ok.clone();
    bad.port = Some(0);
    assert!(SshExecutor::new(bad, s.policy.clone()).is_err());

    let mut bad = ok.clone();
    bad.identity_file = Some(PathBuf::from("relative/key"));
    assert!(SshExecutor::new(bad, s.policy.clone()).is_err());

    let mut bad = ok.clone();
    bad.remote_roots.clear();
    assert!(SshExecutor::new(bad, s.policy.clone()).is_err());

    let mut bad = ok.clone();
    bad.remote_roots = vec![PathBuf::from("relative")];
    assert!(SshExecutor::new(bad, s.policy.clone()).is_err());

    let mut bad = ok;
    bad.client_env_passthrough = vec!["BAD NAME".into()];
    assert!(SshExecutor::new(bad, s.policy.clone()).is_err());
}

#[test]
fn capabilities_are_honest_and_consistent() {
    let s = setup();
    let exec = SshExecutor::new(config_with_binary("ssh"), s.policy).unwrap();
    exec.check_consistency().unwrap();
    assert_eq!(exec.kind(), ExecutorKind::Remote);
    let caps = exec.capabilities();
    assert!(caps.commands && caps.files);
    assert!(!caps.processes && !caps.workspaces && !caps.snapshots);
    assert!(!caps.pty, "no pty is requested");
    assert!(!caps.process_tree_kill);
    assert!(!caps.sandboxed);
    assert!(!caps.filesystem_isolation);
    assert!(exec.commands().is_some());
    assert!(exec.files().is_some());
    assert!(exec.processes().is_none());
    assert!(exec.workspaces().is_none());
    assert!(exec.snapshots().is_none());
    // Callers that go through the capability model get `Unsupported`.
    let err = exec
        .processes()
        .map(|_| ())
        .ok_or(ExecutionError::unsupported(Capability::Processes))
        .unwrap_err();
    assert!(err.is_unsupported());
    // Keep the type in the public surface honest.
    let _ = ProcessSpec::argv(["true"]);
}

#[tokio::test]
async fn denials_happen_before_any_process_is_spawned() {
    let s = setup();
    // A missing ssh binary would surface as `Spawn`; denials must win.
    let exec = SshExecutor::new(config_with_binary(MISSING_BINARY), s.policy.clone()).unwrap();
    let files = exec.files().unwrap();
    let ctx = ExecContext::new();

    for (path, reason) in [
        ("/etc/passwd", PathDenial::OutsideRoots),
        ("../outside", PathDenial::OutsideRoots),
        ("a/../../..", PathDenial::OutsideRoots),
        ("/srv/ws2/file", PathDenial::OutsideRoots),
        ("/srv/ws/.env", PathDenial::Sensitive),
        ("/srv/ws/.ssh/id_rsa", PathDenial::Sensitive),
        ("a\nb", PathDenial::Invalid),
        ("", PathDenial::Invalid),
    ] {
        let err = files
            .read_file(path.as_ref(), None, &ctx)
            .await
            .unwrap_err();
        match err {
            ExecutionError::PathDenied { reason: got, .. } => {
                assert_eq!(got, reason, "{path:?}");
            }
            other => panic!("{path:?}: expected denial, got {other}"),
        }
    }

    // Writes to git hooks are denied (write-only rule).
    let err = files
        .write_file(
            "/srv/ws/.git/hooks/pre-commit".as_ref(),
            b"x",
            WriteOptions::default(),
            &ctx,
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        ExecutionError::PathDenied {
            reason: PathDenial::Sensitive,
            ..
        }
    ));

    // Removing a root is refused without any remote call.
    let err = files
        .remove("/srv/ws".as_ref(), true, &ctx)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        ExecutionError::PathDenied {
            reason: PathDenial::WorkspaceRoot,
            ..
        }
    ));

    // Command-level rejections.
    let commands = exec.commands().unwrap();
    for spec in [
        CommandSpec::argv(Vec::<String>::new()),
        CommandSpec::argv(["FOO=bar", "sh"]),
        CommandSpec::argv(["ls\0"]),
    ] {
        let err = commands.execute_command(spec, &ctx).await.unwrap_err();
        assert!(matches!(err, ExecutionError::CommandRejected(_)), "{err}");
    }
    let err = commands
        .execute_command(CommandSpec::argv(["ls"]).cwd("/etc"), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::PathDenied { .. }), "{err}");

    // Denials are audited; nothing was spawned.
    assert!(!s.audit.records().is_empty());
}

#[tokio::test]
async fn permitted_operations_do_reach_the_ssh_binary() {
    let s = setup();
    let exec = SshExecutor::new(config_with_binary(MISSING_BINARY), s.policy).unwrap();
    let err = exec
        .commands()
        .unwrap()
        .execute_command(CommandSpec::argv(["ls"]), &ExecContext::new())
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::Spawn { .. }), "{err}");
}

#[tokio::test]
async fn shell_can_be_disabled_by_policy() {
    let local_root = tempfile::tempdir().unwrap();
    let policy = Arc::new(
        ExecutionPolicy::builder([local_root.path().to_path_buf()])
            .allow_shell(false)
            .build()
            .unwrap(),
    );
    let exec = SshExecutor::new(config_with_binary(MISSING_BINARY), policy).unwrap();
    let err = exec
        .commands()
        .unwrap()
        .execute_command(CommandSpec::shell("true"), &ExecContext::new())
        .await
        .unwrap_err();
    assert!(matches!(err, ExecutionError::CommandRejected(_)));
}

/// End-to-end through a fake `ssh` shim (Unix only; see the file header).
#[cfg(unix)]
mod shim {
    use std::os::unix::fs::PermissionsExt;

    use craft_execution::{FileKind, ListOptions};

    use super::*;

    struct Shim {
        _bin_dir: tempfile::TempDir,
        remote_root: tempfile::TempDir,
        outside: tempfile::TempDir,
        exec: SshExecutor,
        audit: Arc<MemoryAuditSink>,
        argv_log: PathBuf,
    }

    fn shim() -> Shim {
        let s = setup();
        let bin_dir = tempfile::tempdir().unwrap();
        let argv_log = bin_dir.path().join("argv.log");
        let script = bin_dir.path().join("ssh");
        // Skip options up to `--`, drop the destination, run the command.
        let body = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n\
             while [ $# -gt 0 ]; do\n  case \"$1\" in\n    -o|-i|-p) shift 2 ;;\n    --) shift; break ;;\n    *) shift ;;\n  esac\ndone\nshift\nexec /bin/sh -c \"$1\"\n",
            argv_log.display()
        );
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let remote_root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(remote_root.path()).unwrap();
        let mut cfg = SshConfig::new("shim.invalid", [root]);
        cfg.ssh_binary = script;
        let exec = SshExecutor::new(cfg, s.policy).unwrap();
        Shim {
            _bin_dir: bin_dir,
            remote_root,
            outside,
            exec,
            audit: s.audit,
            argv_log,
        }
    }

    fn root(s: &Shim) -> PathBuf {
        std::fs::canonicalize(s.remote_root.path()).unwrap()
    }

    #[tokio::test]
    async fn commands_cwd_env_quoting_and_stdin() {
        let s = shim();
        let ctx = ExecContext::new();
        let commands = s.exec.commands().unwrap();
        std::fs::create_dir(root(&s).join("sub dir")).unwrap();

        let out = commands
            .execute_command(
                CommandSpec::argv(["printf", "%s|", "it's", "$(id)", "a;b", "-n", "x y"]),
                &ctx,
            )
            .await
            .unwrap();
        assert!(out.success(), "{out:?}");
        assert_eq!(out.stdout, "it's|$(id)|a;b|-n|x y|");

        let out = commands
            .execute_command(CommandSpec::argv(["pwd"]).cwd("sub dir"), &ctx)
            .await
            .unwrap();
        assert!(out.stdout.trim().ends_with("/sub dir"), "{out:?}");

        let out = commands
            .execute_command(
                CommandSpec::shell("printf %s \"$MSG\"").env("MSG", "hi 'x' $USER; ls"),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(out.stdout, "hi 'x' $USER; ls");

        // Local allow-listed host variables are not forwarded; secrets are
        // stripped unless granted.
        let out = commands
            .execute_command(
                CommandSpec::shell("env").env("DEPLOY_TOKEN", "dummy-token-value"),
                &ctx,
            )
            .await
            .unwrap();
        assert!(!out.stdout.contains("DEPLOY_TOKEN"));
        assert!(!out.stdout.contains("dummy-token-value"));

        let out = commands
            .execute_command(
                CommandSpec::argv(["cat"]).stdin(b"from stdin".to_vec()),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(out.stdout, "from stdin");

        let out = commands
            .execute_command(CommandSpec::shell("exit 3"), &ctx)
            .await
            .unwrap();
        assert_eq!(out.exit_code, Some(3));

        // The option list reached the client in the documented order.
        let log = std::fs::read_to_string(&s.argv_log).unwrap();
        assert!(log.contains("BatchMode=yes"));
        assert!(log.contains("StrictHostKeyChecking=yes"));
        assert!(log.lines().any(|l| l == "shim.invalid"));
    }

    #[tokio::test]
    async fn timeout_kills_the_local_client() {
        let s = shim();
        let out = s
            .exec
            .commands()
            .unwrap()
            .execute_command(
                CommandSpec::argv(["sleep", "30"]).timeout(std::time::Duration::from_millis(400)),
                &ExecContext::new(),
            )
            .await
            .unwrap();
        assert_eq!(out.termination, Termination::TimedOut);
    }

    #[tokio::test]
    async fn file_round_trip_binary_atomic_and_flags() {
        let s = shim();
        let ctx = ExecContext::new();
        let files = s.exec.files().unwrap();
        let data: Vec<u8> = (0..=255u8).chain([0, 0, 255, b'\n', b'\'']).collect();

        let w = files
            .write_file(
                "nested/dir/file.bin".as_ref(),
                &data,
                WriteOptions {
                    create_parents: true,
                    overwrite: true,
                },
                &ctx,
            )
            .await
            .unwrap();
        assert!(w.created);
        assert_eq!(w.bytes_written, data.len() as u64);
        assert_eq!(
            std::fs::read(root(&s).join("nested/dir/file.bin")).unwrap(),
            data
        );
        assert_eq!(
            files
                .read_file("nested/dir/file.bin".as_ref(), None, &ctx)
                .await
                .unwrap(),
            data
        );

        // No temp files left behind.
        let leftovers: Vec<_> = std::fs::read_dir(root(&s).join("nested/dir"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers.len(), 1, "{leftovers:?}");

        // overwrite=false on an existing file.
        let err = files
            .write_file(
                "nested/dir/file.bin".as_ref(),
                b"x",
                WriteOptions {
                    create_parents: false,
                    overwrite: false,
                },
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ExecutionError::AlreadyExists { .. }), "{err}");

        // Replacing reports created = false.
        let w = files
            .write_file(
                "nested/dir/file.bin".as_ref(),
                b"new",
                WriteOptions::default(),
                &ctx,
            )
            .await
            .unwrap();
        assert!(!w.created);

        // Missing parent without create_parents.
        let err = files
            .write_file("missing/x".as_ref(), b"x", WriteOptions::default(), &ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, ExecutionError::NotFound { .. }), "{err}");

        // Size cap yields TooLarge, never truncation.
        let err = files
            .read_file("nested/dir/file.bin".as_ref(), Some(2), &ctx)
            .await
            .unwrap_err();
        assert!(
            matches!(err, ExecutionError::TooLarge { limit: 2, .. }),
            "{err}"
        );

        // Empty file.
        files
            .write_file("empty".as_ref(), b"", WriteOptions::default(), &ctx)
            .await
            .unwrap();
        assert!(
            files
                .read_file("empty".as_ref(), None, &ctx)
                .await
                .unwrap()
                .is_empty()
        );

        let err = files
            .read_file("nope".as_ref(), None, &ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, ExecutionError::NotFound { .. }), "{err}");
    }

    #[tokio::test]
    async fn list_stat_mkdir_remove() {
        let s = shim();
        let ctx = ExecContext::new();
        let files = s.exec.files().unwrap();
        files
            .create_dir("a/b/c".as_ref(), true, &ctx)
            .await
            .unwrap();
        let err = files
            .create_dir("a".as_ref(), false, &ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, ExecutionError::AlreadyExists { .. }), "{err}");
        let err = files
            .create_dir("x/y".as_ref(), false, &ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, ExecutionError::NotFound { .. }), "{err}");
        files
            .write_file("a/f.txt".as_ref(), b"hello", WriteOptions::default(), &ctx)
            .await
            .unwrap();
        std::fs::write(root(&s).join(".env"), "SECRET=dummy").unwrap();

        let top = files
            .list_files(".".as_ref(), ListOptions::default(), &ctx)
            .await
            .unwrap();
        let names: Vec<_> = top.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(names, ["a"], "sensitive .env is hidden: {names:?}");
        assert_eq!(top.entries[0].kind, FileKind::Directory);

        let deep = files
            .list_files(
                "a".as_ref(),
                ListOptions {
                    recursive: true,
                    max_entries: 100,
                },
                &ctx,
            )
            .await
            .unwrap();
        let names: Vec<_> = deep.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(names, ["b", "b/c", "f.txt"]);
        let capped = files
            .list_files(
                "a".as_ref(),
                ListOptions {
                    recursive: true,
                    max_entries: 1,
                },
                &ctx,
            )
            .await
            .unwrap();
        assert!(capped.truncated);
        assert_eq!(capped.entries.len(), 1);

        let st = files.stat("a/f.txt".as_ref(), &ctx).await.unwrap();
        assert_eq!(st.kind, FileKind::File);
        assert_eq!(st.size, 5);
        assert!(st.modified.is_some());
        assert!(!st.readonly);
        assert!(matches!(
            files.stat("nope".as_ref(), &ctx).await.unwrap_err(),
            ExecutionError::NotFound { .. }
        ));

        // Non-recursive removal of a non-empty directory fails; recursive works.
        assert!(files.remove("a".as_ref(), false, &ctx).await.is_err());
        files.remove("a".as_ref(), true, &ctx).await.unwrap();
        assert!(!root(&s).join("a").exists());
        assert!(matches!(
            files.remove("a".as_ref(), true, &ctx).await.unwrap_err(),
            ExecutionError::NotFound { .. }
        ));

        // Mutations were audited.
        let actions: Vec<_> = s.audit.records().into_iter().map(|r| r.action).collect();
        assert!(actions.contains(&craft_execution::AuditAction::FileWrite));
        assert!(actions.contains(&craft_execution::AuditAction::FileRemove));
        assert!(actions.contains(&craft_execution::AuditAction::DirCreate));
    }

    #[tokio::test]
    async fn symlink_escapes_are_caught_by_the_remote_realpath_check() {
        let s = shim();
        let ctx = ExecContext::new();
        let files = s.exec.files().unwrap();
        std::fs::write(s.outside.path().join("secret.txt"), "outside").unwrap();
        std::os::unix::fs::symlink(s.outside.path(), root(&s).join("link")).unwrap();
        std::os::unix::fs::symlink(s.outside.path().join("missing"), root(&s).join("dangling"))
            .unwrap();

        for path in ["link/secret.txt", "link", "dangling"] {
            let err = files
                .read_file(path.as_ref(), None, &ctx)
                .await
                .unwrap_err();
            assert!(
                matches!(
                    err,
                    ExecutionError::PathDenied {
                        reason: PathDenial::OutsideRoots,
                        ..
                    }
                ),
                "{path}: {err}"
            );
        }
        let err = files
            .write_file("link/new.txt".as_ref(), b"x", WriteOptions::default(), &ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, ExecutionError::PathDenied { .. }), "{err}");
        assert!(!s.outside.path().join("new.txt").exists());
        let err = files
            .list_files("link".as_ref(), ListOptions::default(), &ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, ExecutionError::PathDenied { .. }));

        // Removing the link removes only the link, never its target.
        files.remove("link".as_ref(), true, &ctx).await.unwrap();
        assert!(!root(&s).join("link").exists());
        assert!(s.outside.path().join("secret.txt").exists());
    }
}
