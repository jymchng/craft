//! The agent hub's feed, seen markers and preferences through the
//! dispatcher. Time only moves when a test sends a timer event (a paused
//! clock): what is asked of the server is exactly what the effects show.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use chrono::Duration;
use craft_protocol::ErrorCode;
use craft_protocol::dto::{
    Attention, FeedEntry, FeedEntryKind, HubPreferences, Session, SessionStatus,
    SessionUsageSummary, TitleSource,
};
use craft_protocol::events::{FeedBatch, SubscriptionPhase};
use craft_protocol::methods::{FeedReplayResult, HubPreferencesResult, SessionMarkSeenResult};
use crossterm::event::KeyCode;
use insta::assert_snapshot;

use crate::actions::{Effect, TuiAction};
use crate::client::{ClientRequest, RequestId, ResponseData};
use crate::events::{
    AppEvent, ConnectionStatus, ErrorClass, FailureKind, FeedEvent, TerminalEvent, TuiEvent,
    TuiFailure,
};
use crate::navigation::routes;
use crate::state::hub::{FeedMode, HubGroup, HubKey};
use crate::testing::fixtures::{Harness, approval_dto, now, session, sid, snapshot};
use crate::testing::{alt, key};

fn sessions() -> Vec<Session> {
    let mut running = session("ses_1", "Fix flaky checkout test", "running");
    running.last_event_sequence = 4;
    running.attention = Some(Attention::None);
    let mut waiting = session("ses_2", "Migrate billing schema", "waiting_for_approval");
    waiting.last_event_sequence = 6;
    waiting.attention = Some(Attention::NeedsApproval);
    let mut failed = session("ses_3", "Bump the toolchain", "failed");
    failed.last_event_sequence = 9;
    failed.attention = Some(Attention::Failed);
    vec![running, waiting, failed]
}

fn entry(sequence: u64, kind: FeedEntryKind, session: &str, event: Option<u64>) -> FeedEntry {
    FeedEntry {
        feed_sequence: sequence,
        kind,
        session_id: Some(sid(session)),
        event_sequence: event,
        occurred_at: now(),
        status: None,
        from_status: None,
        attention: None,
        turn_id: None,
        outcome: None,
        approval_id: None,
        child_session_id: None,
        activity: None,
        usage: None,
        title: None,
        seen_sequence: None,
        revision: None,
    }
}

fn count(h: &Harness, predicate: impl Fn(&ClientRequest) -> bool) -> usize {
    h.requests().iter().filter(|(_, r)| predicate(r)).count()
}

fn polls(h: &Harness) -> usize {
    count(h, |r| {
        matches!(
            r,
            ClientRequest::ListSessions
                | ClientRequest::ListApprovals
                | ClientRequest::ListSessionApprovals { .. }
                | ClientRequest::FeedReplay { .. }
        )
    })
}

fn feed_requests(h: &Harness) -> usize {
    count(h, |r| {
        matches!(
            r,
            ClientRequest::FeedSubscribe { .. } | ClientRequest::FeedReplay { .. }
        )
    })
}

/// Advances the paused clock by `seconds` in 250 ms ticks.
fn wait(h: &mut Harness, from: chrono::DateTime<chrono::Utc>, seconds: i64) {
    for step in 1..=(seconds * 4) {
        h.event(TuiEvent::Timer(from + Duration::milliseconds(250 * step)));
    }
}

fn batch(
    generation: RequestId,
    phase: SubscriptionPhase,
    after: u64,
    through: u64,
    entries: Vec<FeedEntry>,
) -> TuiEvent {
    TuiEvent::Application(AppEvent::Feed(FeedEvent::Batch {
        generation,
        batch: Box::new(FeedBatch {
            subscription_id: "sub_1".parse().unwrap(),
            phase,
            after_feed_sequence: after,
            through_feed_sequence: through,
            entries,
        }),
    }))
}

/// Answers the pending lists and the preferences of a freshly shown hub.
fn answer_lists(h: &mut Harness, sessions: &[Session]) {
    while let Some((id, request)) = h.take_request(|r| {
        matches!(
            r,
            ClientRequest::ListSessions
                | ClientRequest::ListApprovals
                | ClientRequest::ListWorkspaces
                | ClientRequest::GetHubPreferences
        )
    }) {
        let data = match request {
            ClientRequest::ListSessions => ResponseData::Sessions(sessions.to_vec()),
            ClientRequest::ListWorkspaces => ResponseData::Workspaces(Vec::new()),
            ClientRequest::GetHubPreferences => {
                ResponseData::HubPreferences(Box::new(HubPreferencesResult {
                    preferences: HubPreferences::default(),
                    revision: 1,
                }))
            }
            _ => ResponseData::Approvals(vec![approval_dto(
                "ses_2",
                "apr_1",
                "run psql -f migrate.sql",
            )]),
        };
        h.respond(id, data);
    }
}

/// A hub on a server with the feed: subscribed live at cursor 10, lists
/// loaded. Returns the subscription's generation.
fn live_hub() -> (Harness, RequestId) {
    let mut h = Harness::with_hub();
    h.event(TuiEvent::Terminal(TerminalEvent::Resize(80, 24)));
    h.action(TuiAction::navigate(routes::AGENTS));
    let (generation, request) = h
        .take_request(|r| matches!(r, ClientRequest::FeedSubscribe { .. }))
        .expect("showing the hub subscribes to the feed");
    assert_eq!(
        request,
        ClientRequest::FeedSubscribe {
            after: None,
            workspace_prefix: None
        }
    );
    h.respond(
        generation,
        ResponseData::FeedSubscribed {
            subscription_id: "sub_1".parse().unwrap(),
            after: 10,
            replayed_through: 10,
        },
    );
    // Live from the head: the lists are read once.
    assert_eq!(
        count(&h, |r| matches!(r, ClientRequest::ListSessions)),
        1,
        "{:?}",
        h.requests()
    );
    answer_lists(&mut h, &sessions());
    h.event(batch(
        generation,
        SubscriptionPhase::Live,
        10,
        10,
        Vec::new(),
    ));
    h.effects.clear();
    (h, generation)
}

#[test]
fn nothing_is_polled_and_no_feed_runs_while_the_hub_is_hidden() {
    let mut h = Harness::with_hub();
    h.event(TuiEvent::Terminal(TerminalEvent::Resize(80, 24)));
    h.open_default();
    h.effects.clear();
    wait(&mut h, now(), 60);
    assert_eq!(feed_requests(&h), 0, "no feed while the hub is hidden");
    assert_eq!(
        count(&h, |r| matches!(
            r,
            ClientRequest::ListSessionApprovals { .. }
        )),
        0
    );
    assert!(!h.state.ui.hub.feed.subscribed());
}

#[test]
fn a_live_hub_polls_nothing_and_stops_the_feed_when_hidden() {
    let (mut h, _) = live_hub();
    assert!(h.state.ui.hub.feed.keeps_current());
    wait(&mut h, now(), 60);
    assert_eq!(polls(&h), 0, "{:?}", h.requests());
    // Hidden: the subscription ends, the cursor stays.
    h.action(TuiAction::navigate(routes::CONVERSATION));
    assert!(h.effects.contains(&Effect::StopFeed));
    assert!(!h.state.ui.hub.feed.subscribed());
    assert_eq!(h.state.ui.hub.feed.cursor, Some(10));
    h.effects.clear();
    let later = now() + Duration::seconds(60);
    wait(&mut h, later, 30);
    assert_eq!(feed_requests(&h), 0);
    // Shown again: it resumes after the cursor, without reloading.
    h.effects.clear();
    h.action(TuiAction::navigate(routes::AGENTS));
    let (generation, request) = h
        .take_request(|r| matches!(r, ClientRequest::FeedSubscribe { .. }))
        .unwrap();
    assert!(matches!(
        request,
        ClientRequest::FeedSubscribe {
            after: Some(10),
            ..
        }
    ));
    h.respond(
        generation,
        ResponseData::FeedSubscribed {
            subscription_id: "sub_2".parse().unwrap(),
            after: 10,
            replayed_through: 12,
        },
    );
    assert_eq!(count(&h, |r| matches!(r, ClientRequest::ListSessions)), 0);
}

#[test]
fn replay_then_live_entries_move_rows_between_groups() {
    let (mut h, generation) = live_hub();
    let group = |h: &Harness, id: &str| {
        crate::state::hub::rows(&h.state)
            .iter()
            .find(|r| r.session.id.as_str() == id)
            .map(|r| r.group)
    };
    assert_eq!(group(&h, "ses_2"), Some(HubGroup::NeedsYou));
    // Another client approved: the approval leaves and the row runs.
    let mut decided = entry(11, FeedEntryKind::PermissionDecided, "ses_2", Some(7));
    decided.approval_id = Some("apr_1".parse().unwrap());
    let mut status = entry(12, FeedEntryKind::SessionStatus, "ses_2", Some(8));
    status.status = Some(SessionStatus::Running);
    status.attention = Some(Attention::None);
    h.event(batch(
        generation,
        SubscriptionPhase::Live,
        10,
        12,
        vec![decided, status],
    ));
    assert_eq!(group(&h, "ses_2"), Some(HubGroup::Running));
    assert!(h.state.app.approvals.is_empty());
    assert_eq!(h.state.ui.hub.feed.cursor, Some(12));
    // A batch already applied (redelivered) changes nothing.
    let mut old = entry(12, FeedEntryKind::SessionStatus, "ses_2", Some(8));
    old.status = Some(SessionStatus::Failed);
    h.event(batch(
        generation,
        SubscriptionPhase::Live,
        11,
        12,
        vec![old],
    ));
    assert_eq!(group(&h, "ses_2"), Some(HubGroup::Running));
    // A batch of a stopped subscription is ignored.
    let mut stale = entry(13, FeedEntryKind::SessionStatus, "ses_1", Some(5));
    stale.status = Some(SessionStatus::Completed);
    h.event(batch(
        RequestId(999),
        SubscriptionPhase::Live,
        12,
        13,
        vec![stale],
    ));
    assert_eq!(group(&h, "ses_1"), Some(HubGroup::Running));
    assert_eq!(polls(&h), 0);
}

#[test]
fn a_hole_in_coverage_resubscribes_from_the_cursor() {
    let (mut h, generation) = live_hub();
    h.event(batch(
        generation,
        SubscriptionPhase::Live,
        15,
        16,
        Vec::new(),
    ));
    assert!(h.effects.contains(&Effect::StopFeed));
    let (_, request) = h
        .take_request(|r| matches!(r, ClientRequest::FeedSubscribe { .. }))
        .unwrap();
    assert!(matches!(
        request,
        ClientRequest::FeedSubscribe {
            after: Some(10),
            ..
        }
    ));
}

#[test]
fn resync_required_resumes_from_the_servers_cursor() {
    let (mut h, generation) = live_hub();
    h.event(TuiEvent::Application(AppEvent::Feed(FeedEvent::Resync {
        generation,
        after: 10,
    })));
    // The server ended it already: nothing to unsubscribe.
    assert!(!h.effects.contains(&Effect::StopFeed));
    let (_, request) = h
        .take_request(|r| matches!(r, ClientRequest::FeedSubscribe { .. }))
        .unwrap();
    assert!(matches!(
        request,
        ClientRequest::FeedSubscribe {
            after: Some(10),
            ..
        }
    ));
    assert_eq!(h.state.ui.hub.feed.resyncs, 1);
}

fn cursor_failure(code: ErrorCode) -> TuiFailure {
    TuiFailure::new(ErrorClass::Application, FailureKind::Other, "cursor")
        .with_rpc(code.as_i64(), None)
}

#[test]
fn an_expired_cursor_reloads_and_follows_live() {
    let (mut h, _) = live_hub();
    h.action(TuiAction::navigate(routes::CONVERSATION));
    h.effects.clear();
    h.action(TuiAction::navigate(routes::AGENTS));
    let (generation, _) = h
        .take_request(|r| {
            matches!(
                r,
                ClientRequest::FeedSubscribe {
                    after: Some(10),
                    ..
                }
            )
        })
        .unwrap();
    h.fail(generation, cursor_failure(ErrorCode::CursorExpired));
    assert_eq!(h.state.ui.hub.feed.reloads, 1);
    let (generation, request) = h
        .take_request(|r| matches!(r, ClientRequest::FeedSubscribe { .. }))
        .expect("subscribed again");
    assert!(matches!(
        request,
        ClientRequest::FeedSubscribe { after: None, .. }
    ));
    h.respond(
        generation,
        ResponseData::FeedSubscribed {
            subscription_id: "sub_3".parse().unwrap(),
            after: 40,
            replayed_through: 40,
        },
    );
    assert_eq!(count(&h, |r| matches!(r, ClientRequest::ListSessions)), 1);
    assert_eq!(count(&h, |r| matches!(r, ClientRequest::ListApprovals)), 1);
    assert_eq!(h.state.ui.hub.feed.cursor, Some(40));
}

#[test]
fn a_transport_that_cannot_push_pulls_feed_replay() {
    let mut h = Harness::with_hub();
    h.event(TuiEvent::Terminal(TerminalEvent::Resize(80, 24)));
    h.action(TuiAction::navigate(routes::AGENTS));
    let (generation, _) = h
        .take_request(|r| matches!(r, ClientRequest::FeedSubscribe { .. }))
        .unwrap();
    h.fail(
        generation,
        TuiFailure::unsupported("this transport cannot push"),
    );
    assert_eq!(h.state.ui.hub.feed.mode, FeedMode::Pull);
    // The first page only learns the head; the lists are read once.
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::FeedReplay { .. }))
        .unwrap();
    assert!(matches!(
        request,
        ClientRequest::FeedReplay { after: None, .. }
    ));
    h.respond(
        id,
        ResponseData::FeedPage(Box::new(FeedReplayResult {
            entries: Vec::new(),
            through_feed_sequence: 0,
            head_feed_sequence: 20,
            has_more: false,
        })),
    );
    assert_eq!(h.state.ui.hub.feed.cursor, Some(20));
    answer_lists(&mut h, &sessions());
    h.effects.clear();
    // Then pages after the cursor on the hub cadence (2 s).
    wait(&mut h, now(), 3);
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::FeedReplay { .. }))
        .expect("a page after the cursor");
    assert!(matches!(
        request,
        ClientRequest::FeedReplay {
            after: Some(20),
            ..
        }
    ));
    let mut done = entry(21, FeedEntryKind::SessionStatus, "ses_1", Some(5));
    done.status = Some(SessionStatus::Completed);
    done.attention = Some(Attention::CompletedUnseen);
    h.respond(
        id,
        ResponseData::FeedPage(Box::new(FeedReplayResult {
            entries: vec![done],
            through_feed_sequence: 21,
            head_feed_sequence: 21,
            has_more: false,
        })),
    );
    assert_eq!(h.state.app.sessions[0].status, SessionStatus::Completed);
    assert_eq!(count(&h, |r| matches!(r, ClientRequest::ListSessions)), 0);
}

#[test]
fn opening_a_session_marks_it_seen() {
    let (mut h, _) = live_hub();
    h.state.ui.hub.selected = Some(HubKey::Row(sid("ses_3")));
    h.event(key(KeyCode::Enter));
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::OpenSession { .. }))
        .unwrap();
    let mut failed = sessions()[2].clone();
    failed.attention = Some(Attention::Failed);
    h.respond(
        id,
        ResponseData::Opened(Box::new(crate::client::Opened {
            snapshot: snapshot(failed, 9),
            attachment: None,
            live: true,
        })),
    );
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::MarkSeen { .. }))
        .expect("session.mark_seen on open");
    assert_eq!(
        request,
        ClientRequest::MarkSeen {
            session_id: sid("ses_3"),
            sequence: Some(9)
        }
    );
    // Optimistic: the failure is no longer news here at once.
    let attention = |h: &Harness| {
        h.state
            .app
            .sessions
            .iter()
            .find(|s| s.id.as_str() == "ses_3")
            .and_then(|s| s.attention)
    };
    assert_eq!(attention(&h), Some(Attention::None));
    h.respond(
        id,
        ResponseData::Seen(Box::new(SessionMarkSeenResult {
            session_id: sid("ses_3"),
            seen_sequence: 9,
            attention: Attention::None,
        })),
    );
    assert_eq!(attention(&h), Some(Attention::None));
}

fn prefs(pinned: &[&str], revision: u64) -> ResponseData {
    ResponseData::HubPreferences(Box::new(HubPreferencesResult {
        preferences: HubPreferences {
            pinned: pinned.iter().map(|id| sid(id)).collect(),
            ..HubPreferences::default()
        },
        revision,
    }))
}

#[test]
fn a_pin_is_saved_and_a_conflict_replays_it_on_the_newer_revision() {
    let (mut h, _) = live_hub();
    assert!(h.state.ui.hub.prefs.loaded);
    h.state.ui.hub.selected = Some(HubKey::Row(sid("ses_1")));
    h.event(alt(KeyCode::Char('p')));
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::SetHubPreferences { .. }))
        .expect("the pin is saved");
    match &request {
        ClientRequest::SetHubPreferences {
            preferences,
            expected_revision,
            ..
        } => {
            assert_eq!(*expected_revision, 1);
            assert_eq!(preferences.pinned, vec![sid("ses_1")]);
        }
        other => panic!("{other:?}"),
    }
    // Another client saved first.
    h.fail(
        id,
        TuiFailure::new(ErrorClass::Application, FailureKind::Conflict, "stale"),
    );
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::GetHubPreferences))
        .expect("the newer preferences are read");
    h.respond(id, prefs(&["ses_3"], 2));
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::SetHubPreferences { .. }))
        .expect("the pin is saved again on top");
    match &request {
        ClientRequest::SetHubPreferences {
            preferences,
            expected_revision,
            ..
        } => {
            assert_eq!(*expected_revision, 2);
            assert_eq!(preferences.pinned, vec![sid("ses_3"), sid("ses_1")]);
        }
        other => panic!("{other:?}"),
    }
    h.respond(id, prefs(&["ses_3", "ses_1"], 3));
    assert!(!h.state.ui.hub.prefs.unsaved());
    assert_eq!(h.state.ui.hub.prefs.revision, 3);
    assert!(h.state.ui.hub.is_pinned(&sid("ses_1")));
}

#[test]
fn a_preferences_entry_from_another_client_is_applied() {
    let (mut h, generation) = live_hub();
    let mut changed = entry(11, FeedEntryKind::Preferences, "ses_1", None);
    changed.session_id = None;
    changed.revision = Some(4);
    h.event(batch(
        generation,
        SubscriptionPhase::Live,
        10,
        11,
        vec![changed],
    ));
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::GetHubPreferences))
        .expect("the preferences are read again");
    h.respond(id, prefs(&["ses_2"], 4));
    let rows = crate::state::hub::rows(&h.state);
    assert_eq!(rows[0].session.id.as_str(), "ses_2");
    assert_eq!(rows[0].group, HubGroup::Pinned);
}

#[test]
fn shift_arrows_save_a_manual_order() {
    let (mut h, _) = live_hub();
    // Two idle rows: move the second above the first.
    let mut a = session("ses_7", "Alpha", "completed");
    a.attention = Some(Attention::None);
    let mut b = session("ses_8", "Beta", "completed");
    b.attention = Some(Attention::None);
    b.last_activity_at = Some(now() - Duration::hours(1));
    h.state.app.sessions.extend([a, b]);
    h.state.ui.hub.selected = Some(HubKey::Row(sid("ses_8")));
    h.event(crate::testing::shift(KeyCode::Up));
    let (_, request) = h
        .take_request(|r| matches!(r, ClientRequest::SetHubPreferences { .. }))
        .expect("the order is saved");
    match request {
        ClientRequest::SetHubPreferences { preferences, .. } => {
            let tail: Vec<_> = preferences.order.iter().map(ToString::to_string).collect();
            assert_eq!(tail[tail.len() - 2..], ["ses_8", "ses_7"]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_reconnect_resubscribes_from_the_cursor() {
    let (mut h, _) = live_hub();
    h.event(TuiEvent::Connection(ConnectionStatus::Reconnecting {
        attempt: 1,
        cause: "lost".into(),
    }));
    let screen = h.screen(80, 24);
    assert!(screen.contains("reconnecting (attempt 1)"), "{screen}");
    h.event(TuiEvent::Connection(ConnectionStatus::Connected));
    assert!(h.effects.contains(&Effect::StopFeed));
    let (_, request) = h
        .take_request(|r| matches!(r, ClientRequest::FeedSubscribe { .. }))
        .unwrap();
    assert!(matches!(
        request,
        ClientRequest::FeedSubscribe {
            after: Some(10),
            ..
        }
    ));
}

#[test]
fn the_terminal_title_and_the_footer_count_follow_attention() {
    let (mut h, _) = live_hub();
    assert_eq!(
        crate::layouts::terminal_title(&h.state).as_deref(),
        Some("2 awaiting input \u{b7} craft agents")
    );
    h.open(snapshot(sessions()[0].clone(), 4));
    assert_eq!(
        crate::layouts::terminal_title(&h.state).as_deref(),
        Some("2 awaiting input \u{b7} craft")
    );
    let screen = h.screen(100, 24);
    assert!(screen.contains("\u{2190} 2 agents"), "{screen}");
}

#[test]
fn digits_in_the_hub_peek_only_focus_and_enter_decides() {
    let (mut h, _) = live_hub();
    h.state.ui.hub.selected = Some(HubKey::Row(sid("ses_2")));
    h.event(crate::testing::char_key(' '));
    h.event(crate::testing::char_key('1'));
    assert_eq!(
        count(&h, |r| matches!(r, ClientRequest::DecideApproval { .. })),
        0,
        "a number only picks"
    );
    h.event(key(KeyCode::Enter));
    assert_eq!(
        count(&h, |r| matches!(r, ClientRequest::DecideApproval { .. })),
        1
    );
}

fn decorated() -> Vec<Session> {
    let mut rows = sessions();
    rows[0].usage = Some(SessionUsageSummary {
        input_tokens: 12_000,
        output_tokens: 3_400,
        cost_micros: 0,
        turns: 2,
        ..SessionUsageSummary::default()
    });
    rows[0].activity = Some(craft_protocol::dto::SessionActivity {
        kind: craft_protocol::dto::ActivityKind::Tool,
        text: "running fs.read: src/lib.rs".into(),
        at: now(),
    });
    rows[1].usage = Some(SessionUsageSummary {
        cost_micros: 420_000,
        ..SessionUsageSummary::default()
    });
    let mut done = session("ses_4", "Release notes draft", "completed");
    done.attention = Some(Attention::CompletedUnseen);
    done.title_source = Some(TitleSource::Suggested);
    done.created_at = now() - Duration::minutes(30);
    done.completed_at = Some(now() - Duration::minutes(28));
    rows.push(done);
    rows
}

#[test]
fn snapshot_hub_attention_and_usage() {
    let (mut h, _) = live_hub();
    h.state.app.sessions = decorated();
    for (width, height) in [(80, 24), (120, 40)] {
        h.event(TuiEvent::Terminal(TerminalEvent::Resize(width, height)));
        assert_snapshot!(
            format!("hub_attention_usage_{width}x{height}"),
            h.screen(width, height)
        );
    }
}

#[test]
fn snapshot_hub_reconnecting_header() {
    let (mut h, _) = live_hub();
    h.event(TuiEvent::Connection(ConnectionStatus::Reconnecting {
        attempt: 3,
        cause: "lost".into(),
    }));
    assert_snapshot!("hub_reconnecting_80x24", h.screen(80, 24));
    h.event(TuiEvent::Connection(ConnectionStatus::Closed {
        reason: "gone".into(),
    }));
    let screen = h.screen(80, 24);
    assert!(screen.contains("offline"), "{screen}");
}
