//! Permission modes, grant scopes, `/permissions`, `/skills` and skill
//! activation end to end against the in-memory fake server, with the real
//! client runner.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use craft_tui::App;
use craft_tui::actions::TuiAction;
use craft_tui::events::TuiEvent;
use craft_tui::navigation::routes;
use craft_tui::state::{AppState, StreamLink};
use craft_tui::testing::{key, render_to_string, typed};
use crossterm::event::KeyCode;
use serde_json::json;
use support::FakeServer;

const WAIT: Duration = Duration::from_secs(5);

async fn until(app: &mut App, what: &str, done: impl FnMut(&AppState) -> bool) {
    assert!(
        app.pump_until(WAIT, done).await,
        "timed out waiting for: {what}\n{}",
        screen(app)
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
    render_to_string(app.state(), app.registries(), 110, 30)
}

fn noticed(state: &AppState, text: &str) -> bool {
    state
        .ui
        .notifications
        .log
        .iter()
        .any(|n| n.text.contains(text))
}

async fn open(app: &mut App, session: &str) {
    app.dispatch(TuiAction::open_session(
        routes::CONVERSATION,
        session.parse().unwrap(),
    ));
    until(app, "the session to be live", |s| {
        s.client.link() == Some(&StreamLink::Live)
    })
    .await;
}

async fn screen_shows(app: &mut App, text: &str) {
    let text = text.to_owned();
    let registries = app.registries().clone();
    until(app, &format!("the screen to show {text:?}"), move |s| {
        render_to_string(s, &registries, 110, 30).contains(&text)
    })
    .await;
}

#[tokio::test]
async fn shift_tab_cycles_modes_through_the_daemon() {
    let server = FakeServer::full();
    let session = server.add_session("Modes", "created");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    until(&mut app, "the rules to load", |s| {
        s.app.permissions.policies.is_some()
    })
    .await;
    app.handle(key(KeyCode::BackTab));
    screen_shows(&mut app, "⏵⏵ accept edits on (shift+tab to cycle)").await;
    until(&mut app, "the server to store the mode", |s| {
        s.view()
            .is_some_and(|v| v.session.permission_mode.map(|m| m.as_str()) == Some("accept_edits"))
    })
    .await;
    app.handle(key(KeyCode::BackTab));
    screen_shows(&mut app, "Plan mode: craft reads and plans").await;
    until(&mut app, "plan mode", |s| {
        s.view()
            .is_some_and(|v| v.session.permission_mode.map(|m| m.as_str()) == Some("plan"))
    })
    .await;
    assert_eq!(server.permission_mode(&session), json!("plan"));
    // Bypass is off: the cycle returns to default.
    app.handle(key(KeyCode::BackTab));
    until(&mut app, "default mode", |s| {
        s.view()
            .is_some_and(|v| v.session.permission_mode.map(|m| m.as_str()) == Some("default"))
    })
    .await;
    let asked: Vec<String> = server
        .requests("session.set_permission_mode")
        .iter()
        .map(|r| r["params"]["permission_mode"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(asked, ["accept_edits", "plan", "default"]);
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn a_refused_mode_is_reported_and_bypass_needs_the_operator() {
    let server = FakeServer::full();
    server.deny_mode("accept_edits");
    let session = server.add_session("Refused", "created");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    app.handle(key(KeyCode::BackTab));
    until(&mut app, "the refusal", |s| {
        noticed(
            s,
            "Cannot switch to accept edits: not allowed for this client",
        )
    })
    .await;
    assert!(!screen(&app).contains("accept edits on"));
    app.dispatch(TuiAction::App(
        craft_tui::actions::AppCommand::SetPermissionMode(
            craft_protocol::dto::PermissionMode::Bypass,
        ),
    ));
    until(&mut app, "the bypass refusal", |s| {
        noticed(s, "the daemon operator has not enabled it")
    })
    .await;
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn a_session_grant_is_created_listed_and_revoked() {
    let server = FakeServer::full();
    let session = server.add_session("Grants", "running");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    server.request_scoped_approval(
        &session,
        "Run cargo test",
        "low",
        &["once", "session"],
        json!({"command": "cargo test"}),
    );
    screen_shows(
        &mut app,
        "Yes, and don't ask again for: cargo test (this session)",
    )
    .await;
    app.handle(key(KeyCode::Char('2')));
    until(&mut app, "the grant notice", |s| {
        noticed(s, "allowed for this session from now on")
    })
    .await;
    let approved = server.requests("permission.approve");
    assert_eq!(approved[0]["params"]["scope"], "session");
    command(&mut app, "/permissions");
    screen_shows(&mut app, "Session grants").await;
    screen_shows(&mut app, "shell execution cargo test").await;
    send(&mut app, [key(KeyCode::Char('d')), key(KeyCode::Char('y'))]);
    until(&mut app, "the revocation", |s| noticed(s, "Grant revoked")).await;
    screen_shows(&mut app, "No rules are in effect").await;
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn a_refused_grant_keeps_the_approval() {
    let server = FakeServer::full();
    server.refuse_grants("risk is above the grant limit");
    let session = server.add_session("Refused grant", "running");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    server.request_scoped_approval(
        &session,
        "Run make deploy",
        "medium",
        &["once", "workspace"],
        json!({"command": "make deploy"}),
    );
    screen_shows(&mut app, "(in this workspace)").await;
    app.handle(key(KeyCode::Char('2')));
    until(&mut app, "the refusal notice", |s| {
        noticed(
            s,
            "Approved once: Run make deploy. Not remembered in this workspace: risk is above",
        )
    })
    .await;
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn skills_are_listed_and_activated_for_a_turn() {
    let server = FakeServer::full();
    server.set_skills(json!({
        "items": [{"name": "shout", "description": "Upper-case a sentence",
                   "scope": "project", "argument_hint": "<sentence>",
                   "allowed_tools": ["Bash(echo:*)"], "integrity": "tracked"}],
        "workspace_trusted": true,
    }));
    let session = server.add_session("Skills", "created");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    command(&mut app, "/skills");
    screen_shows(&mut app, "pre-approved tools: Bash(echo:*)").await;
    app.handle(key(KeyCode::Esc));
    until(&mut app, "the conversation", |s| {
        s.ui.navigation.current().as_str() == routes::CONVERSATION
    })
    .await;
    command(&mut app, "/shout hello there");
    until(&mut app, "the turn", |_| {
        !server.requests("turn.start").is_empty()
    })
    .await;
    let params = &server.requests("turn.start")[0]["params"];
    assert_eq!(params["input"]["text"], "/shout hello there");
    assert_eq!(
        params["skills"],
        json!([{"name": "shout", "arguments": "hello there"}])
    );
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn nothing_is_offered_when_the_server_lists_none_of_the_methods() {
    let server = FakeServer::full();
    server.set_methods(&[]);
    let session = server.add_session("Old server", "created");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    command(&mut app, "/permissions");
    until(&mut app, "the gating notice", |s| {
        noticed(
            s,
            "`permission.list_policies` is not available on this server",
        )
    })
    .await;
    app.handle(key(KeyCode::BackTab));
    until(&mut app, "the mode gating notice", |s| {
        noticed(s, "`session.set_permission_mode` is not available")
    })
    .await;
    assert!(server.requests("session.set_permission_mode").is_empty());
    assert!(server.requests("skill.list").is_empty());
    app.shutdown(Duration::from_secs(3)).await;
}
