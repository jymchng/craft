//! tmux integration against a scripted fake `tmux` executable (PRD 07 §14.2).
//!
//! These tests cross the real process boundary (`tokio::process`) without a
//! tmux server: a missing binary, an old version, non-zero exits, garbage
//! output, a hang, a flood of output and a signal death, plus proof that
//! arguments and environment arrive exactly as constructed.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_tmux;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use craft_tui::tmux::{
    Availability, Capture, ClientConfig, FocusPolicy, MapEnv, NewWindow, OperatingMode,
    PaneCommand, PaneId, ProcessTmuxExec, SessionId, SocketSelector, TmuxClient, TmuxCommand,
    TmuxError, TmuxExec, TmuxInvocation, TmuxService, TmuxServiceConfig, WindowKind,
    WorkspaceConfig, WorkspaceId, detect,
};
use support_tmux::fake_tmux;
use tokio_util::sync::CancellationToken;

fn exec(vars: &[(&str, &str)]) -> ProcessTmuxExec {
    vars.iter()
        .fold(ProcessTmuxExec::new(), |exec, (name, value)| {
            exec.set_env(*name, *value)
        })
}

fn client(exec: ProcessTmuxExec) -> TmuxClient<ProcessTmuxExec> {
    let mut config =
        ClientConfig::new(fake_tmux(), SocketSelector::Named("craft-test-fake".into()));
    config.timeout = Duration::from_secs(20);
    TmuxClient::new(Arc::new(exec), config)
}

fn window(dir: &Path) -> NewWindow {
    NewWindow {
        session: SessionId::new(0),
        name: Some("logs".into()),
        start_dir: dir.to_path_buf(),
        command: PaneCommand::DefaultShell,
        focus: FocusPolicy::Preserve,
    }
}

async fn detect_with(exec: &ProcessTmuxExec, binary: &Path) -> craft_tui::tmux::Detection {
    detect(
        exec,
        Some(binary),
        &MapEnv::default(),
        Duration::from_secs(20),
        &CancellationToken::new(),
    )
    .await
}

fn process_is_gone(pid_file: &Path) -> bool {
    let pid: u32 = std::fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Path::new(&format!("/proc/{pid}")).exists() {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

#[tokio::test]
async fn tmux_a_missing_binary_is_reported_not_fatal() {
    let missing = PathBuf::from("/nonexistent/craft-test/bin/tmux");
    let detection = detect_with(&ProcessTmuxExec::new(), &missing).await;
    assert!(matches!(
        detection.availability,
        Availability::Missing { .. }
    ));
    assert_eq!(detection.version, None);
    assert!(!detection.environment.is_inside());

    // The client reports the same condition as a typed error.
    let config = ClientConfig::new(&missing, SocketSelector::Named("craft-test-fake".into()));
    let client = TmuxClient::new(Arc::new(ProcessTmuxExec::new()), config);
    assert!(matches!(
        client.list_sessions().await,
        Err(TmuxError::NotInstalled { .. })
    ));

    // And the facade stays usable in standalone mode.
    let dir = tempfile::tempdir().unwrap();
    let mut config = TmuxServiceConfig::new(dir.path().join("registry.json")).with_managed(
        WorkspaceConfig::new(WorkspaceId::new("ws").unwrap(), dir.path()),
    );
    config.binary = Some(missing);
    let service = TmuxService::new(ProcessTmuxExec::new(), config, MapEnv::default());
    let status = service.status().await;
    assert_eq!(status.mode, OperatingMode::Standalone);
    assert!(status.notes[0].contains("works without it"));
    assert!(matches!(
        service
            .execute(TmuxCommand::New(WindowKind::Shell), None)
            .await,
        Err(TmuxError::NotInstalled { .. })
    ));
}

#[tokio::test]
async fn tmux_versions_are_read_from_the_executable() {
    // (output of -V, expected availability)
    let supported = [
        "tmux 3.0",
        "tmux 3.3a",
        "tmux 3.6",
        "tmux next-3.5",
        "tmux master",
    ];
    for version in supported {
        let exec = exec(&[("FAKE_TMUX_VERSION", version)]);
        let detection = detect_with(&exec, &fake_tmux()).await;
        assert_eq!(detection.availability, Availability::Available, "{version}");
        assert_eq!(
            detection.version.unwrap().to_string(),
            version.trim_start_matches("tmux ")
        );
        assert!(detection.capabilities.scoped_user_options);
    }

    let exec_old = exec(&[("FAKE_TMUX_VERSION", "tmux 2.6")]);
    let detection = detect_with(&exec_old, &fake_tmux()).await;
    assert_eq!(
        detection.availability,
        Availability::Unsupported {
            found: "2.6".into(),
            required: "3.0".into()
        }
    );
    assert!(!detection.capabilities.scoped_user_options);

    // An old tmux makes the facade refuse, clearly, before doing anything.
    let dir = tempfile::tempdir().unwrap();
    let mut config = TmuxServiceConfig::new(dir.path().join("registry.json")).with_managed(
        WorkspaceConfig::new(WorkspaceId::new("ws").unwrap(), dir.path()),
    );
    config.binary = Some(fake_tmux());
    let args_file = dir.path().join("args");
    let service = TmuxService::new(
        exec_old.set_env("FAKE_TMUX_ARGS_FILE", args_file.to_str().unwrap()),
        config,
        MapEnv::default(),
    );
    assert_eq!(service.status().await.mode, OperatingMode::Standalone);
    assert_eq!(
        service
            .execute(TmuxCommand::New(WindowKind::Shell), None)
            .await,
        Err(TmuxError::UnsupportedVersion {
            found: "2.6".into(),
            required: "3.0".into()
        })
    );
    let args = std::fs::read_to_string(&args_file).unwrap();
    assert_eq!(args, "-u\n-V\n", "only the version was ever asked for");

    for garbage in ["usage: tmux [-2CDlNuVv]", "tmux", "tmux 3.6\nand more"] {
        let exec = exec(&[("FAKE_TMUX_VERSION", garbage)]);
        let detection = detect_with(&exec, &fake_tmux()).await;
        assert!(
            matches!(detection.availability, Availability::Unusable { .. }),
            "{garbage:?}: {:?}",
            detection.availability
        );
    }
}

#[tokio::test]
async fn tmux_non_zero_exits_become_typed_errors() {
    type Check = fn(&TmuxError) -> bool;
    let cases: [(&str, &str, Check); 7] = [
        ("no server running on /tmp/tmux-1/craft-x", "1", |e| {
            matches!(e, TmuxError::NoServer { .. })
        }),
        (
            "error connecting to /tmp/tmux-1/craft-x (No such file or directory)",
            "1",
            |e| matches!(e, TmuxError::NoServer { .. }),
        ),
        (
            "can't find session: $0",
            "1",
            |e| matches!(e, TmuxError::SessionNotFound { target } if target == "$0"),
        ),
        ("can't find window: @4", "1", |e| {
            matches!(e, TmuxError::WindowNotFound { .. })
        }),
        ("can't find pane: %9", "1", |e| {
            matches!(e, TmuxError::PaneNotFound { .. })
        }),
        (
            "something entirely new",
            "2",
            |e| matches!(e, TmuxError::CommandFailed { status: Some(2), stderr, .. } if stderr == "something entirely new"),
        ),
        ("", "3", |e| {
            matches!(
                e,
                TmuxError::CommandFailed {
                    status: Some(3),
                    ..
                }
            )
        }),
    ];
    let dir = tempfile::tempdir().unwrap();
    for (stderr, code, check) in cases {
        let client = client(exec(&[
            ("FAKE_TMUX_MODE", "fail"),
            ("FAKE_TMUX_STDERR", stderr),
            ("FAKE_TMUX_EXIT", code),
        ]));
        let error = client.new_window(&window(dir.path())).await.unwrap_err();
        assert!(check(&error), "{stderr:?} gave {error:?}");
    }
    let duplicate = client(exec(&[
        ("FAKE_TMUX_MODE", "fail"),
        ("FAKE_TMUX_STDERR", "duplicate session: craft-main"),
    ]));
    assert!(matches!(
        duplicate.list_sessions().await,
        Err(TmuxError::DuplicateSession { name }) if name == "craft-main"
    ));
    // A missing server is "nothing there", not a failure, for snapshots.
    let no_server = client(exec(&[
        ("FAKE_TMUX_MODE", "fail"),
        ("FAKE_TMUX_STDERR", "no server running on /tmp/x"),
    ]));
    assert_eq!(no_server.snapshot_if_running().await.unwrap(), None);
}

#[tokio::test]
async fn tmux_a_process_that_exits_zero_with_garbage_is_still_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    for garbage in [
        "",
        "ok\n",
        "$0 @1 %2\n",
        "%2\n",
        "C~F~$0~F~@1~F~%2~R~\n",
        "\u{1b}[2J\u{7}binary junk",
    ] {
        let client = client(exec(&[
            ("FAKE_TMUX_MODE", "print"),
            ("FAKE_TMUX_STDOUT", garbage),
        ]));
        let created = client.new_window(&window(dir.path())).await;
        assert!(
            matches!(created, Err(TmuxError::Parse { .. })),
            "{garbage:?}: {created:?}"
        );
        if !garbage.is_empty() {
            assert!(
                matches!(client.list_sessions().await, Err(TmuxError::Parse { .. })),
                "{garbage:?}"
            );
        }
        assert!(matches!(
            client.snapshot().await,
            Err(TmuxError::Parse { .. })
        ));
    }
}

#[tokio::test]
async fn tmux_a_hanging_tmux_is_killed_on_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let exec = exec(&[
        ("FAKE_TMUX_MODE", "hang"),
        ("FAKE_TMUX_PID_FILE", pid_file.to_str().unwrap()),
    ]);
    let mut invocation = TmuxInvocation::new(
        fake_tmux(),
        SocketSelector::Named("craft-test-fake".into()),
        vec!["list-sessions".into()],
    );
    invocation.timeout = Duration::from_millis(700);
    let started = Instant::now();
    let error = exec.run(invocation).await.unwrap_err();
    assert_eq!(
        error,
        TmuxError::Timeout {
            operation: "list-sessions".into(),
            after: Duration::from_millis(700)
        }
    );
    assert!(started.elapsed() < Duration::from_secs(30));
    assert!(
        process_is_gone(&pid_file),
        "the child must not outlive the timeout"
    );
}

#[tokio::test]
async fn tmux_a_hanging_tmux_is_killed_on_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let exec = exec(&[
        ("FAKE_TMUX_MODE", "hang"),
        ("FAKE_TMUX_PID_FILE", pid_file.to_str().unwrap()),
    ]);
    let mut invocation = TmuxInvocation::new(
        fake_tmux(),
        SocketSelector::Named("craft-test-fake".into()),
        vec!["list-sessions".into()],
    );
    invocation.timeout = Duration::from_secs(300);
    let cancel = invocation.cancel.clone();
    let running = tokio::spawn(async move { exec.run(invocation).await });
    // Wait until the child really runs, then cancel.
    let deadline = Instant::now() + Duration::from_secs(20);
    while !pid_file.exists() {
        assert!(Instant::now() < deadline, "the fake tmux never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    cancel.cancel();
    assert_eq!(
        running.await.unwrap(),
        Err(TmuxError::Cancelled {
            operation: "list-sessions".into()
        })
    );
    assert!(
        process_is_gone(&pid_file),
        "the child must not outlive cancellation"
    );
}

#[tokio::test]
async fn tmux_shutting_down_the_service_kills_running_tmux_processes() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let mut config = TmuxServiceConfig::new(dir.path().join("registry.json")).with_managed(
        WorkspaceConfig::new(WorkspaceId::new("ws").unwrap(), dir.path()),
    );
    config.binary = Some(fake_tmux());
    config.timeout = Duration::from_secs(300);
    // `-V` is answered normally; every other command hangs.
    let hanging = exec(&[
        ("FAKE_TMUX_MODE", "hang"),
        ("FAKE_TMUX_PID_FILE", pid_file.to_str().unwrap()),
    ]);
    let service = TmuxService::new(hanging, config, MapEnv::default());
    assert!(service.detection().await.availability.is_available());
    // Forget the process id of the version check; wait for the hanging one.
    std::fs::remove_file(&pid_file).unwrap();
    let (sender, mut outcomes) = tokio::sync::mpsc::channel(1);
    service
        .spawn(1, TmuxCommand::New(WindowKind::Shell), None, sender)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !pid_file.exists() {
        assert!(Instant::now() < deadline, "the fake tmux never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let summary = service.shutdown(Duration::from_secs(10)).await;
    assert_eq!(summary.aborted, 0, "cancellation ended the task in time");
    assert!(process_is_gone(&pid_file));
    assert!(
        outcomes.try_recv().is_err(),
        "a cancelled task reports nothing"
    );
}

#[tokio::test]
async fn tmux_output_is_bounded() {
    let client = client(exec(&[("FAKE_TMUX_MODE", "flood")]));
    let capture = Capture {
        max_bytes: 1000,
        ..Capture::default()
    };
    let captured = client.capture_pane(PaneId::new(1), &capture).await.unwrap();
    assert!(captured.truncated);
    assert_eq!(captured.text.len(), 1000);

    let mut invocation = TmuxInvocation::new(
        fake_tmux(),
        SocketSelector::Named("craft-test-fake".into()),
        vec!["list-sessions".into()],
    );
    invocation.max_stdout = 10;
    invocation.timeout = Duration::from_secs(20);
    let output = exec(&[("FAKE_TMUX_MODE", "flood")])
        .run(invocation)
        .await
        .unwrap();
    assert_eq!(output.stdout, "xxxxxxxxxx");
    assert!(output.stdout_truncated);
}

#[tokio::test]
async fn tmux_a_signal_death_is_a_failure() {
    let client = client(exec(&[("FAKE_TMUX_MODE", "signal")]));
    let error = client.list_sessions().await.unwrap_err();
    assert!(
        matches!(error, TmuxError::CommandFailed { status: None, .. }),
        "{error:?}"
    );
}

#[tokio::test]
async fn tmux_standard_input_is_forwarded_when_given() {
    let mut invocation = TmuxInvocation::new(
        fake_tmux(),
        SocketSelector::Named("craft-test-fake".into()),
        vec!["load-buffer".into(), "-".into()],
    );
    invocation.stdin = Some(b"from stdin; $(id)\n".to_vec());
    invocation.timeout = Duration::from_secs(20);
    let output = exec(&[("FAKE_TMUX_MODE", "stdin")])
        .run(invocation)
        .await
        .unwrap();
    assert_eq!(output.stdout, "from stdin; $(id)\n");
}

/// Arguments reach the executable exactly as built: no shell is involved, a
/// trailing `;` is neutralised, and hostile text creates nothing.
#[tokio::test]
async fn tmux_arguments_cross_the_process_boundary_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    let args_file = dir.path().join("args");
    let canary = dir.path().join("pwned");
    let hostile_dir = dir.path().join("dir with #{pid} and spaces");
    std::fs::create_dir(&hostile_dir).unwrap();
    let client = client(exec(&[
        ("FAKE_TMUX_MODE", "print"),
        ("FAKE_TMUX_ARGS_FILE", args_file.to_str().unwrap()),
    ]));
    let touch = format!("$(touch {})", canary.display());
    let backtick = format!("`touch {}`", canary.display());
    let spec = NewWindow {
        session: SessionId::new(3),
        name: Some("-dash 'quoted' semi;".into()),
        start_dir: hostile_dir.clone(),
        command: PaneCommand::program([
            "printf".to_owned(),
            touch.clone(),
            backtick.clone(),
            "a b".to_owned(),
            "kill-server;".to_owned(),
            ";".to_owned(),
            "| tee /dev/null > x".to_owned(),
        ]),
        focus: FocusPolicy::Preserve,
    };
    // The fake prints nothing, so parsing fails; the arguments were still
    // delivered, which is what this test inspects.
    assert!(matches!(
        client.new_window(&spec).await,
        Err(TmuxError::Parse { .. })
    ));
    let args: Vec<String> = std::fs::read_to_string(&args_file)
        .unwrap()
        .lines()
        .map(ToOwned::to_owned)
        .collect();
    let format = client.separators().created_format();
    let escaped_dir = hostile_dir.to_str().unwrap().replace('#', "##");
    let expected: Vec<&str> = vec![
        "-u",
        "-L",
        "craft-test-fake",
        "new-window",
        "-d",
        "-t",
        "$3:",
        "-n",
        "-dash 'quoted' semi\\;",
        "-c",
        &escaped_dir,
        "-P",
        "-F",
        &format,
        "--",
        "printf",
        &touch,
        &backtick,
        "a b",
        "kill-server\\;",
        "\\;",
        "| tee /dev/null > x",
    ];
    assert_eq!(args, expected);
    assert!(!canary.exists(), "nothing interpreted the arguments");
    assert!(!dir.path().join("x").exists());
}

#[tokio::test]
async fn tmux_the_child_environment_is_minimal() {
    let dir = tempfile::tempdir().unwrap();
    let env_file = dir.path().join("env");
    let exec = ProcessTmuxExec::new()
        .with_parent_env([
            ("PATH", std::env::var("PATH").unwrap_or_default()),
            ("HOME", "/home/dev".to_owned()),
            ("CRAFT_PRIVATE_SETTING", "do-not-forward".to_owned()),
            ("TMUX", "/tmp/tmux-1000/default,1,0".to_owned()),
            ("TMUX_PANE", "%0".to_owned()),
        ])
        .set_env("FAKE_TMUX_ENV_FILE", env_file.to_str().unwrap());

    client(exec.clone()).list_sessions().await.unwrap();
    let managed = std::fs::read_to_string(&env_file).unwrap();
    assert!(managed.contains("HOME=/home/dev"));
    assert!(!managed.contains("CRAFT_PRIVATE_SETTING"));
    assert!(!managed.contains("do-not-forward"));
    assert!(
        !managed.lines().any(|line| line.starts_with("TMUX=")),
        "a managed socket must never inherit the surrounding server"
    );
    assert!(!managed.lines().any(|line| line.starts_with("TMUX_PANE=")));

    // On the user's default socket the nesting variables are kept, so that
    // "current" means the server Craft is in.
    let config = ClientConfig::new(fake_tmux(), SocketSelector::Default);
    let user = TmuxClient::new(Arc::new(exec), config);
    user.list_sessions().await.unwrap();
    let default = std::fs::read_to_string(&env_file).unwrap();
    assert!(
        default
            .lines()
            .any(|line| line == "TMUX=/tmp/tmux-1000/default,1,0")
    );
    assert!(default.lines().any(|line| line == "TMUX_PANE=%0"));
    assert!(!default.contains("do-not-forward"));
}

/// Regression guard. The futures of the facade are polled on ordinary
/// 2 MiB thread stacks, and in an unoptimised build every `.await` puts its
/// future on the stack before storing it. When the executor's future (with
/// its read buffers) was embedded in every caller, the facade overflowed
/// the stack against a real tmux. The executor's future is boxed now; this
/// keeps it that way.
#[tokio::test]
async fn tmux_futures_stay_small() {
    let dir = tempfile::tempdir().unwrap();
    let exec = ProcessTmuxExec::new();
    let mut invocation = TmuxInvocation::new(
        fake_tmux(),
        SocketSelector::Named("craft-test-fake".into()),
        vec!["-V".into()],
    );
    invocation.timeout = Duration::from_secs(20);
    let run = exec.run(invocation);
    assert!(
        std::mem::size_of_val(&run) < 8 * 1024,
        "{}",
        std::mem::size_of_val(&run)
    );
    run.await.unwrap();

    let mut config = TmuxServiceConfig::new(dir.path().join("registry.json")).with_managed(
        WorkspaceConfig::new(WorkspaceId::new("ws").unwrap(), dir.path()),
    );
    config.binary = Some(fake_tmux());
    let service = TmuxService::new(exec, config, MapEnv::default());
    let limit = 16 * 1024;
    let status = service.status();
    assert!(
        std::mem::size_of_val(&status) < limit,
        "{}",
        std::mem::size_of_val(&status)
    );
    drop(status);
    let refresh = service.refresh();
    assert!(
        std::mem::size_of_val(&refresh) < limit,
        "{}",
        std::mem::size_of_val(&refresh)
    );
    drop(refresh);
    let execute = service.execute(TmuxCommand::New(WindowKind::Shell), None);
    assert!(
        std::mem::size_of_val(&execute) < limit,
        "{}",
        std::mem::size_of_val(&execute)
    );
    drop(execute);
}
