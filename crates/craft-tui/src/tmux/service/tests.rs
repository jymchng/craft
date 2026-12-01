//! Facade tests against the in-memory tmux.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use tempfile::TempDir;

use super::*;
use crate::tmux::detect::MapEnv;
use crate::tmux::fixtures::FakeTmux;
use crate::tmux::ownership::Ownership;

fn workspace_id() -> WorkspaceId {
    WorkspaceId::new("/work/project").unwrap()
}

/// A file that passes the "is there an executable" check; the fake executor
/// never runs it.
fn fake_binary(dir: &TempDir) -> PathBuf {
    let path = dir.path().join("tmux");
    std::fs::write(&path, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

fn config(dir: &TempDir, managed: bool) -> TmuxServiceConfig {
    let mut config = TmuxServiceConfig::new(dir.path().join("registry.json"));
    config.binary = Some(fake_binary(dir));
    if managed {
        config = config.with_managed(WorkspaceConfig::new(workspace_id(), std::env::temp_dir()));
    }
    config
}

fn managed_service(fake: &FakeTmux, dir: &TempDir) -> TmuxService<FakeTmux> {
    TmuxService::new(fake.clone(), config(dir, true), MapEnv::default())
}

async fn run(service: &TmuxService<FakeTmux>, line: &str) -> Result<TmuxReply, TmuxError> {
    service.execute(parse_command(line).unwrap(), None).await
}

#[test]
fn every_documented_command_parses() {
    let samples = [
        ("status", ""),
        ("sessions", "--here"),
        ("windows", "$1"),
        ("panes", "@2"),
        ("new", "logs"),
        ("attach", ""),
        ("split", "v %3 -- htop -d 5"),
        ("run", "--name build cargo test"),
        ("send", "%3 --enter echo hi"),
        ("capture", "%3 200"),
        ("close", "%3"),
        ("config", "apply"),
    ];
    assert_eq!(samples.len(), command_specs().len());
    for (spec, (name, args)) in command_specs().iter().zip(samples) {
        assert_eq!(spec.name, name, "samples follow the spec order");
        let line = format!("{name} {args}");
        let command = parse_command(&line).unwrap_or_else(|e| panic!("{line:?}: {e}"));
        assert_eq!(command.is_destructive(), spec.destructive, "{line}");
        assert!(!spec.summary.is_empty());
    }
    assert_eq!(parse_command("").unwrap(), TmuxCommand::Status);
    assert_eq!(parse_command("   ").unwrap(), TmuxCommand::Status);
}

#[test]
fn commands_parse_into_typed_values() {
    assert_eq!(
        parse_command("windows --here $4").unwrap(),
        TmuxCommand::Windows(ServerScope::Current, Some(SessionId::new(4)))
    );
    assert_eq!(
        parse_command("split").unwrap(),
        TmuxCommand::Split {
            scope: ServerScope::Auto,
            target: None,
            direction: SplitDirection::Horizontal,
            command: PaneCommand::DefaultShell,
        }
    );
    assert_eq!(
        parse_command("split --here v %7 -- tail -f \"my log.txt\" 'a;'").unwrap(),
        TmuxCommand::Split {
            scope: ServerScope::Current,
            target: Some(PaneId::new(7)),
            direction: SplitDirection::Vertical,
            command: PaneCommand::program(["tail", "-f", "my log.txt", "a;"]),
        }
    );
    assert_eq!(
        parse_command("run -- make -j4").unwrap(),
        TmuxCommand::Run {
            command: PaneCommand::program(["make", "-j4"]),
            name: None,
        }
    );
    // Text to send is taken verbatim, including quotes and spacing.
    assert_eq!(
        parse_command("send %2 echo  \"a  b\" ; ls ").unwrap(),
        TmuxCommand::Send {
            scope: ServerScope::Auto,
            pane: PaneId::new(2),
            input: SendInput::Text(SendText {
                text: "echo  \"a  b\" ; ls".into(),
                line_breaks: LineBreaks::Reject,
                submit: false,
            }),
        }
    );
    assert_eq!(
        parse_command("send %2 --enter").unwrap(),
        TmuxCommand::Send {
            scope: ServerScope::Auto,
            pane: PaneId::new(2),
            input: SendInput::Keys(vec![Key::Enter]),
        }
    );
    assert_eq!(
        parse_command("send %2 --keys C-c Enter").unwrap(),
        TmuxCommand::Send {
            scope: ServerScope::Auto,
            pane: PaneId::new(2),
            input: SendInput::Keys(vec![Key::Ctrl('c'), Key::Enter]),
        }
    );
    assert_eq!(
        parse_command("close workspace").unwrap(),
        TmuxCommand::Close {
            scope: ServerScope::Managed,
            target: CloseTarget::Workspace,
        }
    );
    assert_eq!(
        parse_command("close --here @5").unwrap(),
        TmuxCommand::Close {
            scope: ServerScope::Current,
            target: CloseTarget::Object(WindowId::new(5).into()),
        }
    );
    assert_eq!(parse_command("config").unwrap(), TmuxCommand::ConfigPlan);
    assert_eq!(
        parse_command("config revert").unwrap(),
        TmuxCommand::ConfigRevert
    );
}

#[test]
fn names_and_malformed_arguments_are_never_targets() {
    for bad in [
        "bogus",
        "status extra",
        "windows main",
        "windows $1 $2",
        "panes 2",
        "new #{pid}",
        "split sideways",
        "split --",
        "split %x",
        "run",
        "run --name x",
        "send",
        "send main hello",
        "send %1",
        "send %1 --keys",
        "send %1 --keys NotAKey",
        "send %1 --keys 'C-c; kill-server'",
        "capture",
        "capture %1 many",
        "capture main",
        "close",
        "close main",
        "close =main",
        "close %1 %2",
        "close '$1; kill-server'",
        "config destroy",
        "split 'unterminated",
    ] {
        let result = parse_command(bad);
        assert!(result.is_err(), "{bad:?} parsed as {result:?}");
        let message = result.unwrap_err();
        assert!(!message.is_empty());
        assert!(!message.chars().any(char::is_control), "{message:?}");
    }
}

#[tokio::test]
async fn missing_tmux_degrades_to_standalone_without_failing() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let mut config = TmuxServiceConfig::new(dir.path().join("registry.json"))
        .with_managed(WorkspaceConfig::new(workspace_id(), std::env::temp_dir()));
    config.binary = None;
    // PATH has no tmux, and we claim to be inside tmux to prove that this
    // alone does not make tmux "available".
    let env = MapEnv::new([
        ("PATH", dir.path().to_str().unwrap()),
        ("TMUX", "/tmp/tmux-1/default,1,0"),
    ]);
    let service = TmuxService::new(fake.clone(), config, env);

    let status = service.status().await;
    assert!(matches!(status.availability, Availability::Missing { .. }));
    assert_eq!(status.mode, OperatingMode::Standalone);
    assert_eq!(status.version, None);
    assert_eq!(status.managed, None);
    assert_eq!(status.notes.len(), 1);
    assert!(
        status.notes[0].contains("works without it"),
        "{:?}",
        status.notes
    );
    assert_eq!(service.mode().await, OperatingMode::Standalone);

    // Status is still a successful command; everything else is a typed,
    // non-fatal error.
    assert!(matches!(
        run(&service, "status").await,
        Ok(TmuxReply::Status(_))
    ));
    for line in [
        "sessions",
        "new",
        "attach",
        "split",
        "close workspace",
        "config",
    ] {
        assert!(
            matches!(
                run(&service, line).await,
                Err(TmuxError::NotInstalled { .. })
            ),
            "{line}"
        );
    }
    assert_eq!(service.refresh().await.unwrap(), Vec::new());
    assert_eq!(fake.invocations(), 0, "tmux was never started");
    assert!(!dir.path().join("registry.json").exists());
}

#[tokio::test]
async fn an_unsupported_version_is_refused_gracefully() {
    let fake = FakeTmux::new();
    fake.set_version("tmux 2.9a\n");
    let dir = tempfile::tempdir().unwrap();
    let service = managed_service(&fake, &dir);
    let status = service.status().await;
    assert_eq!(
        status.availability,
        Availability::Unsupported {
            found: "2.9a".into(),
            required: "3.0".into()
        }
    );
    assert_eq!(status.mode, OperatingMode::Standalone);
    assert_eq!(status.version.as_deref(), Some("2.9a"));
    assert_eq!(
        run(&service, "new").await,
        Err(TmuxError::UnsupportedVersion {
            found: "2.9a".into(),
            required: "3.0".into()
        })
    );
    assert!(fake.commands_named("new-session").is_empty());

    // Garbage from `tmux -V` is "unusable", not a crash.
    fake.set_version("Segmentation fault\n");
    let detection = service.redetect().await;
    assert!(matches!(
        detection.availability,
        Availability::Unusable { .. }
    ));
    assert!(matches!(
        run(&service, "new").await,
        Err(TmuxError::Refused { .. })
    ));

    // The user upgrades tmux; refresh notices.
    fake.set_version("tmux 3.4\n");
    let events = service.refresh().await.unwrap();
    assert_eq!(
        events,
        [TmuxEvent::AvailabilityChanged(Availability::Available)]
    );
}

#[tokio::test]
async fn managed_mode_is_opt_in() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let service = TmuxService::new(fake.clone(), config(&dir, false), MapEnv::default());
    let status = service.status().await;
    assert!(status.availability.is_available());
    assert_eq!(status.mode, OperatingMode::Standalone);
    assert_eq!(status.managed, None);
    for line in [
        "new",
        "attach",
        "run make all",
        "close workspace",
        "config apply",
    ] {
        let result = run(&service, line).await;
        assert!(
            matches!(&result, Err(TmuxError::Refused { reason }) if reason.contains("not enabled")),
            "{line}: {result:?}"
        );
    }
    // Outside tmux there is no "current" server either.
    assert!(matches!(
        run(&service, "sessions").await,
        Err(TmuxError::Refused { .. })
    ));
    assert!(!fake.is_running());
    assert_eq!(fake.commands().len(), 1, "only `tmux -V` ran");
}

#[tokio::test]
async fn managed_workspace_through_the_facade() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let service = managed_service(&fake, &dir);

    let status = service.status().await;
    assert_eq!(status.mode, OperatingMode::Managed);
    let managed = status.managed.unwrap();
    assert_eq!(managed.state, ManagedState::NotRunning);
    assert!(managed.socket.contains(&workspace_id().stable_hash()));
    assert!(!fake.is_running(), "status creates nothing");

    let Ok(TmuxReply::Opened { session, pane, .. }) = run(&service, "new").await else {
        panic!("expected Opened");
    };
    // The managed server is addressed through its dedicated socket.
    let TmuxReply::Attach(attach) = run(&service, "attach").await.unwrap() else {
        panic!("expected Attach");
    };
    assert!(
        attach
            .args
            .windows(2)
            .any(|pair| pair[0] == "-L" && pair[1] == managed_socket_name(&workspace_id())),
        "{:?}",
        attach.args
    );
    assert_eq!(
        attach.args.last().map(String::as_str),
        Some(&*session.to_string())
    );

    let TmuxReply::Opened { pane: split, .. } = run(&service, "split v").await.unwrap() else {
        panic!("expected Opened");
    };
    run(&service, "new logs").await.unwrap();
    let TmuxReply::Opened { pane: build, .. } =
        run(&service, "run --name build cargo test").await.unwrap()
    else {
        panic!("expected Opened");
    };
    assert_eq!(fake.focus_changes(), 0);

    let TmuxReply::Tree(tree) = run(&service, "panes").await.unwrap() else {
        panic!("expected Tree");
    };
    assert_eq!(tree.len(), 1);
    assert_eq!(tree[0].windows.len(), 3);
    assert!(
        tree[0]
            .windows
            .iter()
            .flat_map(|w| &w.panes)
            .all(|p| p.ownership == Ownership::Craft)
    );

    run(&service, &format!("send {pane} --enter echo hi;"))
        .await
        .unwrap();
    assert_eq!(fake.typed(pane), "echo hi;<Enter>");
    fake.set_screen(split, "hello\n");
    let TmuxReply::Captured(captured) = run(&service, &format!("capture {split}")).await.unwrap()
    else {
        panic!("expected Captured");
    };
    assert_eq!(captured.text, "hello\n");

    let status = service.status().await;
    assert_eq!(
        status.managed.unwrap().state,
        ManagedState::Running {
            session,
            windows: 3,
            panes: 4,
            foreign: 0,
            attached: 0
        }
    );

    // Refresh reports what changed since the baseline.
    assert_eq!(service.refresh().await.unwrap(), Vec::new(), "baseline");
    fake.exit_pane(build, 2);
    let (_, user_pane) = fake.user_window(session);
    let events = service.refresh().await.unwrap();
    assert!(events.contains(&TmuxEvent::PaneExited {
        pane: build,
        status: Some(2),
        signal: None
    }));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TmuxEvent::WindowOpened { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TmuxEvent::PaneOpened { pane, .. } if *pane == user_pane))
    );
    assert_eq!(service.refresh().await.unwrap(), Vec::new());
}

#[tokio::test]
async fn closing_needs_ownership_first_and_confirmation_second() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let service = managed_service(&fake, &dir);
    let TmuxReply::Opened { session, pane, .. } = run(&service, "new").await.unwrap() else {
        panic!("expected Opened");
    };
    let TmuxReply::Opened {
        pane: logs,
        window: logs_window,
        ..
    } = run(&service, "new logs").await.unwrap()
    else {
        panic!("expected Opened");
    };
    let user_pane = fake.user_split(pane);

    // The user's pane: refused outright, no dialog.
    let close_user = parse_command(&format!("close {user_pane}")).unwrap();
    assert!(matches!(
        service.execute(close_user.clone(), None).await,
        Err(TmuxError::Refused { .. })
    ));
    // Even a forged confirmation does not help.
    let forged = Confirmation::by_user(ConfirmScope::EverythingOwned);
    assert!(matches!(
        service.execute(close_user, Some(forged)).await,
        Err(TmuxError::Refused { .. })
    ));

    // Craft's pane: first a confirmation request, and nothing changes.
    let close_logs = parse_command(&format!("close {logs}")).unwrap();
    let TmuxReply::NeedsConfirmation(request) =
        service.execute(close_logs.clone(), None).await.unwrap()
    else {
        panic!("expected NeedsConfirmation");
    };
    assert_eq!(request.will_close, [ObjectId::from(logs)]);
    assert_eq!(fake.pane_ids().len(), 3);
    assert!(fake.commands_named("kill-pane").is_empty());

    // A confirmation for something else is refused.
    let other = Confirmation::by_user(ConfirmScope::Object(pane.into()));
    assert!(matches!(
        service.execute(close_logs.clone(), Some(other)).await,
        Err(TmuxError::Refused { .. })
    ));
    let TmuxReply::Closed(report) = service
        .execute(close_logs, Some(request.confirm()))
        .await
        .unwrap()
    else {
        panic!("expected Closed");
    };
    assert_eq!(report.closed, [ObjectId::from(logs)]);
    assert_eq!(fake.pane_ids(), [pane, user_pane]);
    let _ = logs_window;

    // The workspace: the dialog says what stays, and the user's pane stays.
    let close_all = parse_command("close workspace").unwrap();
    let TmuxReply::NeedsConfirmation(request) =
        service.execute(close_all.clone(), None).await.unwrap()
    else {
        panic!("expected NeedsConfirmation");
    };
    assert_eq!(request.scope, ConfirmScope::Workspace(workspace_id()));
    assert_eq!(request.will_close, [ObjectId::from(pane)]);
    assert_eq!(request.will_leave.len(), 1);
    assert!(
        request.summary.contains("will be left"),
        "{}",
        request.summary
    );
    let TmuxReply::Closed(report) = service
        .execute(close_all, Some(request.confirm()))
        .await
        .unwrap()
    else {
        panic!("expected Closed");
    };
    assert_eq!(report.closed, [ObjectId::from(pane)]);
    assert_eq!(fake.pane_ids(), [user_pane]);
    assert_eq!(
        fake.session_ids(),
        [session],
        "the session with the user's pane survives"
    );
    assert!(fake.commands_named("kill-session").is_empty());
    assert!(fake.commands_named("kill-server").is_empty());
}

#[tokio::test]
async fn inside_a_user_session_craft_inspects_and_acts_only_on_request() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let (user_session, user_window, user_pane) = fake.user_session("work");
    let env = MapEnv::new([
        (
            "TMUX",
            format!("/tmp/tmux-1/default,4001,{}", user_session.number()),
        ),
        ("TMUX_PANE", user_pane.to_string()),
    ]);
    let service = TmuxService::new(fake.clone(), config(&dir, false), env);

    let status = service.status().await;
    assert_eq!(status.mode, OperatingMode::ExistingSession);
    let location = status.location.unwrap();
    assert_eq!(
        (location.session, location.window, location.pane),
        (user_session, user_window, user_pane)
    );
    assert_eq!(location.session_name, "work");
    assert!(matches!(
        status.environment,
        TmuxEnvironment::InsideTmux { window_id: Some(w), .. } if w == user_window
    ));
    // Inspection changed nothing and created no registry.
    assert!(
        fake.commands()
            .iter()
            .all(|c| c[0].starts_with("list-") || c[0] == "-V")
    );
    assert!(!dir.path().join("registry.json").exists());

    let TmuxReply::Tree(tree) = run(&service, "sessions").await.unwrap() else {
        panic!("expected Tree");
    };
    assert_eq!(tree.len(), 1);
    assert!(
        !tree[0].ownership.is_craft(),
        "the user's session is not Craft's"
    );
    assert!(
        tree[0].windows[0]
            .panes
            .iter()
            .all(|p| !p.ownership.is_craft())
    );

    // The user's objects cannot be closed.
    for target in [
        user_pane.to_string(),
        user_window.to_string(),
        user_session.to_string(),
    ] {
        let result = run(&service, &format!("close {target}")).await;
        assert!(
            matches!(result, Err(TmuxError::Refused { .. })),
            "{target}: {result:?}"
        );
    }

    // On request Craft splits its own pane; the new pane is Craft's and can
    // be closed again; focus is not taken.
    let TmuxReply::Opened {
        pane: craft_pane,
        window,
        ..
    } = run(&service, "split").await.unwrap()
    else {
        panic!("expected Opened");
    };
    assert_eq!(window, user_window);
    assert_eq!(fake.focus_changes(), 0);
    let close = parse_command(&format!("close {craft_pane}")).unwrap();
    let TmuxReply::NeedsConfirmation(request) = service.execute(close.clone(), None).await.unwrap()
    else {
        panic!("expected NeedsConfirmation");
    };
    service
        .execute(close, Some(request.confirm()))
        .await
        .unwrap();
    assert_eq!(fake.pane_ids(), [user_pane]);
    assert_eq!(fake.session_ids(), [user_session]);
    assert!(fake.commands_named("kill-session").is_empty());
    assert!(fake.commands_named("kill-window").is_empty());
}

#[tokio::test]
async fn a_vanished_managed_session_is_reported_and_recreated() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let service = managed_service(&fake, &dir);
    run(&service, "new logs").await.unwrap();
    assert_eq!(service.refresh().await.unwrap(), Vec::new());

    fake.kill_server();
    let status = service.status().await;
    assert_eq!(status.managed.unwrap().state, ManagedState::NotRunning);
    assert!(
        status.notes.is_empty(),
        "a vanished session is not an error"
    );
    let events = service.refresh().await.unwrap();
    assert!(
        events.contains(&TmuxEvent::ManagedSessionLost),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TmuxEvent::RecordsDropped(_)))
    );
    assert!(matches!(
        run(&service, "attach").await,
        Err(TmuxError::Refused { .. })
    ));
    assert_eq!(
        run(&service, "panes").await.unwrap(),
        TmuxReply::Tree(Vec::new())
    );

    run(&service, "new").await.unwrap();
    let events = service.refresh().await.unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TmuxEvent::ManagedSessionAppeared(_)))
    );
}

#[tokio::test(start_paused = true)]
async fn background_work_is_bounded_and_shutdown_has_a_deadline() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(&dir, true);
    config.max_pending = 3;
    config.max_concurrent = 2;
    config.timeout = Duration::from_secs(3600);
    let service = TmuxService::new(fake.clone(), config, MapEnv::default());
    // Detect first so that only the listing hangs.
    assert!(service.detection().await.availability.is_available());
    fake.hang_on("list-sessions");

    let (sender, mut outcomes) = mpsc::channel(8);
    for id in 0..3 {
        service
            .spawn(
                id,
                TmuxCommand::Sessions(ServerScope::Managed),
                None,
                sender.clone(),
            )
            .unwrap();
    }
    let refused = service.spawn(3, TmuxCommand::Status, None, sender.clone());
    assert!(
        matches!(refused, Err(TmuxError::Refused { .. })),
        "{refused:?}"
    );
    assert_eq!(service.pending(), 3);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        outcomes.try_recv().is_err(),
        "all three are still waiting on tmux"
    );

    let summary = service.shutdown(Duration::from_secs(1)).await;
    assert_eq!(
        summary,
        ShutdownSummary {
            finished: 3,
            aborted: 0
        }
    );
    assert_eq!(service.pending(), 0);
    // After shutdown nothing new is accepted.
    assert!(matches!(
        service.spawn(9, TmuxCommand::Status, None, sender),
        Err(TmuxError::Cancelled { .. })
    ));
    assert!(matches!(
        service.execute(TmuxCommand::Status, None).await,
        Err(TmuxError::Cancelled { .. })
    ));
}

#[tokio::test]
async fn spawned_commands_deliver_their_outcome() {
    let fake = FakeTmux::new();
    let dir = tempfile::tempdir().unwrap();
    let service = managed_service(&fake, &dir);
    let (sender, mut outcomes) = mpsc::channel(4);
    service
        .spawn(7, TmuxCommand::New(WindowKind::Shell), None, sender.clone())
        .unwrap();
    let outcome = outcomes.recv().await.unwrap();
    assert_eq!(outcome.id, 7);
    assert!(matches!(outcome.result, Ok(TmuxReply::Opened { .. })));
    service
        .spawn(8, parse_command("close %99").unwrap(), None, sender)
        .unwrap();
    let outcome = outcomes.recv().await.unwrap();
    assert_eq!(outcome.id, 8);
    assert!(matches!(outcome.result, Err(TmuxError::Refused { .. })));
    let summary = service.shutdown(Duration::from_secs(1)).await;
    assert_eq!(summary.aborted, 0);
    // Shutting down the TUI never ends the managed session.
    assert!(fake.is_running());
}
