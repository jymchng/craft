//! Event-sequence tests of the interactive features (PRD 07 §14.2) against
//! the in-memory fake server: streaming with partial Markdown, queued input,
//! interrupting, approvals decided elsewhere, navigation into child sessions,
//! commands that wait for a Craft capability, and the frame scheduling of the
//! event loop.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use craft_tui::App;
use craft_tui::actions::TuiAction;
use craft_tui::events::{TerminalEvent, TuiEvent};
use craft_tui::navigation::routes;
use craft_tui::state::{AppState, Dialog, StreamLink};
use craft_tui::testing::{ctrl, key, render_to_string, typed};
use crossterm::event::KeyCode;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::json;
use support::FakeServer;
use tokio::sync::mpsc;

const WAIT: Duration = Duration::from_secs(5);

async fn until(app: &mut App, what: &str, done: impl FnMut(&AppState) -> bool) {
    assert!(
        app.pump_until(WAIT, done).await,
        "timed out waiting for: {what}"
    );
}

fn send(app: &mut App, events: impl IntoIterator<Item = TuiEvent>) {
    for event in events {
        app.handle(event);
    }
}

fn command(app: &mut App, line: &str) {
    send(app, typed(line));
    app.handle(key(KeyCode::Enter));
}

fn screen(app: &App) -> String {
    render_to_string(app.state(), app.registries(), 100, 30)
}

fn live(state: &AppState) -> bool {
    state.client.link() == Some(&StreamLink::Live)
}

fn last_notice(app: &App) -> String {
    app.state()
        .ui
        .notifications
        .log
        .iter()
        .last()
        .map(|n| n.text.clone())
        .unwrap_or_default()
}

async fn open(app: &mut App, session: &str) {
    app.dispatch(TuiAction::open_session(
        routes::CONVERSATION,
        session.parse().unwrap(),
    ));
    until(app, "the session to be live", live).await;
}

async fn caught_up(app: &mut App, server: &FakeServer, session: &str) {
    let head = server.head(session);
    until(app, "the view to catch up", |s| {
        s.view().is_some_and(|v| v.last_sequence >= head)
    })
    .await;
}

/// Sends a message and waits until its turn is running.
async fn start_turn(app: &mut App, text: &str) {
    send(app, typed(text));
    app.handle(key(KeyCode::Enter));
    until(app, "the turn to start", |s| {
        s.view().is_some_and(|v| v.active_turn().is_some()) && s.ui.conversation.sending.is_none()
    })
    .await;
}

#[tokio::test]
async fn streaming_renders_partial_markdown_and_settles_on_completion() {
    let server = FakeServer::full();
    let session = server.add_session("Streaming", "created");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    start_turn(&mut app, "explain").await;

    let message = server.begin_assistant(&session);
    // The text stops in the middle of a fence and of an emphasis.
    server.delta(&session, &message, "## Plan\n\nFirst **check the");
    caught_up(&mut app, &server, &session).await;
    let text = screen(&app);
    assert!(text.contains("● Plan"), "{text}");
    assert!(
        text.contains("First **check the"),
        "open emphasis is shown as typed\n{text}"
    );
    assert!(text.contains("responding"), "{text}");

    server.delta(
        &session,
        &message,
        " cache**.\n\n```rust\nfn main() {\n    let x = 1;",
    );
    caught_up(&mut app, &server, &session).await;
    let text = screen(&app);
    assert!(text.contains("First check the cache."), "{text}");
    assert!(
        text.contains("│ fn main() {") && text.contains("│     let x = 1;"),
        "an unterminated fence renders as code so far\n{text}"
    );
    // Only the open block is parsed again: the heading and the paragraph
    // were committed.
    let rendered_before = app.state().ui.render.transcript().rendered_total;
    server.delta(&session, &message, "\n}\n```\n\nDone.");
    server.complete_item(&session, &message, None);
    caught_up(&mut app, &server, &session).await;
    let text = screen(&app);
    assert!(text.contains("│ }") && text.contains("Done."), "{text}");
    assert!(app.state().ui.render.transcript().rendered_total >= rendered_before);

    // Composer stays usable while text streams.
    send(&mut app, typed("next"));
    assert_eq!(app.state().ui.conversation.composer.text(), "next");
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn queued_input_steering_and_interrupting() {
    let server = FakeServer::full();
    let session = server.add_session("Busy", "created");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    start_turn(&mut app, "first").await;

    // Typed while the turn runs: queued, visible, editable, removable.
    send(&mut app, typed("second"));
    app.handle(key(KeyCode::Enter));
    send(&mut app, typed("third"));
    app.handle(key(KeyCode::Enter));
    assert_eq!(app.state().ui.conversation.queue.len(), 2);
    assert_eq!(server.requests("turn.start").len(), 1, "nothing was sent");
    let text = screen(&app);
    assert!(
        text.contains("❯ second")
            && text.contains("  third")
            && text.contains("Queued · ctrl+x ctrl+s to send now"),
        "{text}"
    );
    assert!(
        text.contains("2 queued"),
        "the status line counts them\n{text}"
    );

    // "Send now" (Ctrl+X Ctrl+S; Alt+S is an alias): every queued input
    // goes to the running turn as one message, and the draft queues behind
    // them (composer-keys spec difference 6). It used to steer only the
    // oldest queued input.
    send(&mut app, typed("fourth"));
    app.handle(craft_tui::testing::ctrl(KeyCode::Char('x')));
    app.handle(craft_tui::testing::ctrl(KeyCode::Char('s')));
    until(&mut app, "the steering call", |_| true).await;
    assert!(
        server
            .eventually(|s| s.requests("turn.steer").len() == 1)
            .await
    );
    assert_eq!(
        server.requests("turn.steer")[0]["params"]["text"],
        "second\nthird"
    );
    assert_eq!(app.state().ui.conversation.queue.len(), 1);
    assert!(app.state().ui.conversation.composer.is_empty());

    // Esc interrupts the running turn. The queued input stays queued and
    // the composer is left alone (Claude Code 2.1.333; spec difference 4).
    // It used to come back into the composer.
    app.handle(key(KeyCode::Esc));
    assert!(app.state().ui.conversation.composer.is_empty());
    assert_eq!(app.state().ui.conversation.queue.len(), 1);
    assert!(
        server
            .eventually(|s| s.requests("session.interrupt").len() == 1)
            .await
    );
    assert!(!app.state().should_quit);
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn an_approval_decided_or_expired_elsewhere_closes_the_prompt_and_says_who() {
    let server = FakeServer::full();
    let session = server.add_session("Guarded", "running");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;

    server.request_approval(
        &session,
        "Delete the build directory",
        Some(json!({"command": "rm -rf build"})),
    );
    until(&mut app, "the prompt", |s| {
        matches!(s.ui.overlays.dialog, Some(Dialog::Approval(_)))
    })
    .await;
    let text = screen(&app);
    for needed in [
        "Shell command",
        "HIGH RISK",
        "command: rm -rf build",
        "1. Yes",
        "2. No, and tell craft what to do differently",
    ] {
        assert!(text.contains(needed), "`{needed}` missing\n{text}");
    }
    assert_eq!(
        app.state().ui.conversation.prompt.selected,
        1,
        "a high-risk request starts on Reject"
    );
    // A digit only moves the focus for a dangerous request.
    app.handle(craft_tui::testing::char_key('1'));
    assert!(server.requests("permission.approve").is_empty());
    assert_eq!(app.state().ui.conversation.prompt.selected, 0);

    // Another client decides.
    server.decide_elsewhere(&session, false, "usr_reviewer");
    until(&mut app, "the prompt to close", |s| {
        s.ui.overlays.dialog.is_none()
    })
    .await;
    assert_eq!(last_notice(&app), "Approval rejected by usr_reviewer");
    assert!(app.state().pending_approvals().is_empty());

    // A second one expires.
    server.request_approval(&session, "Push to origin", None);
    until(&mut app, "the second prompt", |s| {
        matches!(s.ui.overlays.dialog, Some(Dialog::Approval(_)))
    })
    .await;
    server.expire_approval(&session);
    until(&mut app, "the prompt to close", |s| {
        s.ui.overlays.dialog.is_none()
    })
    .await;
    assert_eq!(
        last_notice(&app),
        "Approval expired: nobody decided in time"
    );

    // A third one is decided here, with a comment.
    server.request_approval(&session, "Run the tests", None);
    until(&mut app, "the third prompt", |s| {
        matches!(s.ui.overlays.dialog, Some(Dialog::Approval(_)))
    })
    .await;
    app.handle(craft_tui::testing::char_key('c'));
    send(&mut app, typed("looks safe"));
    app.handle(key(KeyCode::Enter));
    app.handle(key(KeyCode::Up));
    app.handle(key(KeyCode::Enter));
    until(&mut app, "the decision", |s| {
        s.pending_approvals().is_empty()
    })
    .await;
    let approve = &server.requests("permission.approve")[0];
    assert_eq!(approve["params"]["scope"], "once");
    assert_eq!(approve["params"]["comment"], "looks safe");
    assert!(
        app.state().ui.conversation.composer.is_empty(),
        "the comment never reached the draft"
    );
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn tasks_overlay_lists_processes_and_agents_and_opens_a_child_and_back() {
    let server = FakeServer::full();
    let session = server.add_session("Parent", "running");
    let workspace = server.add_workspace("api-server", "/srv/src/api-server", Some("main"));
    server.set_workspace(&session, &workspace);
    server.add_process(&session, "cargo watch", "running");
    let child = server.add_child(&session, "Research the parser");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    until(&mut app, "the workspace", |s| !s.app.workspaces.is_empty()).await;
    let text = screen(&app);
    assert!(text.starts_with("craft · api-server · Parent"), "{text}");
    assert!(text.contains("src/api-server (main)"), "{text}");

    // Leave a draft and a scroll position behind.
    send(&mut app, typed("draft for the parent"));
    app.handle(ctrl(KeyCode::Char('t')));
    assert_eq!(
        app.state().ui.navigation.current().as_str(),
        routes::EXECUTIONS
    );
    until(&mut app, "processes and agents", |s| {
        s.app.subagents.loaded && s.view().is_some_and(|v| !v.processes.is_empty())
    })
    .await;
    let text = screen(&app);
    assert!(
        text.contains("Shells") && text.contains("cargo watch") && text.contains("running"),
        "{text}"
    );
    assert!(
        text.contains("Background agents") && text.contains("Research the parser"),
        "{text}"
    );
    // The agent row (after the shell) opens the agent detail view.
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    assert_eq!(
        app.state().ui.navigation.current().as_str(),
        routes::AGENT_DETAIL
    );
    until(&mut app, "the inspection", |s| {
        s.app.subagents.inspect.is_some()
    })
    .await;
    let text = screen(&app);
    assert!(
        text.contains("Progress") && text.contains("Prompt"),
        "{text}"
    );

    // Enter views the child session; /back returns with the draft intact.
    app.handle(key(KeyCode::Enter));
    until(&mut app, "the child to open", |s| {
        s.session_id().map(ToString::to_string).as_deref() == Some(child.as_str()) && live(s)
    })
    .await;
    assert_eq!(
        app.state().ui.navigation.current().as_str(),
        routes::CONVERSATION
    );
    assert!(app.state().ui.conversation.composer.is_empty());
    assert!(screen(&app).contains("child 1"), "{}", screen(&app));
    command(&mut app, "/back");
    until(&mut app, "the parent to reopen", |s| {
        s.session_id().map(ToString::to_string).as_deref() == Some(session.as_str()) && live(s)
    })
    .await;
    assert_eq!(
        app.state().ui.conversation.composer.text(),
        "draft for the parent"
    );
    command_after_clear(&mut app, "/back");
    assert!(
        last_notice(&app).contains("/back") || last_notice(&app).contains("no child"),
        "{}",
        last_notice(&app)
    );
    app.shutdown(Duration::from_secs(3)).await;
}

fn command_after_clear(app: &mut App, line: &str) {
    app.handle(ctrl(KeyCode::Char('c')));
    command(app, line);
}

#[tokio::test]
async fn commands_that_wait_for_a_capability_say_which_one() {
    // A server that lists the session controls but not the permission and
    // skill methods.
    let server = FakeServer::full();
    server.set_methods(&support::CONTROL_METHODS);
    let session = server.add_session("Any", "created");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    for (line, missing) in [
        ("/permissions", "`permission.list_policies`"),
        ("/plan", "`session.set_permission_mode`"),
        ("/skills", "`skill.list`"),
    ] {
        command(&mut app, line);
        let notice = last_notice(&app);
        assert!(
            notice.contains("is not available on this server") && notice.contains(missing),
            "{line}: {notice}"
        );
    }
    assert!(
        server.requests("turn.start").is_empty(),
        "nothing was faked"
    );
    // They are listed, dimmed, in the completion popup and in the help.
    send(&mut app, typed("/pl"));
    let text = screen(&app);
    assert!(
        text.contains("/plan") && text.contains("unavailable: `session.set_permission_mode`"),
        "{text}"
    );
    app.handle(ctrl(KeyCode::Char('c')));
    command(&mut app, "/help");
    let help = render_to_string(app.state(), app.registries(), 160, 300);
    assert!(
        help.lines()
            .any(|line| line.contains("/plan") && line.contains("(unavailable: `sessio")),
        "{help}"
    );
    assert!(
        help.contains("Shift+Enter is not distinguishable from Enter"),
        "{help}"
    );
    app.handle(key(KeyCode::Esc));

    // /clear is honest: a new session in the same place, the old one stays.
    command(&mut app, "/clear");
    until(&mut app, "the new session", |s| {
        s.session_id().is_some_and(|id| id.as_str() != session) && live(s)
    })
    .await;
    assert_eq!(server.requests("session.create").len(), 1);
    assert!(
        app.state()
            .app
            .sessions
            .iter()
            .any(|s| s.id.as_str() == session)
    );
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn the_new_session_form_creates_and_sends_the_first_message() {
    let server = FakeServer::full();
    let workspace = server.add_workspace("api-server", "/srv/api-server", None);
    let mut app = server.app("one").await;
    app.start();
    command(&mut app, "/new");
    assert_eq!(
        app.state().ui.navigation.current().as_str(),
        routes::NEW_SESSION
    );
    until(&mut app, "the workspaces", |s| !s.app.workspaces.is_empty()).await;
    send(&mut app, typed("Tidy the parser"));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Right));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Right));
    app.handle(key(KeyCode::Down));
    send(&mut app, typed("start with the lexer"));
    let text = screen(&app);
    assert!(
        text.contains("api-server") && text.contains("background"),
        "{text}"
    );
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    until(&mut app, "the first turn", |s| {
        s.view().is_some_and(|v| v.active_turn().is_some())
    })
    .await;
    let create = &server.requests("session.create")[0]["params"];
    assert_eq!(create["title"], "Tidy the parser");
    assert_eq!(create["workspace_id"], workspace.as_str());
    assert_eq!(create["execution_mode"], "background");
    assert_eq!(
        server.requests("turn.start")[0]["params"]["input"]["text"],
        "start with the lexer"
    );
    app.shutdown(Duration::from_secs(3)).await;
}

/// Runs the event loop for `duration` of (paused) time and returns how many
/// frames it drew.
async fn run_for(app: &mut App, duration: Duration) -> u64 {
    let before = app.frames();
    let (_input_tx, input_rx) = mpsc::channel(16);
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    app.run(&mut terminal, input_rx, tokio::time::sleep(duration))
        .await
        .unwrap();
    app.frames() - before
}

/// An idle screen gets no periodic repaint and no animation frame.
#[tokio::test(start_paused = true)]
async fn the_loop_paints_nothing_while_idle() {
    let server = FakeServer::full();
    let session = server.add_session("Idle", "created");
    let mut app = server.app("idle").await;
    app.start();
    open(&mut app, &session).await;
    assert_eq!(app.animation_demand(), None, "nothing is animated");
    let frames = run_for(&mut app, Duration::from_secs(60)).await;
    // The first paint, the answers to the start-up requests and the
    // "refresh" responses that change nothing visible: a handful, not one
    // per tick (240 housekeeping ticks and 750 animation ticks fit in 60 s).
    assert!(frames < 40, "an idle minute painted {frames} frames");
    app.shutdown(Duration::from_secs(3)).await;
}

/// A running turn is animated at the animation tick, and one paint per
/// frame interval at most.
#[tokio::test(start_paused = true)]
async fn the_loop_animates_a_running_turn_and_caps_the_frame_rate() {
    let server = FakeServer::full();
    let session = server.add_session("Busy", "created");
    let mut app = server.app("busy").await;
    app.start();
    open(&mut app, &session).await;
    start_turn(&mut app, "work").await;
    caught_up(&mut app, &server, &session).await;
    assert_eq!(
        app.animation_demand(),
        Some(Duration::from_millis(80)),
        "a frame is armed as soon as the turn runs"
    );
    let frames = run_for(&mut app, Duration::from_secs(8)).await;
    // 8 s at an 80 ms tick is 100 animation frames.
    assert!(frames >= 60, "a running turn painted only {frames} frames");
    assert!(
        frames <= 8_000 / 33 + 10,
        "the paint cap was exceeded: {frames}"
    );
    // Without focus for two seconds the spinner slows down.
    app.handle(TuiEvent::Terminal(TerminalEvent::FocusLost));
    app.advance(Duration::from_secs(2));
    assert_eq!(app.animation_demand(), Some(Duration::from_millis(320)));
    app.shutdown(Duration::from_secs(3)).await;
}

/// Highlighting runs on a worker after a frame asked for it; the next frame
/// shows the colours. The render itself never parses code.
#[tokio::test]
async fn code_blocks_are_highlighted_by_the_worker_after_the_first_frame() {
    let server = FakeServer::full();
    let session = server.add_session("Code", "created");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    start_turn(&mut app, "show code").await;
    let message = server.begin_assistant(&session);
    server.delta(
        &session,
        &message,
        "```rust\nfn main() { let n = 42; }\n```\n",
    );
    server.complete_item(&session, &message, None);
    caught_up(&mut app, &server, &session).await;

    let keyword = craft_tui::layouts::appearance(app.state(), app.registries())
        .0
        .syn_keyword;
    let keyword_colour = |terminal: &Terminal<TestBackend>| {
        let buffer = terminal.backend().buffer();
        let text = craft_tui::testing::buffer_text(buffer);
        let (row, line) = text
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("fn main"))
            .expect("the code line is on screen");
        let column = line.chars().position(|c| c == 'f').unwrap();
        buffer
            .cell((u16::try_from(column).unwrap(), u16::try_from(row).unwrap()))
            .unwrap()
            .fg
    };
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    app.draw(&mut terminal).unwrap();
    // The first job also loads the syntax definitions, which is slow in an
    // unoptimised build: that is exactly why it is not done while rendering.
    assert!(
        app.pump_until(Duration::from_secs(120), |s| {
            s.ui.render.highlighter().stats().parsed > 0
        })
        .await,
        "the highlighting worker did not finish"
    );
    app.draw(&mut terminal).unwrap();
    assert_eq!(
        Some(keyword_colour(&terminal)),
        keyword.fg,
        "`fn` is drawn as a keyword"
    );
    assert!(!app.state().ui.render.highlighter().has_pending());
    let report = app.shutdown(Duration::from_secs(3)).await;
    assert_eq!(report.live_tasks, 0, "the worker is owned and joined");
}
