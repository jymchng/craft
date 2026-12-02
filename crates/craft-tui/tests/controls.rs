//! The session controls end to end against the in-memory fake server, with
//! the real client runner: `/model`, `/compact`, the context indicator,
//! `/usage`, `/diff` (git and non-git), `@` workspace completion and the
//! capability gating on the server's method list.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use chrono::Utc;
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
async fn model_switch_round_trip() {
    let server = FakeServer::full();
    server.add_model("anthropic", "craft-large", 200_000, &["tools"]);
    server.add_model(
        "anthropic",
        "craft-think",
        1_000_000,
        &["tools", "reasoning"],
    );
    let session = server.add_session("Models", "created");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    command(&mut app, "/model");
    screen_shows(&mut app, "anthropic/craft-think").await;
    send(
        &mut app,
        [key(KeyCode::Down), key(KeyCode::Right), key(KeyCode::Enter)],
    );
    until(&mut app, "the model change", |s| {
        s.view()
            .is_some_and(|v| v.session.configuration.model.as_deref() == Some("craft-think"))
    })
    .await;
    let sent = server.requests("session.set_model");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["params"]["model"], "craft-think");
    assert_eq!(sent[0]["params"]["reasoning_effort"], "low");
    assert!(last_notice(&app).contains("applies from the next turn"));
    // By name, unknown: the structured error is shown.
    command(&mut app, "/model nope");
    until(&mut app, "the refusal", |s| {
        s.ui.notifications
            .log
            .iter()
            .any(|n| n.text.starts_with("Model not changed: unknown model"))
    })
    .await;
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn compaction_round_trip_and_busy_refusal() {
    let server = FakeServer::full();
    let session = server.add_session("Long", "created");
    server.set_context(
        json!({"context_window": 100_000, "last_input_tokens": 91_000,
        "compaction_threshold": 0.8}),
    );
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    screen_shows(&mut app, "9% context left").await;
    command(&mut app, "/compact keep the API decisions");
    screen_shows(&mut app, "Compaction requested: keep the API decisions").await;
    let sent = server.requests("session.compact");
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0]["meta"]["idempotency_key"]
            .as_str()
            .is_some_and(|k| k.starts_with("one-")),
        "{}",
        sent[0]
    );
    // A second request while the compaction turn is queued: refused.
    command(&mut app, "/compact");
    until(&mut app, "the busy refusal", |s| {
        s.ui.notifications
            .log
            .iter()
            .any(|n| n.text.starts_with("Cannot compact now"))
    })
    .await;
    server.set_context(json!({"last_input_tokens": 3_100}));
    server.finish_compaction(&session, 45_200, 3_100);
    screen_shows(&mut app, "Conversation compacted · 45.2k → 3.1k tokens").await;
    // The indicator follows the refreshed accounting.
    until(&mut app, "the indicator to clear", |s| {
        craft_tui::layouts::status::context_left(s).is_none()
    })
    .await;
    assert!(!screen(&app).contains("<!--"));
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn usage_diff_and_files() {
    let server = FakeServer::full();
    let session = server.add_session("Work", "created");
    server.set_usage(json!({
        "tokens": {"input_tokens": 1200, "output_tokens": 300}, "cost_micros": 4500, "requests": 2
    }));
    server.add_files(&["README.md", "src/lexer.rs", "src/main.rs"]);
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    command(&mut app, "/usage");
    screen_shows(&mut app, "$0.0045").await;
    app.handle(key(KeyCode::Esc));
    // Not a git repository: the daemon's reason.
    command(&mut app, "/diff");
    screen_shows(&mut app, "No diff: the workspace is not a git repository").await;
    app.handle(key(KeyCode::Esc));
    server.set_git(
        json!({"branch": "main", "clean": false,
               "files": [{"path": "src/main.rs", "change": "modified", "unstaged": true}]}),
        json!({"base": "abc", "additions": 1, "deletions": 1, "files": [
            {"path": "src/main.rs", "change": "modified", "additions": 1, "deletions": 1,
             "diff": "@@ -1 +1 @@\n-fn main() {}\n+fn main() { run() }\n"}]}),
    );
    command(&mut app, "/diff");
    screen_shows(&mut app, "M  src/main.rs  +1 -1").await;
    app.handle(key(KeyCode::Enter));
    screen_shows(&mut app, "+ fn main() { run() }").await;
    app.handle(key(KeyCode::Esc));
    app.handle(key(KeyCode::Esc));
    // `@` lists the workspace after the debounce.
    send(&mut app, typed("see @src/ma"));
    app.handle(TuiEvent::Timer(Utc::now() + chrono::Duration::seconds(1)));
    screen_shows(&mut app, "src/main.rs").await;
    let listed = server.requests("workspace.list_files");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["params"]["prefix"], "src/");
    assert_eq!(listed[0]["params"]["include_directories"], true);
    app.handle(key(KeyCode::Tab));
    assert_eq!(
        app.state().ui.conversation.composer.text(),
        "see @src/main.rs "
    );
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn controls_follow_the_servers_method_list() {
    let server = FakeServer::full();
    server.set_methods(&["session.context"]);
    let session = server.add_session("Old server", "created");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    command(&mut app, "/model");
    assert!(
        last_notice(&app).contains("`session.set_model` is not available on this server"),
        "{}",
        last_notice(&app)
    );
    command(&mut app, "/diff");
    assert!(last_notice(&app).contains("`workspace.status` is not available"));
    assert!(server.requests("session.set_model").is_empty());
    assert!(server.requests("workspace.status").is_empty());
    // `@` falls back to the paths seen in the session.
    send(&mut app, typed("@x"));
    assert!(screen(&app).contains("paths seen in this session only"));
    app.shutdown(Duration::from_secs(3)).await;
}
