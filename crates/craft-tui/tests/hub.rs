//! The agent hub against the scripted fake server: `craft agents` entry,
//! the `←` round trip, dispatch, approve from the peek, and two TUIs that
//! see each other's decisions.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use craft_tui::actions::{ClientAction, TuiAction};
use craft_tui::navigation::routes;
use craft_tui::state::AppState;
use craft_tui::state::hub::{self, HubGroup, HubKey};
use craft_tui::testing::{char_key, key, render_to_string, typed};
use craft_tui::{App, Entry, TuiOptions};
use crossterm::event::KeyCode;
use support::FakeServer;

const WAIT: Duration = Duration::from_secs(5);

async fn until(app: &mut App, what: &str, done: impl FnMut(&AppState) -> bool) {
    assert!(
        app.pump_until(WAIT, done).await,
        "timed out waiting for: {what}"
    );
}

async fn hub_app(server: &FakeServer, instance: &str) -> App {
    let options = TuiOptions::default()
        .with_instance(instance)
        .with_entry(Entry::Agents)
        .with_capabilities(craft_tui::TerminalCapabilities::MODERN);
    let mut app = App::new(server.client().await, options);
    app.start();
    until(&mut app, "the session list", |s| s.app.sessions_loaded).await;
    app
}

fn group_of(state: &AppState, session: &str) -> Option<HubGroup> {
    hub::rows(state)
        .iter()
        .find(|row| row.session.id.as_str() == session)
        .map(|row| row.group)
}

fn s_id(session: &str) -> serde_json::Value {
    serde_json::Value::String(session.to_owned())
}

fn screen(app: &App) -> String {
    render_to_string(app.state(), app.registries(), 100, 30)
}

#[tokio::test]
async fn craft_agents_opens_the_hub_without_a_conversation() {
    let server = FakeServer::full();
    let first = server.add_session("Fix flaky checkout test", "running");
    server.add_session("Release notes", "completed");
    let app = hub_app(&server, "agents").await;
    assert_eq!(app.state().ui.navigation.current().as_str(), routes::AGENTS);
    assert!(app.state().view().is_none());
    assert!(server.requests("session.attach").is_empty());
    assert!(server.requests("session.subscribe").is_empty());
    assert_eq!(group_of(app.state(), &first), Some(HubGroup::Running));
    let text = screen(&app);
    assert!(text.contains("Fix flaky checkout test"), "{text}");
    assert!(text.contains("1 running"), "{text}");
}

#[tokio::test]
async fn left_twice_detaches_and_enter_reattaches_with_the_session_untouched() {
    let server = FakeServer::full();
    let session = server.add_session("Long refactor", "running");
    let options = TuiOptions::default()
        .with_instance("round-trip")
        .with_open_session(session.clone())
        .with_capabilities(craft_tui::TerminalCapabilities::MODERN);
    let mut app = App::new(server.client().await, options);
    app.start();
    until(&mut app, "the session to be open", |s| {
        s.client.subscription.is_some() && s.view().is_some()
    })
    .await;
    assert!(server.eventually(|s| s.subscribers(&session) == 1).await);
    app.handle(key(KeyCode::Left));
    app.handle(key(KeyCode::Left));
    assert_eq!(app.state().ui.navigation.current().as_str(), routes::AGENTS);
    assert!(
        server
            .eventually(|s| !s.requests("session.detach").is_empty()
                && s.subscribers(&session) == 0)
            .await,
        "detached and unsubscribed"
    );
    assert!(server.requests("session.interrupt").is_empty());
    assert!(server.requests("session.cancel").is_empty());
    until(&mut app, "the hub rows", |s| {
        hub::rows(s)
            .iter()
            .any(|r| r.session.id.as_str() == session)
    })
    .await;
    assert!(screen(&app).contains("still running"));
    app.handle(key(KeyCode::Enter));
    until(&mut app, "the session to be open again", |s| {
        s.view().is_some()
    })
    .await;
    assert_eq!(
        app.state().ui.navigation.current().as_str(),
        routes::CONVERSATION
    );
    assert_eq!(server.requests("session.attach").len(), 2);
}

#[tokio::test]
async fn dispatch_starts_a_background_session_and_its_row_appears() {
    let server = FakeServer::full();
    let mut app = hub_app(&server, "dispatch").await;
    for event in typed("Add retries to the uploader") {
        app.handle(event);
    }
    app.handle(key(KeyCode::Enter));
    // The first turn follows the answer to session.create.
    until(&mut app, "the dispatched row", |s| {
        s.app
            .sessions
            .iter()
            .any(|x| x.title == "Add retries to the uploader")
    })
    .await;
    assert!(
        server
            .eventually(|s| !s.requests("turn.start").is_empty())
            .await,
        "session.create then turn.start"
    );
    let create = &server.requests("session.create")[0];
    assert_eq!(create["params"]["execution_mode"], "background");
    assert_eq!(create["params"]["title"], "Add retries to the uploader");
    let turn = &server.requests("turn.start")[0];
    assert_eq!(
        turn["params"]["input"]["text"],
        "Add retries to the uploader"
    );
    assert!(turn["meta"]["idempotency_key"].is_string());
    until(&mut app, "the row to be running", |s| {
        hub::rows(s).iter().any(|r| {
            r.session.title == "Add retries to the uploader" && r.group == HubGroup::Running
        })
    })
    .await;
    assert_eq!(app.state().ui.navigation.current().as_str(), routes::AGENTS);
    assert!(app.state().ui.hub.input.is_empty());
}

/// Polls until the waiting row shows its approval and nothing is in flight.
async fn waiting_row(app: &mut App, session: &str) {
    app.dispatch(TuiAction::Client(ClientAction::HubPoll));
    until(app, "the approval of the waiting row", |s| {
        s.client.pending.is_empty()
            && hub::rows(s)
                .iter()
                .any(|r| r.session.id.as_str() == session && !r.approvals.is_empty())
    })
    .await;
}

#[tokio::test]
async fn an_approval_is_decided_from_the_peek_with_the_two_step_rule() {
    let server = FakeServer::full();
    let session = server.add_session("Migrate billing schema", "running");
    server.request_approval(&session, "run psql -f migrate.sql", None);
    let mut app = hub_app(&server, "peek").await;
    waiting_row(&mut app, &session).await;
    assert_eq!(group_of(app.state(), &session), Some(HubGroup::NeedsYou));
    assert!(
        server
            .eventually(|s| s
                .requests("permission.list")
                .iter()
                .any(|r| r["params"]["session_id"] == s_id(&session)))
            .await,
        "approvals are listed per session"
    );
    app.dispatch(TuiAction::Client(ClientAction::PeekSession(
        session.parse().unwrap(),
    )));
    app.handle(char_key(' '));
    app.handle(char_key(' '));
    assert!(
        app.state().ui.overlays.dialog.is_some(),
        "the prompt is open"
    );
    // High risk: the digit focuses, Enter confirms.
    app.handle(char_key('1'));
    assert!(server.requests("permission.approve").is_empty());
    app.handle(key(KeyCode::Enter));
    until(&mut app, "the row to leave needs you", |s| {
        s.ui.overlays.dialog.is_none()
    })
    .await;
    assert!(
        server
            .eventually(|s| s.requests("permission.approve").len() == 1)
            .await
    );
    until(&mut app, "the refreshed row", |s| {
        group_of(s, &session) == Some(HubGroup::Running)
    })
    .await;
}

#[tokio::test]
async fn a_decision_in_one_tui_updates_the_hub_of_the_other() {
    let server = FakeServer::full();
    let session = server.add_session("Migrate billing schema", "running");
    server.request_approval(&session, "run psql -f migrate.sql", None);
    let mut one = hub_app(&server, "one").await;
    let mut two = hub_app(&server, "two").await;
    waiting_row(&mut one, &session).await;
    waiting_row(&mut two, &session).await;
    // TUI one rejects (low friction: `r` in the prompt).
    one.dispatch(TuiAction::Client(ClientAction::PeekSession(
        session.parse().unwrap(),
    )));
    one.handle(char_key(' '));
    one.handle(char_key(' '));
    one.handle(char_key('r'));
    assert!(
        server
            .eventually(|s| s.requests("permission.reject").len() == 1)
            .await
    );
    // TUI two learns it on its next poll.
    assert_eq!(group_of(two.state(), &session), Some(HubGroup::NeedsYou));
    two.dispatch(TuiAction::Client(ClientAction::HubPoll));
    until(&mut two, "the other TUI's row to leave needs you", |s| {
        group_of(s, &session) == Some(HubGroup::Running)
    })
    .await;
    assert!(two.state().app.approvals.is_empty());
}

#[tokio::test]
async fn rename_goes_through_session_update() {
    let server = FakeServer::full();
    let session = server.add_session("Untitled", "completed");
    let mut app = hub_app(&server, "rename").await;
    app.dispatch(TuiAction::Client(ClientAction::PeekSession(
        session.parse().unwrap(),
    )));
    app.handle(key(KeyCode::Esc));
    assert_eq!(
        app.state().ui.hub.selected,
        Some(HubKey::Row(session.parse().unwrap()))
    );
    app.handle(craft_tui::testing::alt(KeyCode::Char('r')));
    for _ in 0.."Untitled".len() {
        app.handle(key(KeyCode::Backspace));
    }
    for event in typed("Billing migration") {
        app.handle(event);
    }
    app.handle(key(KeyCode::Enter));
    until(&mut app, "the new title", |s| {
        s.app
            .sessions
            .iter()
            .any(|x| x.title == "Billing migration")
    })
    .await;
    assert_eq!(server.requests("session.update").len(), 1);
}
