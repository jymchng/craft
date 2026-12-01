//! tmux integration against a real tmux server (PRD 07 §14.4).
//!
//! Every test starts its **own** server on a unique socket inside a
//! temporary `TMUX_TMPDIR` (see `support_tmux`). The default tmux server and
//! every other socket are never addressed: the executor used here panics if
//! the code under test tries. Each test ends by asserting that its server is
//! gone. When tmux is not installed the tests print why they were skipped.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_tmux;

use std::path::PathBuf;
use std::time::Duration;

use craft_tui::tmux::ownership::selector_key;
use craft_tui::tmux::{
    AttachMode, Authority, Availability, Capture, CaptureRange, CleanupScope, ConfigOptIn,
    ConfirmScope, Confirmation, Created, Direction, ExplicitRequest, FocusPolicy, Key,
    LayoutPreset, LineBreaks, ManagedConfig, ManagedState, ManagedWorkspace, MapEnv, NewSession,
    NewWindow, NotOwned, ObjectId, OperatingMode, Ownership, PaneCommand, PaneId, PaneScope,
    PlanAction, Resize, RunIn, RunPlacement, RunSpec, SendText, SplitDirection, SplitPane,
    SplitPreset, SplitSize, TmuxClient, TmuxCommand, TmuxEnvironment, TmuxError, TmuxEvent,
    TmuxGuard, TmuxReply, TmuxService, TmuxServiceConfig, WindowKind, WorkspaceConfig, WorkspaceId,
    detect, parse_command,
};
use support_tmux::{ScopedExec, TestServer, eventually};
use tokio_util::sync::CancellationToken;

/// A program that keeps a pane open without a shell start-up race.
fn idle() -> PaneCommand {
    PaneCommand::program(["tail", "-f", "/dev/null"])
}

fn session_spec(server: &TestServer, name: &str) -> NewSession {
    NewSession {
        name: name.into(),
        window_name: Some("shell".into()),
        start_dir: server.work_dir(),
        size: Some((120, 40)),
        command: idle(),
    }
}

fn workspace_id() -> WorkspaceId {
    WorkspaceId::new("/work/real project").unwrap()
}

async fn guard(server: &TestServer) -> TmuxGuard<ScopedExec> {
    TmuxGuard::open(server.client(), server.registry_path())
        .await
        .unwrap()
}

fn workspace(server: &TestServer, guard: TmuxGuard<ScopedExec>) -> ManagedWorkspace<ScopedExec> {
    ManagedWorkspace::new(
        guard,
        WorkspaceConfig::new(workspace_id(), server.work_dir()),
    )
}

fn confirm_workspace() -> Confirmation {
    Confirmation::by_user(ConfirmScope::Workspace(workspace_id()))
}

fn pane_id(text: &str) -> PaneId {
    text.trim().parse().unwrap()
}

async fn capture_all(client: &TmuxClient<ScopedExec>, pane: PaneId) -> String {
    let capture = Capture {
        range: CaptureRange::Everything,
        ..Capture::default()
    };
    client.capture_pane(pane, &capture).await.unwrap().text
}

async fn exit_status(client: &TmuxClient<ScopedExec>, pane: PaneId) -> (Option<i32>, Option<i32>) {
    eventually("the program to exit", || async {
        let state = client.pane_state(pane).await.unwrap();
        state.dead.then_some((state.dead_status, state.dead_signal))
    })
    .await
}

#[tokio::test]
async fn tmux_detection_reports_the_installed_tmux() {
    let Some(server) = TestServer::prepare("detection_reports_the_installed_tmux") else {
        return;
    };
    let detection = detect(
        &server.exec,
        None,
        &MapEnv::new([("PATH", std::env::var("PATH").unwrap())]),
        Duration::from_secs(20),
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(detection.availability, Availability::Available);
    let version = detection.version.unwrap();
    assert!(version.at_least(3, 0), "{version}");
    assert!(detection.capabilities.scoped_user_options);
    assert!(!detection.environment.is_inside());
    assert_eq!(server.client().version().await.unwrap(), version);

    // No server yet: typed, non-fatal.
    let client = server.client();
    assert!(matches!(
        client.list_sessions().await,
        Err(TmuxError::NoServer { .. })
    ));
    assert_eq!(client.snapshot_if_running().await.unwrap(), None);

    // Inside a pane, the environment tmux provides parses to the pane's own
    // identifiers and the server's process id.
    let env_file = server.dir.path().join("env.txt");
    let script = format!(
        "printf '%s\\n%s\\n' \"$TMUX\" \"$TMUX_PANE\" > '{}'; exec tail -f /dev/null",
        env_file.display()
    );
    let created = client
        .new_session(&NewSession {
            command: PaneCommand::program(["sh", "-c", script.as_str()]),
            ..session_spec(&server, "probe")
        })
        .await
        .unwrap();
    let text = eventually("the pane to report its environment", || async {
        std::fs::read_to_string(&env_file)
            .ok()
            .filter(|text| text.lines().count() == 2)
    })
    .await;
    let mut lines = text.lines();
    let env = MapEnv::new([
        ("TMUX", lines.next().unwrap()),
        ("TMUX_PANE", lines.next().unwrap()),
    ]);
    let identity = client.server_identity().await.unwrap();
    assert_eq!(
        TmuxEnvironment::from_env(&env),
        TmuxEnvironment::InsideTmux {
            socket_path: PathBuf::from(&identity.socket_path),
            server_pid: identity.pid,
            session_id: created.session,
            window_id: None,
            pane_id: Some(created.pane),
        }
    );
    assert_eq!(Some(identity.pid), server.server_pid());
    let location = client.locate(created.pane).await.unwrap();
    assert_eq!(location.window.id, created.window);
    assert_eq!(location.session.name, "probe");
    server.finish();
}

#[tokio::test]
async fn tmux_sessions_windows_and_panes_are_created_listed_and_changed() {
    let Some(server) = TestServer::prepare("sessions_windows_and_panes") else {
        return;
    };
    let guard = guard(&server).await;
    let client = server.client();
    let first = guard
        .create_session(&session_spec(&server, "craft-main"), None, Some("shell"))
        .await
        .unwrap();
    assert!(matches!(
        client.new_session(&session_spec(&server, "craft-main")).await,
        Err(TmuxError::DuplicateSession { name }) if name == "craft-main"
    ));

    // A start directory that tmux would otherwise expand as a format.
    let odd_dir = server.dir.path().join("odd #{pid} #(touch nope) dir");
    std::fs::create_dir(&odd_dir).unwrap();
    let session_proof = guard.prove(first.session).await.unwrap();
    let logs = guard
        .create_window(
            &NewWindow {
                session: first.session,
                name: Some("logs 日本 'q' a:b.c;".into()),
                start_dir: odd_dir.clone(),
                command: idle(),
                focus: FocusPolicy::Preserve,
            },
            Some("logs"),
            Authority::Owned(&session_proof),
        )
        .await
        .unwrap();
    let logs_proof = guard.prove(logs.pane).await.unwrap();
    let right = guard
        .split_pane(
            &SplitPane {
                target: logs.pane,
                direction: SplitDirection::Horizontal,
                size: Some(SplitSize::Percent(30)),
                start_dir: server.work_dir(),
                command: idle(),
                focus: FocusPolicy::Preserve,
            },
            Authority::Owned(&logs_proof),
        )
        .await
        .unwrap();
    let below = guard
        .split_pane(
            &SplitPane {
                target: logs.pane,
                direction: SplitDirection::Vertical,
                size: Some(SplitSize::Cells(10)),
                start_dir: server.work_dir(),
                command: idle(),
                focus: FocusPolicy::Preserve,
            },
            Authority::Owned(&logs_proof),
        )
        .await
        .unwrap();
    assert_eq!(right.window, logs.window);
    assert_eq!(below.window, logs.window);

    // Listing: names with spaces, unicode, quotes, colons and a trailing
    // semicolon come back verbatim; directories too.
    let windows = client.list_windows(Some(first.session)).await.unwrap();
    assert_eq!(windows.len(), 2);
    let listed = windows.iter().find(|w| w.id == logs.window).unwrap();
    assert_eq!(listed.name, "logs 日本 'q' a:b.c;");
    assert_eq!(listed.panes, 3);
    assert!(!listed.active, "creating a window did not take focus");
    assert!(
        windows
            .iter()
            .find(|w| w.id == first.window)
            .unwrap()
            .active
    );
    let panes = client
        .list_panes(PaneScope::Window(logs.window))
        .await
        .unwrap();
    assert_eq!(panes.len(), 3);
    let original = panes.iter().find(|p| p.id == logs.pane).unwrap();
    assert!(original.active, "splitting did not move the active pane");
    let path = eventually("the pane's directory", || async {
        let state = client.pane_state(logs.pane).await.unwrap();
        (!state.current_path.is_empty()).then_some(state.current_path)
    })
    .await;
    assert_eq!(PathBuf::from(path), odd_dir.canonicalize().unwrap());
    // Had the directory been expanded as a format, `#(touch nope)` would have
    // run in the server's working directory (this process's).
    for dir in [
        server.work_dir(),
        odd_dir.clone(),
        std::env::current_dir().unwrap(),
    ] {
        assert!(!dir.join("nope").exists(), "{}", dir.display());
    }
    let below_state = panes.iter().find(|p| p.id == below.pane).unwrap();
    assert_eq!(below_state.height, 10);
    assert_eq!(client.list_sessions().await.unwrap()[0].windows, 2);
    assert!(matches!(
        client.list_windows(Some("$99".parse().unwrap())).await,
        Err(TmuxError::SessionNotFound { .. })
    ));
    assert!(matches!(
        client.pane_state(PaneId::new(999)).await,
        Err(TmuxError::PaneNotFound { .. })
    ));

    // Resize, rename, layout: with proofs for Craft's own objects.
    let right_proof = guard.prove(right.pane).await.unwrap();
    guard
        .resize_pane(
            right.pane,
            Resize::To {
                width: Some(20),
                height: None,
            },
            Authority::Owned(&right_proof),
        )
        .await
        .unwrap();
    assert_eq!(client.pane_state(right.pane).await.unwrap().width, 20);
    guard
        .resize_pane(
            right.pane,
            Resize::By {
                direction: Direction::Left,
                cells: 5,
            },
            Authority::Owned(&right_proof),
        )
        .await
        .unwrap();
    assert_eq!(client.pane_state(right.pane).await.unwrap().width, 25);
    let window_proof = guard.prove(logs.window).await.unwrap();
    guard
        .rename_window(logs.window, "-renamed; x", Authority::Owned(&window_proof))
        .await
        .unwrap();
    assert_eq!(
        client.locate(logs.pane).await.unwrap().window.name,
        "-renamed; x"
    );
    assert!(matches!(
        guard
            .rename_window(logs.window, "#{pid}", Authority::Owned(&window_proof))
            .await,
        Err(TmuxError::InvalidArgument { .. })
    ));
    guard
        .select_layout(
            logs.window,
            LayoutPreset::EvenHorizontal,
            Authority::Owned(&window_proof),
        )
        .await
        .unwrap();
    let widths: Vec<u32> = client
        .list_panes(PaneScope::Window(logs.window))
        .await
        .unwrap()
        .iter()
        .map(|p| p.width)
        .collect();
    assert!(
        widths.iter().max().unwrap() - widths.iter().min().unwrap() <= 2,
        "{widths:?}"
    );

    // Selection is explicit, and it is the only thing that moved focus.
    guard
        .select_window(logs.window, ExplicitRequest::by_user())
        .await
        .unwrap();
    guard
        .select_pane(right.pane, ExplicitRequest::by_user())
        .await
        .unwrap();
    let location = client.locate(right.pane).await.unwrap();
    assert!(location.window.active && location.pane.active);

    assert_eq!(
        guard
            .detach_clients(
                first.session,
                Authority::Owned(&guard.prove(first.session).await.unwrap())
            )
            .await
            .unwrap(),
        0,
        "nothing is attached to a detached session"
    );
    let attach = client
        .attach_command(
            first.session,
            &TmuxEnvironment::from_env(&MapEnv::default()),
        )
        .unwrap();
    assert_eq!(attach.mode, AttachMode::Attach);
    assert_eq!(
        attach.args,
        [
            "-u",
            "-f",
            "/dev/null",
            "-L",
            server.socket.as_str(),
            "attach-session",
            "-t",
            &first.session.to_string()
        ]
    );
    server.finish();
}

#[tokio::test]
async fn tmux_programs_run_as_the_pane_process_and_report_their_exit_status() {
    let Some(server) = TestServer::prepare("programs_run_as_the_pane_process") else {
        return;
    };
    let client = server.client();
    let first = client
        .new_session(&session_spec(&server, "run"))
        .await
        .unwrap();
    let run = |command: PaneCommand, placement: RunPlacement| RunSpec {
        placement,
        start_dir: server.work_dir(),
        command,
        focus: FocusPolicy::Preserve,
    };
    let new_window = || RunPlacement::NewWindow {
        session: first.session,
        name: Some("task".into()),
    };

    // A program that exits immediately: the status is still there, because
    // remain-on-exit is set before it starts.
    let quick = client
        .run_in_pane(&run(
            PaneCommand::program(["sh", "-c", "echo out; exit 7"]),
            new_window(),
        ))
        .await
        .unwrap();
    assert_eq!(exit_status(&client, quick.pane).await, (Some(7), None));
    assert!(capture_all(&client, quick.pane).await.contains("out"));

    // Success, in a split of an existing pane.
    let split = client
        .run_in_pane(&run(
            PaneCommand::program(["true", "ignored"]),
            RunPlacement::Split {
                target: first.pane,
                direction: SplitDirection::Vertical,
                size: Some(SplitSize::Cells(5)),
            },
        ))
        .await
        .unwrap();
    assert_eq!(split.window, first.window);
    assert_eq!(exit_status(&client, split.pane).await.0, Some(0));

    // Killed by a signal.
    let signalled = client
        .run_in_pane(&run(
            PaneCommand::program(["sh", "-c", "kill -TERM $$"]),
            new_window(),
        ))
        .await
        .unwrap();
    let (status, signal) = exit_status(&client, signalled.pane).await;
    assert_eq!((status, signal), (None, Some(15)));

    // Arguments are not interpreted by any shell: metacharacters, a trailing
    // semicolon and a would-be second tmux command arrive as data.
    let canary = server.work_dir().join("pwned");
    let hostile = format!("$(touch {0}) `touch {0}` ; | > {0}", canary.display());
    let printed = client
        .run_in_pane(&run(
            PaneCommand::program(["printf", "[%s]", hostile.as_str(), "end;", "kill-server"]),
            new_window(),
        ))
        .await
        .unwrap();
    assert_eq!(exit_status(&client, printed.pane).await.0, Some(0));
    let text = capture_all(&client, printed.pane).await;
    assert!(
        text.contains(&format!("[{hostile}][end;][kill-server]")),
        "{text}"
    );
    assert!(!canary.exists());

    // A single-element program is not handed to a shell either: its name is
    // looked up as a program (and not found), nothing in it is executed.
    let single = format!("no-such-program $(touch {})", canary.display());
    let not_found = client
        .run_in_pane(&run(PaneCommand::program([single.as_str()]), new_window()))
        .await
        .unwrap();
    assert_eq!(exit_status(&client, not_found.pane).await.0, Some(127));
    assert!(!canary.exists());

    // An explicit user shell line is the one thing a shell interprets.
    let shell_line = client
        .run_in_pane(&run(
            PaneCommand::ShellLine("echo $((6 * 7)) && exit 3".into()),
            new_window(),
        ))
        .await
        .unwrap();
    assert_eq!(exit_status(&client, shell_line.pane).await.0, Some(3));
    assert!(capture_all(&client, shell_line.pane).await.contains("42"));

    assert!(
        server.is_running(),
        "no argument was parsed as a tmux command"
    );
    assert_eq!(client.list_sessions().await.unwrap().len(), 1);
    server.finish();
}

#[tokio::test]
async fn tmux_text_and_keys_are_sent_and_output_is_captured() {
    let Some(server) = TestServer::prepare("text_and_keys_are_sent") else {
        return;
    };
    let guard = guard(&server).await;
    let client = server.client();
    // `cat` echoes each line back when Enter arrives.
    let created = guard
        .create_session(
            &NewSession {
                command: PaneCommand::program(["cat", "-u"]),
                ..session_spec(&server, "keys")
            },
            None,
            None,
        )
        .await
        .unwrap();
    let proof = guard.prove(created.pane).await.unwrap();

    // Literal text: key names, flags and format syntax are just characters,
    // and the trailing semicolon survives.
    let literal = "Enter C-c -l -- #{pid} $HOME 'q' ünï;";
    guard
        .send_text(
            created.pane,
            &SendText {
                text: literal.into(),
                line_breaks: LineBreaks::Reject,
                submit: true,
            },
            Authority::Owned(&proof),
        )
        .await
        .unwrap();
    eventually("cat to echo the line", || async {
        let text = capture_all(&client, created.pane).await;
        (text.matches(literal).count() >= 2).then_some(())
    })
    .await;

    // Line breaks are sent as Enter only when asked.
    let multi = SendText {
        text: "first\nsecond".into(),
        line_breaks: LineBreaks::Reject,
        submit: false,
    };
    assert!(matches!(
        guard
            .send_text(created.pane, &multi, Authority::Owned(&proof))
            .await,
        Err(TmuxError::InvalidArgument { .. })
    ));
    guard
        .send_text(
            created.pane,
            &SendText {
                line_breaks: LineBreaks::AsEnter,
                submit: true,
                ..multi
            },
            Authority::Owned(&proof),
        )
        .await
        .unwrap();
    eventually("both lines to be echoed", || async {
        let text = capture_all(&client, created.pane).await;
        (text.matches("first").count() >= 2 && text.matches("second").count() >= 2).then_some(())
    })
    .await;

    // A bounded capture is flagged.
    let small = client
        .capture_pane(
            created.pane,
            &Capture {
                max_bytes: 8,
                ..Capture::default()
            },
        )
        .await
        .unwrap();
    assert!(small.truncated);
    assert!(small.text.len() <= 8);
    let coloured = client
        .capture_pane(
            created.pane,
            &Capture {
                escapes: true,
                range: CaptureRange::History(50),
                ..Capture::default()
            },
        )
        .await
        .unwrap();
    assert!(coloured.text.contains("first"));

    // Named keys: Ctrl+D ends `cat`; the pane (and the session) closes.
    let pid = server.server_pid();
    guard
        .send_keys(created.pane, &[Key::Ctrl('d')], Authority::Owned(&proof))
        .await
        .unwrap();
    eventually("cat to exit", || async {
        (!server.is_running()).then_some(())
    })
    .await;
    assert!(matches!(
        client.capture_pane(created.pane, &Capture::default()).await,
        Err(TmuxError::NoServer { .. })
    ));
    server.finish_expecting_exit(pid);
}

#[tokio::test]
async fn tmux_managed_workspace_lifecycle() {
    let Some(server) = TestServer::prepare("managed_workspace_lifecycle") else {
        return;
    };
    let workspace = workspace(&server, guard(&server).await);
    assert_eq!(workspace.find().await.unwrap(), None);
    assert!(!server.is_running(), "inspection starts no server");

    let handle = workspace.ensure().await.unwrap();
    assert!(handle.created);
    assert!(!workspace.ensure().await.unwrap().created, "idempotent");
    let logs = workspace.open_window(&WindowKind::Logs).await.unwrap();
    assert_eq!(
        workspace
            .open_window(&WindowKind::Logs)
            .await
            .unwrap()
            .window,
        logs.window
    );
    let task = workspace
        .run(
            PaneCommand::program(["sh", "-c", "echo building; exit 4"]),
            RunIn::NewWindow {
                name: Some("build".into()),
            },
        )
        .await
        .unwrap();
    let side = workspace
        .run(
            idle(),
            RunIn::PaneOf {
                window: WindowKind::Logs,
                preset: SplitPreset::SidePanel,
            },
        )
        .await
        .unwrap();
    assert_eq!(side.window, logs.window);
    let state = eventually("the build to finish", || async {
        let state = workspace.run_state(task.pane).await.unwrap();
        state.dead.then_some(state)
    })
    .await;
    assert_eq!(state.dead_status, Some(4));
    let capture = Capture {
        range: CaptureRange::Everything,
        ..Capture::default()
    };
    assert!(
        workspace
            .capture(task.pane, &capture)
            .await
            .unwrap()
            .text
            .contains("building")
    );
    workspace
        .arrange(&WindowKind::Logs, LayoutPreset::EvenVertical)
        .await
        .unwrap();

    let view = workspace.summary().await.unwrap().unwrap();
    assert_eq!(view.info.name, workspace.config().session_name);
    assert_eq!(view.workspace, Some(workspace_id()));
    assert_eq!(view.windows.len(), 3);
    assert_eq!(view.foreign_objects(), 0);
    let kinds: Vec<Option<&str>> = view.windows.iter().map(|w| w.kind.as_deref()).collect();
    assert_eq!(kinds, [Some("shell"), Some("logs"), Some("run")]);
    // The user's focus was never moved: the first window is still current.
    assert!(view.windows[0].info.active);

    // The registry is a private file with exactly what was created.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(server.registry_path())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    {
        let registry = workspace.guard().registry().lock().await;
        assert_eq!(registry.servers().len(), 1);
        let record = &registry.servers()[0];
        assert_eq!(record.selector, selector_key(&server.selector()));
        assert_eq!(
            (
                record.sessions.len(),
                record.windows.len(),
                record.panes.len()
            ),
            (1, 3, 4)
        );
    }

    // Teardown needs the right confirmation, then closes everything; the
    // server exits by itself and is never killed.
    let wrong = Confirmation::by_user(ConfirmScope::Workspace(WorkspaceId::new("other").unwrap()));
    assert!(matches!(
        workspace.teardown(&wrong).await,
        Err(TmuxError::Refused { .. })
    ));
    assert!(server.is_running());
    let pid = server.server_pid();
    let report = workspace.teardown(&confirm_workspace()).await.unwrap();
    assert_eq!(report.closed.len(), 8, "{report:?}");
    assert!(report.left.is_empty());
    assert!(
        workspace
            .guard()
            .registry()
            .lock()
            .await
            .servers()
            .is_empty()
    );
    assert!(!server.exec.ran("kill-server"));
    assert_eq!(workspace.find().await.unwrap(), None);
    server.finish_expecting_exit(pid);
}

#[tokio::test]
async fn tmux_a_user_pane_inside_the_managed_session_is_never_closed() {
    let Some(server) = TestServer::prepare("a_user_pane_inside_the_managed_session") else {
        return;
    };
    let workspace = workspace(&server, guard(&server).await);
    let guard = workspace.guard().clone();
    let handle = workspace.ensure().await.unwrap();
    let shell = workspace.open_window(&WindowKind::Shell).await.unwrap();
    let logs = workspace.open_window(&WindowKind::Logs).await.unwrap();

    // The user splits Craft's shell window and opens a window of their own.
    let user_pane = pane_id(&server.user_ok(&[
        "split-window",
        "-d",
        "-t",
        &shell.pane.to_string(),
        "-P",
        "-F",
        "#{pane_id}",
        "--",
        "tail",
        "-f",
        "/dev/null",
    ]));
    let user_window_pane = pane_id(&server.user_ok(&[
        "new-window",
        "-d",
        "-t",
        &format!("{}:", handle.session),
        "-P",
        "-F",
        "#{pane_id}",
        "--",
        "tail",
        "-f",
        "/dev/null",
    ]));

    // The user's pane inherits Craft's session and window tags, exactly as
    // the research probe found, and is still not Craft's.
    let inherited = server.user_ok(&[
        "display-message",
        "-p",
        "-t",
        &user_pane.to_string(),
        "#{@craft-session-id}|#{@craft-window-id}|#{@craft-owner}|#{@craft-pane-id}",
    ]);
    let owner = guard.registry().lock().await.owner().as_str().to_owned();
    assert_eq!(
        inherited,
        format!("{}|{}|{owner}|", handle.session, shell.window)
    );
    let survey = guard.survey().await.unwrap();
    assert_eq!(
        survey.ownership(user_pane),
        Ownership::NotCraft(NotOwned::NotRegistered)
    );
    assert!(!survey.is_craft(user_window_pane));
    assert!(survey.is_craft(shell.pane) && survey.is_craft(shell.window));

    // Kill attempts on the user's pane, and on anything containing it.
    assert!(matches!(
        guard.prove(user_pane).await,
        Err(TmuxError::Refused { .. })
    ));
    let window_proof = guard.prove(shell.window).await.unwrap();
    let refusal = guard
        .kill_window(
            window_proof,
            &Confirmation::by_user(ConfirmScope::Object(shell.window.into())),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&refusal, TmuxError::Refused { reason } if reason.contains(&user_pane.to_string())),
        "{refusal:?}"
    );
    let session_proof = guard.prove(handle.session).await.unwrap();
    assert!(matches!(
        guard
            .kill_session(
                session_proof,
                &Confirmation::by_user(ConfirmScope::Object(handle.session.into()))
            )
            .await,
        Err(TmuxError::Refused { .. })
    ));
    // Through the facade-level command as well.
    let service = service(&server, true);
    let close = parse_command(&format!("close {user_pane}")).unwrap();
    assert!(matches!(
        service
            .execute(
                close,
                Some(Confirmation::by_user(ConfirmScope::EverythingOwned))
            )
            .await,
        Err(TmuxError::Refused { .. })
    ));
    assert_eq!(
        server
            .client()
            .list_panes(PaneScope::All)
            .await
            .unwrap()
            .len(),
        4
    );
    for needle in ["kill-pane", "kill-window", "kill-session", "kill-server"] {
        assert!(!server.exec.ran(needle), "{needle} must not have been run");
    }

    // Teardown closes Craft's objects, leaves the user's, and explains.
    let report = workspace.teardown(&confirm_workspace()).await.unwrap();
    assert!(report.closed.contains(&ObjectId::from(shell.pane)));
    assert!(report.closed.contains(&ObjectId::from(logs.window)));
    assert!(!report.closed.contains(&ObjectId::from(user_pane)));
    let left: Vec<ObjectId> = report.left.iter().map(|left| left.object).collect();
    assert!(left.contains(&user_pane.into()), "{left:?}");
    assert!(left.contains(&handle.session.into()), "{left:?}");
    let remaining: Vec<PaneId> = server
        .client()
        .list_panes(PaneScope::All)
        .await
        .unwrap()
        .iter()
        .map(|pane| pane.id)
        .collect();
    assert_eq!(
        remaining,
        [user_pane, user_window_pane],
        "exactly the user's panes remain"
    );
    assert!(
        server.is_running(),
        "the session with the user's work is alive"
    );
    assert!(!server.exec.ran("kill-session") && !server.exec.ran("kill-server"));
    server.finish();
}

#[tokio::test]
async fn tmux_a_foreign_session_on_the_same_server_is_never_touched() {
    let Some(server) = TestServer::prepare("a_foreign_session_on_the_same_server") else {
        return;
    };
    // The user's session exists first; Craft's managed session joins it.
    server.user_ok(&[
        "new-session",
        "-d",
        "-s",
        "mine",
        "-x",
        "80",
        "-y",
        "24",
        "--",
        "tail",
        "-f",
        "/dev/null",
    ]);
    server.user_ok(&[
        "new-window",
        "-d",
        "-t",
        "=mine:",
        "--",
        "tail",
        "-f",
        "/dev/null",
    ]);
    let before = server.user_ok(&[
        "list-panes",
        "-a",
        "-F",
        "#{session_name} #{window_id} #{pane_id} #{pane_pid}",
    ]);
    let active_before = server.user_ok(&[
        "display-message",
        "-p",
        "-t",
        "=mine:",
        "#{window_id} #{pane_id}",
    ]);
    let options_before = server.user_ok(&["show-options", "-t", "=mine:"]);

    let workspace = workspace(&server, guard(&server).await);
    let guard = workspace.guard().clone();
    workspace.ensure().await.unwrap();
    workspace.open_window(&WindowKind::Logs).await.unwrap();

    let survey = guard.survey().await.unwrap();
    let foreign = survey
        .snapshot
        .sessions
        .iter()
        .find(|s| s.name == "mine")
        .unwrap();
    assert!(!survey.is_craft(foreign.id));
    assert!(matches!(
        guard.prove(foreign.id).await,
        Err(TmuxError::Refused { .. })
    ));
    // Managed configuration is refused there too.
    assert!(matches!(
        ManagedConfig::new(guard.clone())
            .apply(foreign.id, ConfigOptIn::by_user())
            .await,
        Err(TmuxError::Refused { .. })
    ));

    // A whole-server cleanup closes Craft's session and nothing else.
    let everything = Confirmation::by_user(ConfirmScope::EverythingOwned);
    let report = guard
        .cleanup(CleanupScope::Server, &everything)
        .await
        .unwrap();
    assert_eq!(report.closed.len(), 5, "{report:?}");
    assert!(report.left.is_empty(), "{report:?}");
    let after = server.user_ok(&[
        "list-panes",
        "-a",
        "-F",
        "#{session_name} #{window_id} #{pane_id} #{pane_pid}",
    ]);
    assert_eq!(
        after, before,
        "the user's session is byte-for-byte as it was"
    );
    let active_after = server.user_ok(&[
        "display-message",
        "-p",
        "-t",
        "=mine:",
        "#{window_id} #{pane_id}",
    ]);
    assert_eq!(active_after, active_before, "the user's focus never moved");
    assert_eq!(
        server.user_ok(&["show-options", "-t", "=mine:"]),
        options_before,
        "no option was set on it"
    );
    assert!(!server.exec.ran("kill-server"));
    server.finish();
}

#[tokio::test]
async fn tmux_a_server_restart_invalidates_stale_registry_entries() {
    let Some(server) = TestServer::prepare("a_server_restart_invalidates") else {
        return;
    };
    let workspace = workspace(&server, guard(&server).await);
    let guard = workspace.guard().clone();
    let first = workspace.ensure().await.unwrap();
    let shell = workspace.open_window(&WindowKind::Shell).await.unwrap();
    let old_identity = guard.client().server_identity().await.unwrap();
    let proof = guard.prove(shell.pane).await.unwrap();
    let owner = guard.registry().lock().await.owner().as_str().to_owned();

    // The server dies. The *user* starts a new one on the same socket with a
    // session of the same name; identifiers restart, and they copy the tags.
    let old_pid = server.server_pid();
    server.user_ok(&["kill-server"]);
    eventually("the old server to exit", || async {
        (!server.is_running()
            && old_pid.is_some_and(|pid| !std::path::Path::new(&format!("/proc/{pid}")).exists()))
        .then_some(())
    })
    .await;
    // Server start times have one-second resolution; make sure the identity
    // differs even if the process id were reused.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let name = workspace.config().session_name.clone();
    let ids = server.user_ok(&[
        "new-session",
        "-d",
        "-s",
        &name,
        "-P",
        "-F",
        "#{session_id} #{window_id} #{pane_id}",
        "--",
        "tail",
        "-f",
        "/dev/null",
    ]);
    assert_eq!(
        ids,
        format!("{} {} {}", first.session, shell.window, shell.pane),
        "the new server reuses the old identifiers"
    );
    server.user_ok(&[
        "set-option",
        "-t",
        &first.session.to_string(),
        "@craft-session-id",
        &first.session.to_string(),
    ]);
    server.user_ok(&[
        "set-option",
        "-t",
        &first.session.to_string(),
        "@craft-owner",
        &owner,
    ]);
    server.user_ok(&[
        "set-option",
        "-w",
        "-t",
        &shell.window.to_string(),
        "@craft-window-id",
        &shell.window.to_string(),
    ]);
    server.user_ok(&[
        "set-option",
        "-p",
        "-t",
        &shell.pane.to_string(),
        "@craft-pane-id",
        &shell.pane.to_string(),
    ]);

    let new_identity = guard.client().server_identity().await.unwrap();
    assert_ne!(new_identity, old_identity);
    assert_eq!(new_identity.socket_path, old_identity.socket_path);

    // Same ids, same tags, same socket: still not Craft's.
    let survey = guard.survey().await.unwrap();
    for object in [
        ObjectId::from(first.session),
        shell.window.into(),
        shell.pane.into(),
    ] {
        assert_eq!(
            survey.ownership(object),
            Ownership::NotCraft(NotOwned::NotRegistered),
            "{object}"
        );
    }
    let refusal = guard
        .kill_pane(
            proof,
            &Confirmation::by_user(ConfirmScope::Object(shell.pane.into())),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&refusal, TmuxError::Refused { reason } if reason.contains("restarted")),
        "{refusal:?}"
    );
    assert_eq!(
        workspace
            .teardown(&confirm_workspace())
            .await
            .unwrap()
            .closed,
        Vec::new()
    );
    // The stale records are gone and the foreign session was not adopted.
    assert!(guard.registry().lock().await.servers().is_empty());
    assert!(matches!(
        workspace.ensure().await,
        Err(TmuxError::Refused { reason }) if reason.contains("not adopted")
    ));
    assert_eq!(
        server.user_ok(&["list-panes", "-a", "-F", "#{pane_id}"]),
        shell.pane.to_string()
    );
    assert!(!server.exec.ran("kill-pane") && !server.exec.ran("kill-session"));
    server.finish();
}

#[tokio::test]
async fn tmux_managed_configuration_is_scoped_planned_and_reverted() {
    let Some(server) = TestServer::prepare("managed_configuration") else {
        return;
    };
    let workspace = workspace(&server, guard(&server).await);
    let handle = workspace.ensure().await.unwrap();
    let session = handle.session.to_string();
    let config = ManagedConfig::new(workspace.guard().clone());
    let globals = || {
        (
            server.user_ok(&["show-options", "-g"]),
            server.user_ok(&["show-options", "-g", "-w"]),
            server.user_ok(&["show-options", "-s"]),
        )
    };
    let globals_before = globals();
    let local = |name: &str| server.user_ok(&["show-options", "-v", "-t", &session, name]);
    // The session has its own status-left already.
    server.user_ok(&["set-option", "-t", &session, "status-left", "mine "]);

    let plan = config.plan(handle.session).await.unwrap();
    assert_eq!(plan.items.len(), 3);
    assert_eq!(plan.items[0].option, "history-limit");
    assert_eq!(plan.items[0].action, PlanAction::Set);
    assert_eq!(plan.items[0].effective.as_deref(), Some("2000"));
    assert_eq!(plan.items[2].action, PlanAction::KeepExisting);
    assert_eq!(local("history-limit"), "", "planning changed nothing");

    let report = config
        .apply(handle.session, ConfigOptIn::by_user())
        .await
        .unwrap();
    assert_eq!(report.changed, ["history-limit", "renumber-windows"]);
    assert_eq!(local("history-limit"), "50000");
    assert_eq!(local("renumber-windows"), "on");
    assert_eq!(
        local("status-left"),
        "mine",
        "an existing value is never overwritten"
    );
    assert_eq!(
        globals(),
        globals_before,
        "no global or server option changed"
    );

    let again = config.plan(handle.session).await.unwrap();
    assert!(!again.changes_anything());
    assert!(again.items[0].set_by_craft);

    let reverted = config.revert(handle.session).await.unwrap();
    assert_eq!(reverted.changed, ["history-limit", "renumber-windows"]);
    assert_eq!(local("history-limit"), "");
    assert_eq!(local("renumber-windows"), "");
    assert_eq!(local("status-left"), "mine");
    assert_eq!(globals(), globals_before);

    let pid = server.server_pid();
    server.user_ok(&["set-option", "-u", "-t", &session, "status-left"]);
    workspace.teardown(&confirm_workspace()).await.unwrap();
    server.finish_expecting_exit(pid);
}

fn service(server: &TestServer, managed: bool) -> TmuxService<ScopedExec> {
    let mut config = TmuxServiceConfig::new(server.registry_path());
    config.binary = Some(server.binary.clone());
    config.managed_socket = Some(server.selector());
    config.managed_config_file = Some(PathBuf::from("/dev/null"));
    config.timeout = Duration::from_secs(20);
    if managed {
        config = config.with_managed(WorkspaceConfig::new(workspace_id(), server.work_dir()));
    }
    TmuxService::new(server.exec.clone(), config, MapEnv::default())
}

async fn run(service: &TmuxService<ScopedExec>, line: &str) -> TmuxReply {
    service
        .execute(parse_command(line).unwrap(), None)
        .await
        .unwrap_or_else(|error| panic!("`/tmux {line}` failed: {error}"))
}

#[tokio::test]
async fn tmux_the_facade_drives_a_real_managed_workspace() {
    let Some(server) = TestServer::prepare("the_facade_drives_a_real_managed_workspace") else {
        return;
    };
    let service = service(&server, true);
    let status = service.status().await;
    assert_eq!(status.mode, OperatingMode::Managed);
    assert!(status.availability.is_available());
    assert_eq!(status.managed.unwrap().state, ManagedState::NotRunning);
    assert!(!server.is_running());

    let TmuxReply::Opened {
        session,
        pane: shell,
        ..
    } = run(&service, "new").await
    else {
        panic!("expected Opened");
    };
    assert_eq!(service.refresh().await.unwrap(), Vec::new(), "baseline");
    let TmuxReply::Opened { pane: split, .. } = run(&service, "split v -- tail -f /dev/null").await
    else {
        panic!("expected Opened");
    };
    let TmuxReply::Opened { pane: task, .. } = run(
        &service,
        "run --name build sh -c 'echo \"built ok\"; exit 2'",
    )
    .await
    else {
        panic!("expected Opened");
    };
    let exited = eventually("refresh to notice the exit", || async {
        service
            .refresh()
            .await
            .unwrap()
            .into_iter()
            .find(|event| matches!(event, TmuxEvent::PaneExited { .. }))
    })
    .await;
    assert_eq!(
        exited,
        TmuxEvent::PaneExited {
            pane: task,
            status: Some(2),
            signal: None
        }
    );
    let TmuxReply::Captured(captured) = run(&service, &format!("capture {task} 100")).await else {
        panic!("expected Captured");
    };
    assert!(captured.text.contains("built ok"), "{}", captured.text);

    let TmuxReply::Tree(tree) = run(&service, "panes").await else {
        panic!("expected Tree");
    };
    assert_eq!(tree.len(), 1);
    assert!(
        tree[0]
            .windows
            .iter()
            .flat_map(|w| &w.panes)
            .all(|p| p.ownership.is_craft())
    );
    let TmuxReply::Attach(attach) = run(&service, "attach").await else {
        panic!("expected Attach");
    };
    assert_eq!(
        attach.args.last().map(String::as_str),
        Some(&*session.to_string())
    );
    assert!(attach.args.contains(&server.socket));
    let TmuxReply::ConfigPlan(plan) = run(&service, "config").await else {
        panic!("expected ConfigPlan");
    };
    assert!(plan.changes_anything());

    // Close one pane: confirm first.
    let close = parse_command(&format!("close {split}")).unwrap();
    let TmuxReply::NeedsConfirmation(request) = service.execute(close.clone(), None).await.unwrap()
    else {
        panic!("expected NeedsConfirmation");
    };
    assert_eq!(
        server
            .client()
            .list_panes(PaneScope::All)
            .await
            .unwrap()
            .len(),
        3
    );
    service
        .execute(close, Some(request.confirm()))
        .await
        .unwrap();
    assert_eq!(
        server
            .client()
            .list_panes(PaneScope::All)
            .await
            .unwrap()
            .len(),
        2
    );
    let _ = shell;

    // Close the workspace: confirm first; then the server exits by itself.
    let close = parse_command("close workspace").unwrap();
    let TmuxReply::NeedsConfirmation(request) = service.execute(close.clone(), None).await.unwrap()
    else {
        panic!("expected NeedsConfirmation");
    };
    assert!(request.will_leave.is_empty());
    assert!(server.is_running(), "asking changed nothing");
    let pid = server.server_pid();
    let TmuxReply::Closed(report) = service
        .execute(close, Some(request.confirm()))
        .await
        .unwrap()
    else {
        panic!("expected Closed");
    };
    assert_eq!(report.closed.len(), request.will_close.len());
    assert!(!server.exec.ran("kill-server"));
    let events = service.refresh().await.unwrap();
    assert!(
        events.contains(&TmuxEvent::ManagedSessionLost),
        "{events:?}"
    );
    let summary = service.shutdown(Duration::from_secs(5)).await;
    assert_eq!(summary.aborted, 0);
    server.finish_expecting_exit(pid);
}

#[tokio::test]
async fn tmux_quitting_the_tui_leaves_the_managed_session_running() {
    let Some(server) = TestServer::prepare("quitting_the_tui") else {
        return;
    };
    let first = service(&server, true);
    let TmuxReply::Opened { session, pane, .. } = run(&first, "new logs").await else {
        panic!("expected Opened");
    };
    first.shutdown(Duration::from_secs(5)).await;
    drop(first);
    assert!(server.is_running(), "shutdown closes nothing");

    // A new TUI instance finds the same session and still owns it.
    let second = service(&server, true);
    let status = second.status().await;
    let Some(ManagedState::Running {
        session: found,
        foreign,
        ..
    }) = status.managed.map(|managed| managed.state)
    else {
        panic!("the managed session should be running");
    };
    assert_eq!((found, foreign), (session, 0));
    let TmuxReply::Opened { pane: again, .. } = run(&second, "new logs").await else {
        panic!("expected Opened");
    };
    assert_eq!(again, pane, "the existing logs window is reused");
    assert!(matches!(
        second
            .execute(TmuxCommand::New(WindowKind::Custom("#bad".into())), None)
            .await,
        Err(TmuxError::InvalidArgument { .. })
    ));
    server.finish();
}

/// `Created` identifiers come from tmux, not from assumptions.
#[tokio::test]
async fn tmux_identifiers_are_whatever_tmux_assigned() {
    let Some(server) = TestServer::prepare("identifiers_are_whatever_tmux_assigned") else {
        return;
    };
    let client = server.client();
    let a: Created = client
        .new_session(&session_spec(&server, "a"))
        .await
        .unwrap();
    let b: Created = client
        .new_session(&session_spec(&server, "b"))
        .await
        .unwrap();
    assert_ne!(a.session, b.session);
    assert_ne!(a.window, b.window);
    assert_ne!(a.pane, b.pane);
    let snapshot = client.snapshot().await.unwrap();
    assert_eq!(snapshot.sessions.len(), 2);
    assert_eq!(snapshot.panes.len(), 2);
    assert_eq!(Some(snapshot.server.pid), server.server_pid());
    assert!(snapshot.session(a.session).is_some_and(|s| s.name == "a"));
    server.finish();
}
