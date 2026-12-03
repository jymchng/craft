//! The daemon owns its runtime directory
//! (`docs/research/tui/claude-code-daemon-directories.md`):
//!
//! * with an `XDG_RUNTIME_DIR` that belongs to another user, the real
//!   `craft-daemon` falls back to `<TMPDIR>/craft-<uid>`, logs a warning that
//!   names the refused directory and the remedy, and serves there (A3);
//! * an explicit `CRAFT_RUNTIME_DIR` that is unusable stops the start with
//!   the startup exit code and a message naming the remedy (A2);
//! * the files of a crashed daemon (dead socket, stale pid file, loose lock
//!   file) are recovered and restricted to `0600`; a symlink at the socket
//!   path is refused, never followed; a live daemon's files are never
//!   touched (A7, A8).

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use support::{connect, mock, start, stop, within};

fn mode_of(path: &Path) -> u32 {
    std::fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

/// The effective uid, read from a file this process creates (no `unsafe`,
/// no extra dependency).
fn uid() -> u32 {
    let dir = tempfile::tempdir().unwrap();
    let probe = dir.path().join("probe");
    std::fs::write(&probe, b"").unwrap();
    std::fs::metadata(&probe).unwrap().uid()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_foreign_xdg_runtime_dir_falls_back_to_the_per_user_temp_dir_with_a_warning() {
    // A directory of another user that this test only looks at: the system
    // temporary directory belongs to root.
    let foreign = std::env::temp_dir();
    let meta = std::fs::metadata(&foreign).unwrap();
    if meta.uid() == uid() {
        eprintln!("skipped: running as the owner of {}", foreign.display());
        return;
    }
    let provider = mock().build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let tmp = root.path().join("tmp");
    std::fs::create_dir(&tmp).unwrap();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o1777)).unwrap();
    let config = support::write_config(
        root.path(),
        &support::config(root.path(), &provider.openai_base_url(), vec![]),
    );
    let log = root.path().join("daemon.log");
    let mut child = Command::new(env!("CARGO_BIN_EXE_craft-daemon"))
        .arg("--config")
        .arg(&config)
        .arg("--no-tcp")
        .arg("--log-file")
        .arg(&log)
        .env_remove("CRAFT_RUNTIME_DIR")
        .env("CRAFT_CONFIG_DIR", root.path().join("config"))
        .env("CRAFT_DATA_DIR", root.path().join("data"))
        .env("CRAFT_STATE_DIR", root.path().join("state"))
        .env("XDG_RUNTIME_DIR", &foreign)
        .env("TMPDIR", &tmp)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the daemon binary starts");

    let run = tmp.join(format!("craft-{}", uid()));
    let pid_file = run.join("craftd.pid");
    within("the daemon to listen in the fallback directory", async {
        while !pid_file.exists() {
            if let Some(status) = child.try_wait().unwrap() {
                panic!(
                    "the daemon exited with {status}; log:\n{}",
                    std::fs::read_to_string(&log).unwrap_or_default()
                );
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;

    assert_eq!(mode_of(&run), 0o700);
    for file in ["craftd.pid", "craftd.lock", "craft.sock"] {
        assert_eq!(mode_of(&run.join(file)), 0o600, "{file}");
    }
    let text = std::fs::read_to_string(&log).unwrap();
    let warning = text
        .lines()
        .find(|l| l.contains("refused") && l.contains("XDG_RUNTIME_DIR"))
        .unwrap_or_else(|| panic!("no refusal warning in the log:\n{text}"));
    assert!(warning.contains("WARN"), "{warning}");
    assert!(warning.contains("is owned by another user"), "{warning}");
    assert!(warning.contains("CRAFT_RUNTIME_DIR"), "{warning}");

    let client = connect(&run.join("craft.sock")).await;
    within("close", client.close()).await;
    kill_term(child.id());
    let status = within("the daemon to exit", async {
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert_eq!(status.code(), Some(0));
    assert!(!run.join("craft.sock").exists() && !pid_file.exists());
    provider.shutdown().await;
}

fn kill_term(pid: u32) {
    let status = Command::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .status()
        .expect("kill runs");
    assert!(status.success());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unusable_explicit_runtime_dir_stops_the_start_and_names_the_remedy() {
    let provider = mock().build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let run = root.path().join("run");
    std::fs::create_dir(&run).unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = support::write_config(
        root.path(),
        &support::config(root.path(), &provider.openai_base_url(), vec![]),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_craft-daemon"))
        .arg("--config")
        .arg(&config)
        .arg("--no-tcp")
        .env("CRAFT_CONFIG_DIR", root.path().join("config"))
        .env("CRAFT_DATA_DIR", root.path().join("data"))
        .env("CRAFT_STATE_DIR", root.path().join("state"))
        .env("CRAFT_RUNTIME_DIR", &run)
        .stdin(Stdio::null())
        .output()
        .expect("the daemon binary runs");
    assert_eq!(
        output.status.code(),
        Some(craft_daemon::ExitCode::Startup as i32)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("given by CRAFT_RUNTIME_DIR"), "{stderr}");
    assert!(stderr.contains("mode 0755"), "{stderr}");
    assert!(stderr.contains("chmod 700"), "{stderr}");
    assert!(stderr.contains("no other location is tried"), "{stderr}");
    // Nothing was created, changed or opened.
    assert_eq!(mode_of(&run), 0o755);
    assert_eq!(std::fs::read_dir(&run).unwrap().count(), 0);
    assert!(!root.path().join("data").exists());
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crashed_daemons_files_are_recovered_and_a_live_ones_are_kept() {
    let provider = mock().build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = || support::config(root.path(), &provider.openai_base_url(), vec![]);
    let run = root.path().join("run");
    std::fs::create_dir(&run).unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();

    // What `kill -9` leaves: a socket nobody listens on, a pid file, and a
    // lock file (here with the mode an earlier version's umask gave it).
    drop(std::os::unix::net::UnixListener::bind(run.join("craft.sock")).unwrap());
    std::fs::write(run.join("craftd.pid"), b"{\"pid\": 1, \"stale\": true}").unwrap();
    std::fs::set_permissions(
        run.join("craftd.pid"),
        std::fs::Permissions::from_mode(0o664),
    )
    .unwrap();
    std::fs::write(run.join("craftd.lock"), b"").unwrap();
    std::fs::set_permissions(
        run.join("craftd.lock"),
        std::fs::Permissions::from_mode(0o664),
    )
    .unwrap();

    let daemon = start(root.path(), config()).await;
    for file in ["craft.sock", "craftd.pid", "craftd.lock"] {
        assert_eq!(mode_of(&run.join(file)), 0o600, "{file}");
    }
    let pid: serde_json::Value =
        serde_json::from_slice(&std::fs::read(run.join("craftd.pid")).unwrap()).unwrap();
    assert_eq!(pid["pid"], serde_json::json!(std::process::id()));

    // A second daemon while this one lives: refused, and nothing of the
    // live daemon is removed or replaced.
    let inode = |name: &str| std::fs::symlink_metadata(run.join(name)).unwrap().ino();
    let before = (
        inode("craft.sock"),
        inode("craftd.pid"),
        inode("craftd.lock"),
    );
    let second =
        craft_daemon::Daemon::builder(config(), craft_config::CraftPaths::rooted(root.path()))
            .listen(craft_daemon::Listen::Disabled)
            .build()
            .await
            .expect_err("a live daemon holds the lock");
    assert_eq!(second.exit_code(), craft_daemon::ExitCode::AlreadyRunning);
    assert_eq!(
        before,
        (
            inode("craft.sock"),
            inode("craftd.pid"),
            inode("craftd.lock")
        )
    );
    let client = connect(daemon.socket_path()).await;
    within("close", client.close()).await;
    stop(&daemon).await;

    // A symlink planted at the socket path is refused, not followed, and
    // its target is left alone.
    let target = root.path().join("target");
    std::fs::write(&target, b"keep").unwrap();
    std::os::unix::fs::symlink(&target, run.join("craft.sock")).unwrap();
    let refused =
        craft_daemon::Daemon::builder(config(), craft_config::CraftPaths::rooted(root.path()))
            .listen(craft_daemon::Listen::Disabled)
            .build()
            .await
            .expect_err("a symlink at the socket path is not ours to replace");
    assert!(refused.to_string().contains("not a socket"), "{refused}");
    assert_eq!(std::fs::read(&target).unwrap(), b"keep");
    assert!(
        std::fs::symlink_metadata(run.join("craft.sock"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    provider.shutdown().await;
}
