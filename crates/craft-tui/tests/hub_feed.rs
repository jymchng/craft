//! The agent hub on a server with the daemon-wide feed (ADR 0022), against
//! the scripted fake: no polling while live, replay then live, resync on
//! an expired cursor or a server resync, the pull fallback, seen markers,
//! shared preferences and the workspace scope.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use craft_tui::actions::{ClientAction, TuiAction};
use craft_tui::navigation::routes;
use craft_tui::state::AppState;
use craft_tui::state::hub::{self, FeedMode, HubGroup};
use craft_tui::testing::{alt, char_key, key};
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

fn options(instance: &str) -> TuiOptions {
    TuiOptions::default()
        .with_instance(instance)
        .with_entry(Entry::Agents)
        .with_capabilities(craft_tui::TerminalCapabilities::MODERN)
}

/// A hub app whose feed is live.
async fn live_hub(server: &FakeServer, instance: &str, options: TuiOptions) -> App {
    let mut app = App::new(server.client().await, options);
    app.handle(craft_tui::events::TuiEvent::Terminal(
        craft_tui::events::TerminalEvent::Resize(100, 30),
    ));
    app.start();
    until(&mut app, &format!("{instance}: a live feed"), |s| {
        s.ui.hub.feed.keeps_current() && s.app.sessions_loaded && s.client.pending.is_empty()
    })
    .await;
    app
}

fn group_of(state: &AppState, session: &str) -> Option<HubGroup> {
    hub::rows(state)
        .iter()
        .find(|row| row.session.id.as_str() == session)
        .map(|row| row.group)
}

fn polls(server: &FakeServer) -> usize {
    server.requests("session.list").len() + server.requests("permission.list").len()
}

#[tokio::test]
async fn a_live_hub_follows_the_feed_without_polling() {
    let server = FakeServer::with_hub();
    let session = server.add_session("Migrate billing schema", "running");
    let mut app = live_hub(&server, "live", options("live")).await;
    assert_eq!(server.requests("feed.subscribe").len(), 1);
    assert_eq!(group_of(app.state(), &session), Some(HubGroup::Running));
    let before = polls(&server);
    // The approval arrives through the feed: the row needs the user.
    server.request_approval(&session, "run psql -f migrate.sql", None);
    until(&mut app, "the row to need the user", |s| {
        group_of(s, &session) == Some(HubGroup::NeedsYou)
            && hub::rows(s).iter().any(|r| !r.approvals.is_empty())
    })
    .await;
    // Approved elsewhere: the row runs again, from the feed alone.
    server.decide_elsewhere(&session, true, "usr_other");
    until(&mut app, "the row to run again", |s| {
        group_of(s, &session) == Some(HubGroup::Running) && s.app.approvals.is_empty()
    })
    .await;
    // Only the coalesced read of the unknown approval was a list call.
    assert!(
        polls(&server) <= before + 1,
        "{} list calls while live",
        polls(&server) - before
    );
    assert!(
        server
            .requests("permission.list")
            .iter()
            .all(|r| r["params"]["session_id"].is_null())
    );
}

#[tokio::test]
async fn hidden_hub_unsubscribes_and_resumes_from_its_cursor() {
    let server = FakeServer::with_hub();
    let session = server.add_session("Long refactor", "running");
    let mut app = live_hub(&server, "hide", options("hide")).await;
    assert!(server.eventually(|s| s.feed_subscribers() == 1).await);
    let cursor = app.state().ui.hub.feed.cursor.unwrap();
    app.dispatch(TuiAction::navigate(routes::CONVERSATION));
    assert!(
        server.eventually(|s| s.feed_subscribers() == 0).await,
        "feed.unsubscribe when hidden"
    );
    assert_eq!(server.requests("feed.unsubscribe").len(), 1);
    // Something happens while hidden.
    server.fail_session(&session);
    app.dispatch(TuiAction::navigate(routes::AGENTS));
    until(&mut app, "the failure replayed", |s| {
        group_of(s, &session) == Some(HubGroup::NeedsYou)
    })
    .await;
    let resumed = server.requests("feed.subscribe");
    assert_eq!(resumed.len(), 2);
    assert_eq!(resumed[1]["params"]["after_feed_sequence"], cursor);
}

#[tokio::test]
async fn an_expired_cursor_reloads_and_a_server_resync_resumes() {
    let server = FakeServer::with_hub();
    let session = server.add_session("Release notes", "running");
    let mut app = live_hub(&server, "expire", options("expire")).await;
    app.dispatch(TuiAction::navigate(routes::CONVERSATION));
    assert!(server.eventually(|s| s.feed_subscribers() == 0).await);
    server.fail_session(&session);
    server.expire_feed();
    let lists = server.requests("session.list").len();
    app.dispatch(TuiAction::navigate(routes::AGENTS));
    until(&mut app, "a reload after the expired cursor", |s| {
        s.ui.hub.feed.reloads == 1 && s.ui.hub.feed.keeps_current()
    })
    .await;
    assert!(
        server
            .eventually(|s| s.requests("session.list").len() > lists)
            .await,
        "the list is read again"
    );
    // The server ends the subscription: the hub resumes from its cursor.
    assert!(server.eventually(|s| s.feed_subscribers() == 1).await);
    server.resync_feed_subscribers();
    until(&mut app, "a resubscription", |s| {
        s.ui.hub.feed.resyncs >= 1 && s.ui.hub.feed.subscribed()
    })
    .await;
    assert!(server.eventually(|s| s.feed_subscribers() == 1).await);
}

#[tokio::test]
async fn a_transport_that_cannot_push_pulls_feed_replay() {
    let server = FakeServer::with_hub();
    server.refuse_feed_subscribe();
    let session = server.add_session("Bump the toolchain", "running");
    let mut app = App::new(server.client().await, options("pull"));
    app.start();
    until(&mut app, "pull mode", |s| {
        s.ui.hub.feed.mode == FeedMode::Pull && s.ui.hub.feed.cursor.is_some()
    })
    .await;
    server.fail_session(&session);
    app.dispatch(TuiAction::Client(ClientAction::HubPoll));
    until(&mut app, "the pulled failure", |s| {
        group_of(s, &session) == Some(HubGroup::NeedsYou)
    })
    .await;
    assert!(!server.requests("feed.replay").is_empty());
}

#[tokio::test]
async fn opening_a_session_marks_it_seen_for_every_client() {
    let server = FakeServer::with_hub();
    let session = server.add_session("Flaky test", "running");
    server.fail_session(&session);
    let mut one = live_hub(&server, "one", options("one")).await;
    let mut two = live_hub(&server, "two", options("two")).await;
    for app in [&mut one, &mut two] {
        assert_eq!(group_of(app.state(), &session), Some(HubGroup::NeedsYou));
    }
    one.handle(key(KeyCode::Enter));
    until(&mut one, "the session open", |s| s.view().is_some()).await;
    assert!(
        server
            .eventually(|s| s.seen(&session) == s.head(&session))
            .await,
        "session.mark_seen"
    );
    until(&mut two, "the other client's failure to be seen", |s| {
        group_of(s, &session) == Some(HubGroup::Failed)
    })
    .await;
}

#[tokio::test]
async fn two_tuis_share_pins_and_an_approval_in_one_clears_the_others_attention() {
    let server = FakeServer::with_hub();
    let session = server.add_session("Migrate billing schema", "running");
    server.request_approval(&session, "run psql -f migrate.sql", None);
    let mut one = live_hub(&server, "one", options("one")).await;
    let mut two = live_hub(&server, "two", options("two")).await;
    until(&mut two, "the approval in two", |s| {
        hub::rows(s).iter().any(|r| !r.approvals.is_empty())
    })
    .await;
    // One pins the row: two sees it pinned, through the preferences.
    one.handle(alt(KeyCode::Char('p')));
    until(&mut two, "the pin made in one", |s| {
        s.ui.hub.is_pinned(&session.parse().unwrap())
    })
    .await;
    assert_eq!(server.prefs().1, 1);
    // One rejects from the peek (number then Enter); two's attention clears.
    until(&mut one, "the approval in one", |s| {
        hub::rows(s).iter().any(|r| !r.approvals.is_empty())
    })
    .await;
    one.handle(char_key(' '));
    until(&mut one, "the prompt", |s| s.ui.overlays.dialog.is_some()).await;
    one.handle(char_key('r'));
    assert!(
        server
            .eventually(|s| s.requests("permission.reject").len() == 1)
            .await
    );
    until(&mut two, "two's attention to clear", |s| {
        s.app.approvals.is_empty()
            && hub::counts(&hub::rows(s)).needs_you == 0
            && s.app
                .sessions
                .iter()
                .all(|x| x.attention != Some(craft_protocol::dto::Attention::NeedsApproval))
    })
    .await;
}

#[tokio::test]
async fn the_workspace_scope_filters_the_feed_and_the_rows() {
    let server = FakeServer::with_hub();
    let inside = server.add_workspace("web", "/src/app/web", None);
    let outside = server.add_workspace("other", "/elsewhere", None);
    let a = server.add_session("Inside", "running");
    let b = server.add_session("Outside", "running");
    server.set_workspace(&a, &inside);
    server.set_workspace(&b, &outside);
    let mut app = live_hub(
        &server,
        "scope",
        options("scope").with_hub_workspace("/src/app"),
    )
    .await;
    until(&mut app, "the workspaces", |s| !s.app.workspaces.is_empty()).await;
    let subscribe = &server.requests("feed.subscribe")[0];
    assert_eq!(
        subscribe["params"]["filter"]["workspace_path_prefix"],
        "/src/app"
    );
    let ids: Vec<String> = hub::rows(app.state())
        .iter()
        .map(|r| r.session.id.to_string())
        .collect();
    assert_eq!(ids, [a]);
}
