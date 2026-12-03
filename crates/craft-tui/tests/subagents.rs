//! Child agents end to end against the in-memory fake server: the agent
//! panel fed by `agent.list`, viewing a child from the panel, messaging it
//! (queued while it works, resumed once it finished, refused once stopped)
//! and stopping it with `agent.cancel`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use craft_tui::App;
use craft_tui::actions::{ClientAction, SubagentRead, TuiAction};
use craft_tui::navigation::routes;
use craft_tui::state::{AppState, StreamLink};
use craft_tui::testing::{char_key, key, render_to_string, typed};
use crossterm::event::KeyCode;
use serde_json::json;
use support::FakeServer;

const WAIT: Duration = Duration::from_secs(5);

async fn until(app: &mut App, what: &str, done: impl FnMut(&AppState) -> bool) {
    assert!(
        app.pump_until(WAIT, done).await,
        "timed out waiting for: {what}"
    );
}

fn screen(app: &App) -> String {
    render_to_string(app.state(), app.registries(), 100, 30)
}

fn live(state: &AppState) -> bool {
    state.client.link() == Some(&StreamLink::Live)
}

fn open_id(state: &AppState) -> Option<String> {
    state.session_id().map(ToString::to_string)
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

fn type_and_send(app: &mut App, text: &str) {
    for event in typed(text) {
        app.handle(event);
    }
    app.handle(key(KeyCode::Enter));
}

#[tokio::test]
async fn the_panel_lists_children_and_a_child_is_viewed_messaged_and_stopped() {
    let server = FakeServer::full();
    let parent = server.add_session("Parent", "running");
    let child = server.add_child(&parent, "Research the parser");
    server.set_delegation(
        &child,
        json!({"activity": {"agent_type": "explore", "description": "Research the parser",
                             "total_tokens": 7600, "started_at": "2026-12-01T10:00:00Z"}}),
    );
    let mut app = server.app("one").await;
    app.start();
    app.dispatch(TuiAction::open_session(
        routes::CONVERSATION,
        parent.parse().unwrap(),
    ));
    until(&mut app, "the parent and its agents", |s| {
        live(s) && s.app.subagents.loaded && !s.app.subagents.nodes.is_empty()
    })
    .await;
    let text = screen(&app);
    assert!(text.contains("● main"), "{text}");
    assert!(
        text.contains("explore") && text.contains("Research the parser"),
        "{text}"
    );
    assert!(text.contains("↓ 7.6k tokens"), "{text}");
    assert!(text.contains("1 background task"), "{text}");

    // Down: the pill, the main row, the child; Enter views the child.
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    until(&mut app, "the child to open", |s| {
        open_id(s).as_deref() == Some(child.as_str()) && live(s)
    })
    .await;
    let text = screen(&app);
    assert!(text.contains("Message @explore"), "{text}");
    assert!(text.contains("main"), "the panel stays: {text}");

    // Working child without a running turn: the message is queued as a
    // turn of the child, never sent to the parent.
    type_and_send(&mut app, "look at the lexer too");
    until(&mut app, "the queued outcome", |s| {
        s.ui.notifications
            .log
            .iter()
            .any(|n| n.text.contains("Message queued for delivery to @explore"))
    })
    .await;
    let starts = server.requests("turn.start");
    assert!(
        starts
            .iter()
            .any(|p| p["params"]["session_id"] == json!(child)),
        "{starts:?}"
    );
    assert!(
        !starts
            .iter()
            .any(|p| p["params"]["session_id"] == json!(parent))
    );

    // Finished child: a follow-up delegation resumes it.
    server.set_delegation(
        &child,
        json!({"status": "completed", "completed_at": "2026-12-01T10:05:00Z"}),
    );
    app.dispatch(TuiAction::Client(ClientAction::Subagents(
        SubagentRead::List,
    )));
    until(&mut app, "the finished status", |s| {
        s.app
            .subagents
            .nodes
            .iter()
            .any(|n| n.delegation.status.as_str() == "completed")
    })
    .await;
    type_and_send(&mut app, "now fix it");
    until(&mut app, "the resumed outcome", |s| {
        s.ui.notifications
            .log
            .iter()
            .any(|n| n.text == "Resuming agent @explore")
    })
    .await;
    let delegates = server.requests("agent.delegate");
    assert_eq!(delegates.len(), 1, "{delegates:?}");
    assert_eq!(delegates[0]["params"]["child_session_id"], json!(child));
    assert_eq!(delegates[0]["params"]["parent_session_id"], json!(parent));
    assert_eq!(delegates[0]["params"]["resume_parent"], json!(true));

    // Stop it from the panel (x, then y), then a message is refused.
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Down));
    assert_eq!(
        app.state().ui.subagents.focus,
        craft_tui::state::subagents::PanelFocus::Row(1),
        "{}\n{:?}\n{:?}\n{:?}",
        screen(&app),
        notices(&app),
        app.state().app.subagents.session,
        app.state()
            .app
            .subagents
            .nodes
            .iter()
            .map(|n| (
                n.delegation.id.to_string(),
                n.delegation.parent_session_id.to_string(),
                n.delegation.status.as_str().to_owned(),
                n.delegation.completed_at
            ))
            .collect::<Vec<_>>()
    );
    app.handle(char_key('x'));
    assert!(
        matches!(
            app.state().ui.overlays.dialog,
            Some(craft_tui::state::Dialog::Confirm { .. })
        ),
        "{:?}",
        notices(&app)
    );
    app.handle(char_key('y'));
    until(&mut app, "the stop", |s| {
        s.ui.notifications
            .log
            .iter()
            .any(|n| n.text.starts_with("Stopped \""))
    })
    .await;
    assert_eq!(server.requests("agent.cancel").len(), 1);
    type_and_send(&mut app, "are you there");
    assert!(
        notices(&app).iter().any(|n| n.contains("was stopped")),
        "{:?}",
        notices(&app)
    );
    assert_eq!(app.state().ui.conversation.composer.text(), "are you there");
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn agents_falls_back_to_the_builtin_types_on_an_older_server() {
    let server = FakeServer::full();
    let mut app = server.app("one").await;
    app.start();
    for event in typed("/agents") {
        app.handle(event);
    }
    app.handle(key(KeyCode::Enter));
    assert_eq!(
        app.state().ui.navigation.current().as_str(),
        routes::AGENT_TYPES
    );
    until(&mut app, "agent.definitions.list refused", |s| {
        s.app.subagents.definitions_error.is_some()
    })
    .await;
    let text = screen(&app);
    for name in [
        "general-purpose",
        "explore",
        "plan",
        "agent.definitions.list",
    ] {
        assert!(text.contains(name), "{name}: {text}");
    }
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn agents_lists_the_definitions_the_daemon_resolved() {
    let server = FakeServer::full();
    server.set_agent_definitions(json!({
        "agents": [
            {"name": "explore", "description": "read-only search", "source": "builtin",
             "trusted": true},
            {"name": "general-purpose", "description": "all tools", "source": "builtin",
             "trusted": true},
            {"name": "plan", "description": "read-only planning", "source": "builtin",
             "trusted": true},
            {"name": "reviewer", "description": "reviews diffs", "source": "user",
             "path": "/home/u/.claude/agents/reviewer.md", "trusted": true},
        ],
        "workspace_trusted": false
    }));
    let mut app = server.app("one").await;
    app.start();
    for event in typed("/agents") {
        app.handle(event);
    }
    app.handle(key(KeyCode::Enter));
    until(&mut app, "agent.definitions.list answered", |s| {
        s.app.subagents.definitions.is_some()
    })
    .await;
    let text = screen(&app);
    for name in [
        "Built-in",
        "Custom",
        "reviewer",
        "reviews diffs (user)",
        "explore",
    ] {
        assert!(text.contains(name), "{name}: {text}");
    }
    assert!(!text.contains("agent.definitions.list"), "{text}");
    app.shutdown(Duration::from_secs(3)).await;
}
