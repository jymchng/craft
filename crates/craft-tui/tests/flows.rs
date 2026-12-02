//! Event-sequence and client-integration tests (PRD 06 §16.4, §16.5): the
//! whole TUI, headless, against a scripted fake server over the SDK's
//! in-memory transport.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use craft_protocol::error::ErrorKind;
use craft_tui::App;
use craft_tui::actions::TuiAction;
use craft_tui::events::{TerminalEvent, TuiEvent};
use craft_tui::navigation::routes;
use craft_tui::state::{ActivityKind, ActivityState, AppState, Dialog, StreamLink};
use craft_tui::testing::{buffer_text, char_key, ctrl, key, render_to_string, typed};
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

fn notices(app: &App) -> Vec<String> {
    app.state()
        .ui
        .notifications
        .log
        .iter()
        .map(|n| n.text.clone())
        .collect()
}

async fn open(app: &mut App, session: &str) {
    app.dispatch(TuiAction::open_session(
        routes::CONVERSATION,
        session.parse().unwrap(),
    ));
    until(app, "the session to be live", live).await;
}

/// Create a session, send a message, receive streaming text, observe tool
/// activity, decide an approval, see completion, navigate away and back.
#[tokio::test]
async fn full_conversation_flow_preserves_state_across_navigation() {
    let server = FakeServer::full();
    let mut app = server.app("one").await;
    app.start();
    until(&mut app, "the session list", |s| s.app.sessions_loaded).await;
    assert!(screen(&app).contains("No session open."));

    // 1-2. Create a session; it is opened and followed live.
    command(&mut app, "/new Fix parser");
    until(&mut app, "the new session to open", |s| {
        s.view().is_some() && live(s)
    })
    .await;
    let session = app.state().session_id().unwrap().to_string();
    assert_eq!(app.state().view().unwrap().session.title, "Fix parser");
    assert!(
        app.state()
            .client
            .subscription
            .as_ref()
            .unwrap()
            .attachment
            .is_some()
    );
    assert!(screen(&app).starts_with("craft"));

    // 3. Send a message (with an idempotency key).
    send(&mut app, typed("please fix the parser"));
    app.handle(key(KeyCode::Enter));
    until(&mut app, "the turn to start", |s| {
        s.view()
            .is_some_and(|v| v.active_turn().is_some() && v.items.len() == 1)
            && s.ui.conversation.sending.is_none()
    })
    .await;
    let start = &server.requests("turn.start")[0];
    assert_eq!(start["meta"]["idempotency_key"], "one-1");
    assert_eq!(start["params"]["input"]["text"], "please fix the parser");
    assert!(screen(&app).contains("please fix the parser"));

    // 4. Streaming assistant text.
    let message = server.begin_assistant(&session);
    server.delta(&session, &message, "Looking at ");
    server.delta(&session, &message, "the tokenizer…");
    until(&mut app, "the streamed text", |s| {
        s.view()
            .unwrap()
            .items
            .iter()
            .any(|i| i.text() == Some("Looking at the tokenizer…"))
    })
    .await;
    let text = screen(&app);
    assert!(
        text.contains("responding") && text.contains("Looking at the tokenizer…"),
        "{text}"
    );

    // Input typed while the agent works is queued, not sent.
    send(&mut app, typed("also add a test"));
    app.handle(key(KeyCode::Enter));
    assert_eq!(app.state().ui.conversation.queue.len(), 1);
    assert_eq!(server.requests("turn.start").len(), 1);

    // 5. Tool activity.
    let tool = server.tool_call(&session, "shell", json!({"command": "cargo test"}));
    until(&mut app, "the tool call", |s| {
        s.view().unwrap().activities().iter().any(|a| {
            matches!(&a.kind, ActivityKind::ToolCall { tool } if tool == "shell")
                && a.state == ActivityState::Running
        })
    })
    .await;
    assert_eq!(
        app.state().view().unwrap().active_activities().len(),
        2,
        "concurrent activities"
    );

    // Approval: the dialog opens, the decision goes through the server.
    server.request_approval(&session, "Run cargo test", None);
    until(&mut app, "the approval dialog", |s| {
        matches!(s.ui.overlays.dialog, Some(Dialog::Approval(_)))
            && s.view().unwrap().session.status.as_str() == "waiting_for_approval"
    })
    .await;
    assert!(screen(&app).contains("Run cargo test"));
    app.handle(char_key('a'));
    until(&mut app, "the approval to be resolved", |s| {
        s.pending_approvals().is_empty() && s.ui.overlays.dialog.is_none()
    })
    .await;
    assert_eq!(server.requests("permission.approve").len(), 1);

    // 6. Completion; the queued input is then sent automatically.
    server.complete_item(&session, &tool, None);
    server.complete_item(&session, &message, Some(json!({"text": "All done."})));
    server.complete_turn(&session);
    until(&mut app, "the queued input to be sent", |s| {
        s.ui.conversation.queue.is_empty() && s.view().unwrap().turns.len() == 2
    })
    .await;
    let requests = server.requests("turn.start");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1]["params"]["input"]["text"], "also add a test");
    assert_eq!(requests[1]["meta"]["idempotency_key"], "one-2");
    let view = app.state().view().unwrap();
    assert!(view.items.iter().any(|i| i.text() == Some("All done.")));
    assert!(notices(&app).iter().any(|n| n == "Turn completed"));

    // 7-8. Navigate away and back: draft, scroll and projection are intact.
    let head = server.head(&session);
    until(&mut app, "the view to catch up", |s| {
        s.view().unwrap().last_sequence == head
    })
    .await;
    send(&mut app, typed("next idea"));
    app.handle(key(KeyCode::PageUp));
    let scroll = app.state().ui.conversation.scroll;
    let before = app.state().view().unwrap().projection();
    // With a draft, Ctrl+S would stash it: open the browser directly.
    app.dispatch(TuiAction::navigate(routes::SESSIONS));
    assert_eq!(
        app.state().ui.navigation.current().as_str(),
        routes::SESSIONS
    );
    until(&mut app, "the refreshed list", |s| {
        s.app
            .sessions
            .iter()
            .any(|x| x.status.as_str() == "running")
    })
    .await;
    assert!(
        screen(&app).contains("Fix parser  [running] foreground / open here"),
        "{}",
        screen(&app)
    );
    app.handle(key(KeyCode::F(1)));
    assert!(screen(&app).contains("Keys: global"));
    app.handle(key(KeyCode::Esc));
    app.handle(key(KeyCode::Esc));
    assert_eq!(
        app.state().ui.navigation.current().as_str(),
        routes::CONVERSATION
    );
    assert_eq!(app.state().ui.conversation.composer.text(), "next idea");
    assert_eq!(app.state().ui.conversation.scroll, scroll);
    assert_eq!(app.state().view().unwrap().projection(), before);

    // Leaving closes the subscription and the client; the session lives on.
    let report = app.shutdown(Duration::from_secs(3)).await;
    assert_eq!(
        (
            report.aborted_tasks,
            report.live_tasks,
            report.client_live_tasks
        ),
        (0, 0, 0)
    );
    assert!(server.eventually(|s| s.subscribers(&session) == 0).await);
    assert_eq!(server.requests("client.bye").len(), 1);
    for mutating in [
        "session.cancel",
        "session.terminate",
        "session.interrupt",
        "session.detach",
        "session.archive",
    ] {
        assert!(
            server.requests(mutating).is_empty(),
            "quitting must not call {mutating}"
        );
    }
}

/// AC-003: two TUIs attached to one session converge, and a decision made in
/// one is reflected in the other.
#[tokio::test]
async fn two_tuis_converge_and_share_approvals() {
    let server = FakeServer::full();
    let session = server.add_session("Shared", "created");
    let mut one = server.app("one").await;
    let mut two = server.app("two").await;
    open(&mut one, &session).await;
    open(&mut two, &session).await;
    assert_eq!(server.subscribers(&session), 2);

    send(&mut one, typed("go"));
    one.handle(key(KeyCode::Enter));
    let message = {
        until(&mut one, "the turn", |s| {
            s.view().unwrap().active_turn().is_some()
        })
        .await;
        server.begin_assistant(&session)
    };
    server.delta(&session, &message, "Thinking");
    server.raw_item(&session, "hologram", json!({"shape": "cube"}));
    server.emit(&session, "future.event", json!({"x": 1}));
    server.request_approval(
        &session,
        "Delete build/",
        Some(json!({"offered_scopes": ["session"]})),
    );
    let head = server.head(&session);
    for app in [&mut one, &mut two] {
        until(app, "both to catch up", |s| {
            s.view().unwrap().last_sequence == head
        })
        .await;
        assert!(matches!(
            app.state().ui.overlays.dialog,
            Some(Dialog::Approval(_))
        ));
        assert!(screen(app).contains("Approve for this session"));
    }
    assert_eq!(
        one.state().view().unwrap().projection(),
        two.state().view().unwrap().projection()
    );
    assert_eq!(
        two.state().view().unwrap().unknown_events,
        1,
        "unknown events are tolerated"
    );

    // TUI one approves for the session; TUI two sees the dialog close.
    one.handle(char_key('s'));
    let head = |server: &FakeServer| server.head(&session);
    until(&mut one, "one to see the decision", |s| {
        s.pending_approvals().is_empty()
    })
    .await;
    let target = head(&server);
    for app in [&mut one, &mut two] {
        until(app, "both to converge again", |s| {
            s.view().unwrap().last_sequence == target && s.ui.overlays.dialog.is_none()
        })
        .await;
    }
    assert_eq!(
        server.requests("permission.approve")[0]["params"]["scope"],
        "session"
    );
    assert!(
        notices(&two)
            .iter()
            .any(|n| n.starts_with("Approval approved"))
    );
    assert_eq!(
        one.state().view().unwrap().projection(),
        two.state().view().unwrap().projection()
    );
    assert_eq!(
        two.state().view().unwrap().session.status.as_str(),
        "running"
    );

    // One TUI quitting does not disturb the other or the session.
    one.shutdown(Duration::from_secs(3)).await;
    server.delta(&session, &message, " harder");
    until(&mut two, "two to keep receiving", |s| {
        s.view()
            .unwrap()
            .items
            .iter()
            .any(|i| i.text() == Some("Thinking harder"))
    })
    .await;
    two.shutdown(Duration::from_secs(3)).await;
}

/// A dropped connection is resumed from the last sequence: nothing is lost
/// and nothing is applied twice.
#[tokio::test]
async fn reconnect_resumes_without_gaps_or_duplicates() {
    let server = FakeServer::full();
    let session = server.add_session("Long running", "running");
    let mut app = server.app("one").await;
    open(&mut app, &session).await;
    let message = server.begin_assistant(&session);
    server.delta(&session, &message, "one ");
    until(&mut app, "the first delta", |s| {
        s.view().unwrap().last_sequence == 2
    })
    .await;

    server.drop_connections();
    // Produced while the client is away.
    server.delta(&session, &message, "two ");
    server.delta(&session, &message, "three");
    server.tool_result(&session, "ok");
    let head = server.head(&session);
    until(&mut app, "the stream to resume", |s| {
        s.view().unwrap().last_sequence == head && live(s)
    })
    .await;
    let state = app.state();
    let view = state.view().unwrap();
    assert_eq!(view.items[0].text(), Some("one two three"));
    assert_eq!(view.items.len(), 2);
    assert!(state.client.subscription.as_ref().unwrap().reconnects >= 1);
    assert_eq!(state.client.subscription.as_ref().unwrap().resyncs, 0);
    assert!(server.connections() >= 2);
    assert_eq!(
        view.projection(),
        craft_tui::state::SessionView::from_snapshot(
            serde_json::from_value(server_snapshot(&server, &session).await).unwrap()
        )
        .projection()
    );
    app.shutdown(Duration::from_secs(3)).await;
}

async fn server_snapshot(server: &FakeServer, session: &str) -> serde_json::Value {
    use craft_protocol::methods::EventSnapshotParams;
    let client = server.client().await;
    let result = client
        .events()
        .snapshot(EventSnapshotParams {
            session_id: session.parse().unwrap(),
            max_turns: None,
            max_items: None,
        })
        .await
        .unwrap();
    client.close().await;
    serde_json::to_value(result.snapshot).unwrap()
}

/// When the missed history was compacted the SDK resyncs from a snapshot and
/// the view model is rebuilt; presentation state survives.
#[tokio::test]
async fn resync_rebuilds_the_view_from_a_snapshot() {
    let server = FakeServer::full();
    let session = server.add_session("Compacted", "running");
    let mut app = server.app("one").await;
    open(&mut app, &session).await;
    server.raw_item(&session, "user_message", json!({"text": "before"}));
    until(&mut app, "the first item", |s| {
        s.view().unwrap().items.len() == 1
    })
    .await;
    send(&mut app, typed("my draft"));

    server.drop_connections();
    for n in 0..5 {
        server.raw_item(
            &session,
            "user_message",
            json!({"text": format!("missed {n}")}),
        );
    }
    server.compact(&session);
    let head = server.head(&session);
    until(&mut app, "the resync", |s| {
        s.client
            .subscription
            .as_ref()
            .is_some_and(|sub| sub.resyncs == 1)
            && s.view().unwrap().last_sequence == head
            && live(s)
    })
    .await;
    let view = app.state().view().unwrap();
    assert_eq!(view.items.len(), 6);
    assert_eq!(view.items[5].text(), Some("missed 4"));
    assert_eq!(app.state().ui.conversation.composer.text(), "my draft");
    assert!(
        notices(&app)
            .iter()
            .any(|n| n.contains("reloaded from a snapshot"))
    );

    // Live delivery continues after the snapshot.
    server.raw_item(&session, "user_message", json!({"text": "after"}));
    until(&mut app, "live events after the resync", |s| {
        s.view().unwrap().items.len() == 7
    })
    .await;
    app.shutdown(Duration::from_secs(3)).await;
}

/// A server that negotiates nothing: the TUI degrades instead of assuming.
#[tokio::test]
async fn missing_capabilities_degrade_gracefully() {
    let server = FakeServer::start(Vec::new());
    let session = server.add_session("Read only", "running");
    let mut app = server.app("one").await;
    app.start();
    until(&mut app, "the session list", |s| s.app.sessions_loaded).await;
    command(&mut app, "/new nope");
    assert!(
        notices(&app)
            .last()
            .unwrap()
            .contains("not available on this server")
    );
    assert!(server.requests("session.create").is_empty());

    app.dispatch(TuiAction::open_session(
        routes::CONVERSATION,
        session.parse().unwrap(),
    ));
    until(&mut app, "the snapshot-only view", |s| s.view().is_some()).await;
    assert_eq!(app.state().client.link(), Some(&StreamLink::Unavailable));
    assert!(screen(&app).contains("live updates are not available on this server"));
    assert!(
        server.requests("session.subscribe").is_empty(),
        "no call the negotiation forbids"
    );
    assert!(server.requests("session.attach").is_empty());
    command(&mut app, "/history");
    assert!(notices(&app).last().unwrap().contains("transcript.read"));
    assert!(server.requests("transcript.get").is_empty());
    app.shutdown(Duration::from_secs(3)).await;
}

/// Methods the server does not implement, failures and cancellation.
#[tokio::test]
async fn failures_unsupported_methods_and_cancellation() {
    let server = FakeServer::full();
    let session = server.add_session("Faulty", "created");
    let mut app = server.app("one").await;
    open(&mut app, &session).await;

    // The fake has no `session.fork`: answered with "method not found".
    command(&mut app, "/fork");
    until(&mut app, "the fork failure", |s| {
        s.client.pending.is_empty()
    })
    .await;
    assert_eq!(
        notices(&app).last().unwrap(),
        "fork: not available on this server"
    );

    // A rejected message comes back to the composer; a retry works.
    server.fail("turn.start", ErrorKind::Validation, "input too long");
    send(&mut app, typed("hello"));
    app.handle(key(KeyCode::Enter));
    until(&mut app, "the rejection", |s| {
        s.ui.conversation.sending.is_none()
    })
    .await;
    assert_eq!(app.state().ui.conversation.composer.text(), "hello");
    assert!(notices(&app).last().unwrap().contains("input too long"));
    server.clear_failure("turn.start");
    app.handle(key(KeyCode::Enter));
    until(&mut app, "the retry", |s| {
        s.view().unwrap().active_turn().is_some()
    })
    .await;

    // A request the server never answers can be cancelled; the SDK tells
    // the server, and nothing leaks.
    let other = server.add_session("Slow", "created");
    server.hold("event.snapshot");
    app.dispatch(TuiAction::open_session(
        routes::CONVERSATION,
        other.parse().unwrap(),
    ));
    assert!(
        server
            .eventually(|s| s.requests("event.snapshot").len() == 2)
            .await,
        "the second snapshot request reached the server"
    );
    assert!(screen(&app).contains("loading session"));
    command(&mut app, "/stop");
    assert!(
        app.state()
            .client
            .pending
            .iter()
            .all(|p| p.request.is_background())
    );
    assert!(
        server
            .eventually(|s| !s.requests("$/cancelRequest").is_empty())
            .await
    );
    assert!(app.state().view().is_none());
    let report = app.shutdown(Duration::from_secs(3)).await;
    assert_eq!((report.aborted_tasks, report.live_tasks), (0, 0));
}

/// The central event loop itself: scripted keys in, frames out on a
/// `TestBackend`, and three ways to end it.
#[tokio::test]
async fn event_loop_runs_headless_and_stops_on_quit_signal_or_closed_input() {
    let server = FakeServer::full();
    let session = server.add_session("Loop", "created");

    // Quit key.
    let mut app = App::new(
        server.client().await,
        craft_tui::TuiOptions::default()
            .with_instance("loop")
            .with_open_session(session.clone())
            .with_capabilities(craft_tui::TerminalCapabilities::BASIC),
    );
    let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
    let (input, rx) = mpsc::channel(64);
    let feeder = {
        let server_session = session.clone();
        let state_probe = server.eventually(move |s| s.subscribers(&server_session) == 1);
        async move {
            assert!(
                state_probe.await,
                "the loop opened and subscribed to the session"
            );
            for event in typed("hello") {
                input.send(event).await.unwrap();
            }
            input
                .send(TuiEvent::Terminal(TerminalEvent::Resize(60, 20)))
                .await
                .unwrap();
            // Let the loop draw what was typed before asking it to quit.
            tokio::time::sleep(Duration::from_millis(150)).await;
            // On a starved machine the sleep may end before the loop was
            // polled again; yielding hands it the turn it needs to paint
            // (frames are capped, so the quit key must not share a batch
            // with the keys typed above).
            for _ in 0..4 {
                tokio::task::yield_now().await;
            }
            input.send(ctrl(KeyCode::Char('q'))).await.unwrap();
            input
        }
    };
    let (result, _input) = tokio::join!(app.run(&mut terminal, rx, std::future::pending()), feeder);
    result.unwrap();
    assert!(app.state().should_quit);
    assert_eq!(app.state().ui.conversation.composer.text(), "hello");
    assert!(app.frames() >= 2);
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("> hell"), "{text}");
    assert!(text.is_ascii(), "BASIC capabilities render ASCII only");
    let report = app.shutdown(Duration::from_secs(3)).await;
    assert_eq!(
        (
            report.aborted_tasks,
            report.live_tasks,
            report.client_live_tasks
        ),
        (0, 0, 0)
    );

    // Shutdown future (what a signal resolves).
    let mut app = server.app("signal").await;
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let (_input, rx) = mpsc::channel(8);
    let signal = tokio::time::sleep(Duration::from_millis(50));
    tokio::time::timeout(WAIT, app.run(&mut terminal, rx, signal))
        .await
        .unwrap()
        .unwrap();
    assert!(app.state().should_quit);
    app.shutdown(Duration::from_secs(3)).await;

    // Closed input (the terminal went away).
    let mut app = server.app("closed").await;
    let (input, rx) = mpsc::channel::<TuiEvent>(8);
    drop(input);
    tokio::time::timeout(WAIT, app.run(&mut terminal, rx, std::future::pending()))
        .await
        .unwrap()
        .unwrap();
    let report = app.shutdown(Duration::from_secs(3)).await;
    assert_eq!(report.live_tasks, 0);
    assert_eq!(server.subscribers(&session), 0);
}

/// Shutdown is bounded even when the server stops answering.
#[tokio::test]
async fn shutdown_respects_its_deadline() {
    let server = FakeServer::full();
    let session = server.add_session("Stuck", "created");
    let mut app = server.app("one").await;
    open(&mut app, &session).await;
    server.hold("session.unsubscribe");
    server.hold("client.bye");
    server.hold("session.list");
    app.dispatch(TuiAction::Client(craft_tui::actions::ClientAction::Refresh));
    assert!(app.live_tasks() >= 2);
    let started = std::time::Instant::now();
    let report = app.shutdown(Duration::from_millis(600)).await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(report.live_tasks, 0, "{report:?}");
}
