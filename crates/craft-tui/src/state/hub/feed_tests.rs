//! Tests of the feed reduction, attention grouping and preference edits.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_protocol::dto::{
    ActivityKind, Attention, FeedEntry, FeedEntryKind, HubPreferences, SessionActivity,
    SessionStatus, SessionUsageSummary,
};

use super::feed::{PrefEdit, apply_entries, apply_entry};
use super::*;
use crate::navigation::{RouteId, routes};
use crate::state::{AppState, Caps, ClientState};
use crate::testing::fixtures::{approval_dto, now, session, sid};

fn state() -> AppState {
    AppState::new(
        ClientState::new(Caps::all(), "t"),
        RouteId::from(routes::AGENTS),
        now(),
    )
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

#[test]
fn attention_decides_the_group_instead_of_local_seen_markers() {
    let mut failed = session("ses_1", "t", "failed");
    failed.last_event_sequence = 9;
    // The daemon says the principal saw it: not news, even though this
    // client never marked it.
    failed.attention = Some(Attention::None);
    assert_eq!(group_of(&failed, 0, None, false), Some(HubGroup::Failed));
    failed.attention = Some(Attention::Failed);
    assert_eq!(
        group_of(&failed, 0, Some(9), false),
        Some(HubGroup::NeedsYou)
    );
    let mut running = session("ses_2", "t", "running");
    running.attention = Some(Attention::NeedsInput);
    assert_eq!(group_of(&running, 0, None, false), Some(HubGroup::NeedsYou));
    let mut done = session("ses_3", "t", "completed");
    done.attention = Some(Attention::CompletedUnseen);
    assert_eq!(group_of(&done, 0, None, false), Some(HubGroup::Idle));
}

#[test]
fn rows_and_counts_follow_attention() {
    let mut s = state();
    let mut a = session("ses_1", "a", "running");
    a.attention = Some(Attention::NeedsApproval);
    let mut b = session("ses_2", "b", "completed");
    b.attention = Some(Attention::CompletedUnseen);
    let mut c = session("ses_3", "c", "failed");
    c.attention = Some(Attention::Failed);
    s.app.sessions = vec![a, b, c];
    let rows = rows(&s);
    let group = |id: &str| rows.iter().find(|r| r.session.id.as_str() == id).unwrap();
    assert_eq!(group("ses_1").group, HubGroup::NeedsYou);
    assert_eq!(group("ses_2").group, HubGroup::Idle);
    assert!(group("ses_2").unseen_completion());
    assert_eq!(group("ses_3").group, HubGroup::NeedsYou);
    assert_eq!(counts(&rows).needs_you, 2);
    // The footer count leaves the open session out.
    assert_eq!(attention_count(&s.app, &s.ui.hub, None), 2);
    assert_eq!(attention_count(&s.app, &s.ui.hub, Some(&sid("ses_1"))), 1);
}

#[test]
fn feed_entries_update_status_attention_activity_and_usage() {
    let mut s = state();
    let mut running = session("ses_1", "t", "running");
    running.last_event_sequence = 4;
    s.app.sessions = vec![running];
    let mut status = entry(10, FeedEntryKind::SessionStatus, "ses_1", Some(5));
    status.status = Some(SessionStatus::WaitingForApproval);
    status.attention = Some(Attention::NeedsApproval);
    status.activity = Some(SessionActivity {
        kind: ActivityKind::WaitingForApproval,
        text: "waiting for approval: run cargo test".into(),
        at: now(),
    });
    let follow = apply_entry(&mut s.app, &status);
    assert!(follow.changed);
    let session = &s.app.sessions[0];
    assert_eq!(session.status, SessionStatus::WaitingForApproval);
    assert_eq!(session.attention, Some(Attention::NeedsApproval));
    assert_eq!(session.last_event_sequence, 5);
    assert_eq!(
        session.activity.as_ref().unwrap().text,
        "waiting for approval: run cargo test"
    );
    // An entry the list already reflects changes nothing.
    let mut stale = entry(11, FeedEntryKind::SessionStatus, "ses_1", Some(3));
    stale.status = Some(SessionStatus::Running);
    assert!(!apply_entry(&mut s.app, &stale).changed);
    assert_eq!(s.app.sessions[0].status, SessionStatus::WaitingForApproval);
    let mut ended = entry(12, FeedEntryKind::TurnEnded, "ses_1", Some(6));
    ended.usage = Some(SessionUsageSummary {
        input_tokens: 1_200,
        output_tokens: 300,
        cost_micros: 42_000,
        turns: 1,
        ..SessionUsageSummary::default()
    });
    let _ = apply_entry(&mut s.app, &ended);
    assert_eq!(s.app.sessions[0].usage.unwrap().cost_micros, 42_000);
}

#[test]
fn a_decided_approval_leaves_and_unknown_things_are_read_once() {
    let mut s = state();
    s.app.sessions = vec![session("ses_1", "t", "waiting_for_approval")];
    s.app.approvals = vec![approval_dto("ses_1", "apr_1", "run cargo test")];
    let mut decided = entry(3, FeedEntryKind::PermissionDecided, "ses_1", Some(2));
    decided.approval_id = Some("apr_1".parse().unwrap());
    let follow = apply_entry(&mut s.app, &decided);
    assert!(s.app.approvals.is_empty());
    assert!(follow.changed && !follow.approvals);
    let mut requested = entry(4, FeedEntryKind::PermissionRequested, "ses_1", Some(3));
    requested.approval_id = Some("apr_2".parse().unwrap());
    assert!(apply_entry(&mut s.app, &requested).approvals);
    let created = entry(5, FeedEntryKind::SessionCreated, "ses_9", None);
    let follow = apply_entries(&mut s.app, &[created]);
    assert!(follow.sessions, "an unknown session is read with the list");
    let mut prefs = entry(6, FeedEntryKind::Preferences, "ses_1", None);
    prefs.session_id = None;
    prefs.revision = Some(7);
    assert_eq!(apply_entry(&mut s.app, &prefs).preferences, Some(7));
}

#[test]
fn a_seen_marker_from_another_client_clears_the_failure() {
    let mut s = state();
    let mut failed = session("ses_1", "t", "failed");
    failed.last_event_sequence = 9;
    failed.attention = Some(Attention::Failed);
    s.app.sessions = vec![failed];
    let mut seen = entry(20, FeedEntryKind::Attention, "ses_1", None);
    seen.attention = Some(Attention::None);
    seen.seen_sequence = Some(9);
    let _ = apply_entry(&mut s.app, &seen);
    assert_eq!(s.app.sessions[0].attention, Some(Attention::None));
    assert_eq!(s.app.sessions[0].seen_sequence, Some(9));
    assert_eq!(rows(&s)[0].group, HubGroup::Failed);
}

#[test]
fn preference_edits_replay_on_a_newer_revision() {
    let mut prefs = HubPrefs::default();
    prefs.accept(HubPreferences::default(), 1, 0);
    prefs.edit(PrefEdit::Pin(sid("ses_1"), true));
    assert!(prefs.is_pinned(&sid("ses_1")));
    // Another client pinned ses_2 and folded idle meanwhile (revision 2);
    // our edit is replayed on top: both pins survive.
    let theirs = HubPreferences {
        pinned: vec![sid("ses_2")],
        collapsed_groups: vec!["idle".into()],
        ..HubPreferences::default()
    };
    prefs.accept(theirs, 2, 0);
    assert_eq!(prefs.current.pinned, vec![sid("ses_2"), sid("ses_1")]);
    assert!(prefs.is_collapsed(HubGroup::Idle));
    assert!(prefs.unsaved());
    // The server accepted the set with our one edit: nothing is left.
    let accepted = prefs.current.clone();
    prefs.accept(accepted, 3, 1);
    assert!(!prefs.unsaved());
    assert_eq!(prefs.revision, 3);
}

#[test]
fn manual_order_and_pin_order_sort_their_groups() {
    let mut s = state();
    s.app.sessions = vec![
        session("ses_1", "a", "completed"),
        session("ses_2", "b", "completed"),
        session("ses_3", "c", "completed"),
    ];
    for session in &mut s.app.sessions {
        session.attention = Some(Attention::None);
    }
    s.ui.hub
        .prefs
        .edit(PrefEdit::Order(vec![sid("ses_3"), sid("ses_1")]));
    let order: Vec<String> = rows(&s).iter().map(|r| r.session.id.to_string()).collect();
    assert_eq!(order[..2], ["ses_3".to_owned(), "ses_1".to_owned()]);
    s.ui.hub.toggle_pin(&sid("ses_1"));
    s.ui.hub.toggle_pin(&sid("ses_2"));
    s.ui.hub
        .prefs
        .edit(PrefEdit::PinOrder(vec![sid("ses_2"), sid("ses_1")]));
    let pinned: Vec<String> = rows(&s)
        .iter()
        .filter(|r| r.group == HubGroup::Pinned)
        .map(|r| r.session.id.to_string())
        .collect();
    assert_eq!(pinned, ["ses_2", "ses_1"]);
}

#[test]
fn feed_mode_says_when_lists_need_no_polling() {
    let mut feed = HubFeed::default();
    assert!(!feed.keeps_current());
    feed.mode = FeedMode::Push;
    feed.generation = Some(crate::client::RequestId(1));
    assert!(!feed.keeps_current(), "not before the replay finished");
    feed.live = true;
    assert!(feed.keeps_current());
    feed.mode = FeedMode::Legacy;
    assert!(!feed.keeps_current());
}

#[test]
fn the_workspace_scope_matches_whole_path_components() {
    assert!(under_path("/src/app", "/src/app"));
    assert!(under_path("/src/app/web", "/src/app/"));
    assert!(!under_path("/src/application", "/src/app"));
    let mut s = state();
    let workspace = |id: &str, dir: &str| -> craft_protocol::dto::Workspace {
        serde_json::from_value(serde_json::json!({
            "id": id, "project_id": "prj_1", "name": id, "kind": "local",
            "working_directory": dir, "created_at": "2026-12-01T10:00:00Z",
            "updated_at": "2026-12-01T10:00:00Z",
        }))
        .unwrap()
    };
    s.app.workspaces = vec![
        workspace("wks_1", "/src/app/web"),
        workspace("wks_2", "/other"),
    ];
    let mut inside = session("ses_1", "in", "running");
    inside.workspace_id = Some("wks_1".parse().unwrap());
    let mut outside = session("ses_2", "out", "running");
    outside.workspace_id = Some("wks_2".parse().unwrap());
    s.app.sessions = vec![inside, outside, session("ses_3", "none", "running")];
    assert_eq!(rows(&s).len(), 3);
    s.ui.hub.workspace_prefix = Some("/src/app".into());
    let ids: Vec<String> = rows(&s).iter().map(|r| r.session.id.to_string()).collect();
    assert_eq!(ids, ["ses_1"]);
}

#[test]
fn wait_time_counts_from_the_start_of_the_wait() {
    let mut s = state();
    let mut waiting = session("ses_1", "t", "waiting_for_input");
    waiting.created_at = now() - chrono::Duration::hours(2);
    waiting.updated_at = now();
    waiting.activity = Some(SessionActivity {
        kind: ActivityKind::WaitingForInput,
        text: "waiting for input".into(),
        at: now() - chrono::Duration::minutes(3),
    });
    s.app.sessions = vec![waiting];
    let rows = rows(&s);
    assert_eq!(age_label(&rows[0], now()).unwrap().text, "3m");
}
