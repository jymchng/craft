//! The memory surfaces end to end against the in-memory fake server, with
//! the real client runner: `/memory` (instructions, memories, edit,
//! delete, restore), `/remember` with a near-duplicate, the change feed with
//! its resync, the transcript lines and the capability gating.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use chrono::Utc;
use craft_tui::App;
use craft_tui::actions::{MemoryEdit, TuiAction};
use craft_tui::events::{InputEvent, TuiEvent};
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

fn command(app: &mut App, line: &str) {
    for event in typed(line) {
        app.handle(event);
    }
    app.handle(key(KeyCode::Enter));
}

fn screen(app: &App) -> String {
    render_to_string(app.state(), app.registries(), 120, 36)
}

fn notified(app: &App, text: &str) -> bool {
    app.state()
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
        render_to_string(s, &registries, 120, 36).contains(&text)
    })
    .await;
}

fn instructions() -> serde_json::Value {
    json!({
        "enabled": true, "total_bytes": 4_000, "budget_bytes": 196_608,
        "entries": [
            {"path": "/repo/CLAUDE.md", "relative_path": "CLAUDE.md", "scope": "project",
             "kind": "file", "depth": 0, "trust": "trusted_repository",
             "label": "project instructions, checked into the codebase",
             "bytes": 3_700, "file_bytes": 3_700, "sha256": "b".repeat(64)},
            {"path": "/repo/docs/style.md", "relative_path": "docs/style.md",
             "scope": "project", "kind": "import", "importer": "/repo/CLAUDE.md", "depth": 1,
             "trust": "trusted_repository",
             "label": "project instructions, checked into the codebase",
             "bytes": 300, "file_bytes": 300, "sha256": "c".repeat(64)}
        ],
        "diagnostics": [{"code": "import_not_found", "path": "/repo/missing.md",
                         "message": "the imported file does not exist"}]
    })
}

async fn started(server: &FakeServer) -> (App, String) {
    let session = server.add_session("Memory", "created");
    let mut app = server.app("one").await;
    app.start();
    open(&mut app, &session).await;
    (app, session)
}

#[tokio::test]
async fn memory_lists_instructions_and_edits_deletes_and_restores_memories() {
    let server = FakeServer::full();
    server.set_instructions(instructions());
    server.add_memory(
        "deploy-steps",
        "project",
        "project",
        "Deploys go through make release",
        "Run make release.",
    );
    let (mut app, _) = started(&server).await;
    command(&mut app, "/memory");
    screen_shows(&mut app, "2 files in the model's context").await;
    let shown = screen(&app);
    assert!(shown.contains("└ @docs/style.md"), "{shown}");
    assert!(shown.contains("import_not_found"), "{shown}");
    // Memories: open, edit through the editor result, delete, restore.
    app.handle(key(KeyCode::Tab));
    screen_shows(&mut app, "deploy-steps").await;
    app.handle(key(KeyCode::Enter));
    screen_shows(&mut app, "Run make release.").await;
    let id = server.requests("memory.get")[0]["params"]["memory_id"]
        .as_str()
        .unwrap()
        .to_owned();
    app.handle(TuiEvent::Input(InputEvent::MemoryEdited {
        edit: MemoryEdit {
            memory_id: id.parse().unwrap(),
            name: "deploy-steps".into(),
            revision: 1,
            body: "Run make release.".into(),
        },
        result: Ok("Run make release from main.".into()),
    }));
    until(&mut app, "the update", |s| {
        s.ui.notifications
            .log
            .iter()
            .any(|n| n.text.contains("now revision 2"))
    })
    .await;
    assert_eq!(
        server.memory("deploy-steps").unwrap().1,
        "Run make release from main."
    );
    let update = &server.requests("memory.update")[0]["params"];
    assert_eq!(update["expected_revision"], 1);
    assert!(update["session_id"].as_str().is_some(), "{update}");
    // The session got the metadata-only event: a transcript line.
    app.handle(key(KeyCode::Esc));
    app.handle(key(KeyCode::Esc));
    until(&mut app, "the transcript line", |s| {
        s.view().is_some_and(|v| {
            v.notes
                .iter()
                .any(|n| n.text == "Updated memory: deploy-steps (project)")
        })
    })
    .await;
    assert!(!screen(&app).contains("from main."), "no body in the line");
    // Delete with confirmation.
    command(&mut app, "/memory memories");
    screen_shows(&mut app, "deploy-steps").await;
    app.handle(key(KeyCode::Char('d')));
    app.handle(key(KeyCode::Char('y')));
    until(&mut app, "the delete", |s| {
        s.ui.notifications
            .log
            .iter()
            .any(|n| n.text.starts_with("Deleted memory: deploy-steps"))
    })
    .await;
    assert_eq!(server.memory("deploy-steps").unwrap().2, "deleted");
    // Restore revision 2 from the history of the tombstone.
    app.handle(key(KeyCode::Char('h')));
    screen_shows(&mut app, "(deleted)").await;
    app.handle(key(KeyCode::Enter));
    screen_shows(&mut app, "r3   deleted").await;
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Char('r')));
    app.handle(key(KeyCode::Char('y')));
    until(&mut app, "the restore", |s| {
        s.ui.notifications
            .log
            .iter()
            .any(|n| n.text.contains("to revision 2 (now revision 4)"))
    })
    .await;
    let (revision, body, status) = server.memory("deploy-steps").unwrap();
    assert_eq!(
        (revision, body.as_str(), status.as_str()),
        (4, "Run make release from main.", "active")
    );
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn remember_saves_and_offers_the_duplicate_for_update() {
    let server = FakeServer::full();
    let (mut app, _) = started(&server).await;
    command(&mut app, "/remember Prefer small PRs");
    app.handle(key(KeyCode::Enter));
    until(&mut app, "the save", |s| {
        s.ui.notifications
            .log
            .iter()
            .any(|n| n.text == "Saved memory: prefer-small-prs (project)")
    })
    .await;
    let save = &server.requests("memory.save")[0];
    assert!(save["meta"]["idempotency_key"].as_str().is_some(), "{save}");
    assert_eq!(save["params"]["scope"], "project");
    assert_eq!(save["params"]["type"], "project");
    // Same name again: the daemon names the existing entry.
    command(&mut app, "/remember Prefer small PRs, one behaviour each");
    app.handle(key(KeyCode::Up));
    for event in typed("prefer-small-prs") {
        app.handle(event);
    }
    app.handle(key(KeyCode::Down));
    app.handle(key(KeyCode::Enter));
    screen_shows(&mut app, "Already remembered").await;
    assert_eq!(
        app.state().ui.navigation.current().as_str(),
        routes::REMEMBER
    );
    app.handle(key(KeyCode::Enter));
    until(&mut app, "the update instead", |s| {
        s.ui.notifications
            .log
            .iter()
            .any(|n| n.text.starts_with("Updated memory: prefer-small-prs"))
    })
    .await;
    assert_eq!(
        server.memory("prefer-small-prs").unwrap().1,
        "Prefer small PRs, one behaviour each"
    );
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn the_list_follows_other_writers_and_resyncs_after_pruning() {
    let server = FakeServer::full();
    server.add_memory("first", "project", "project", "First fact", "one");
    let (mut app, _) = started(&server).await;
    command(&mut app, "/memory memories");
    screen_shows(&mut app, "first").await;
    // Another client writes: no event here, the poll finds it.
    server.add_memory("second", "user", "user", "Second fact", "two");
    app.handle(TuiEvent::Timer(Utc::now() + chrono::Duration::seconds(10)));
    screen_shows(&mut app, "Second fact").await;
    // The feed is pruned past the TUI's cursor: re-list and continue.
    server.add_memory("third", "project", "project", "Third fact", "three");
    server.prune_memory_feed();
    app.handle(TuiEvent::Timer(Utc::now() + chrono::Duration::seconds(20)));
    screen_shows(&mut app, "Third fact").await;
    assert_eq!(app.state().app.memory.resyncs, 1);
    server.add_memory("fourth", "project", "project", "Fourth fact", "four");
    app.handle(TuiEvent::Timer(Utc::now() + chrono::Duration::seconds(30)));
    screen_shows(&mut app, "Fourth fact").await;
    let since: Vec<u64> = server
        .requests("memory.changes")
        .iter()
        .map(|r| r["params"]["since"].as_u64().unwrap())
        .collect();
    assert_eq!(
        since.last(),
        Some(&3),
        "continued from resync_from: {since:?}"
    );
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn instruction_loads_become_transcript_lines() {
    let server = FakeServer::full();
    let (mut app, session) = started(&server).await;
    server.emit(
        &session,
        "instructions.loaded",
        json!({"path": "docs/CLAUDE.md", "kind": "nested", "trigger": "docs/guide.md",
               "tool_name": "fs_read", "sha256": "d".repeat(64)}),
    );
    screen_shows(&mut app, "Loaded docs/CLAUDE.md").await;
    app.shutdown(Duration::from_secs(3)).await;
}

#[tokio::test]
async fn without_memory_methods_the_commands_say_what_is_missing() {
    let server = FakeServer::full();
    server.set_methods(&["model.list"]);
    let (mut app, _) = started(&server).await;
    command(&mut app, "/memory");
    until(&mut app, "the refusal", |s| {
        s.ui.notifications
            .log
            .iter()
            .any(|n| n.text.contains("`memory.list` are not available"))
    })
    .await;
    command(&mut app, "/remember x");
    assert!(notified(&app, "`memory.save` is not available"));
    assert!(server.requests("memory.list").is_empty());
    app.shutdown(Duration::from_secs(3)).await;
}
