//! Tests of the hub derivation: groups, order, folding, ages and counts.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use chrono::Duration;
use craft_protocol::dto::{Session, SessionStatus};
use proptest::prelude::*;

use super::*;
use crate::navigation::{RouteId, routes};
use crate::state::{AppState, Caps, ClientState};
use crate::testing::fixtures::{approval_dto, now, session, sid};

const STATUSES: [&str; 10] = [
    "created",
    "queued",
    "running",
    "waiting_for_approval",
    "waiting_for_input",
    "interrupted",
    "recovering",
    "completed",
    "failed",
    "archived",
];

fn state() -> AppState {
    AppState::new(
        ClientState::new(Caps::all(), "t"),
        RouteId::from(routes::AGENTS),
        now(),
    )
}

fn with(id: &str, status: &str, minutes: i64) -> Session {
    let mut s = session(id, &format!("title {id}"), status);
    s.created_at = now() - Duration::minutes(minutes);
    s.updated_at = s.created_at;
    s
}

#[test]
fn every_status_has_a_group_and_archived_is_hidden() {
    for status in STATUSES {
        let s = session("ses_1", "t", status);
        let group = group_of(&s, 0, Some(0), false);
        assert_eq!(group.is_none(), status == "archived", "{status}");
    }
    let running = session("ses_1", "t", "running");
    assert_eq!(group_of(&running, 0, None, false), Some(HubGroup::Running));
    // Pending approvals put any live session in "needs you".
    assert_eq!(group_of(&running, 1, None, false), Some(HubGroup::NeedsYou));
    let waiting = session("ses_1", "t", "waiting_for_input");
    assert_eq!(group_of(&waiting, 0, None, false), Some(HubGroup::NeedsYou));
    // A dispatched session is running before its first turn is listed.
    let created = session("ses_1", "t", "created");
    assert_eq!(group_of(&created, 0, None, false), Some(HubGroup::Idle));
    assert_eq!(group_of(&created, 0, None, true), Some(HubGroup::Running));
}

#[test]
fn failures_need_you_until_seen() {
    let mut failed = session("ses_1", "t", "failed");
    failed.last_event_sequence = 9;
    assert_eq!(group_of(&failed, 0, None, false), Some(HubGroup::NeedsYou));
    assert_eq!(
        group_of(&failed, 0, Some(4), false),
        Some(HubGroup::NeedsYou)
    );
    assert_eq!(group_of(&failed, 0, Some(9), false), Some(HubGroup::Failed));
    let mut interrupted = session("ses_2", "t", "interrupted");
    interrupted.last_event_sequence = 3;
    assert_eq!(
        group_of(&interrupted, 0, Some(3), false),
        Some(HubGroup::Idle)
    );
    assert_eq!(
        group_of(&interrupted, 0, Some(1), false),
        Some(HubGroup::NeedsYou)
    );
}

#[test]
fn rows_are_grouped_and_ordered_by_stable_keys() {
    let mut s = state();
    s.app.sessions = vec![
        with("ses_1", "running", 5),
        with("ses_2", "completed", 50),
        with("ses_3", "running", 10),
        with("ses_4", "waiting_for_approval", 1),
        with("ses_5", "completed", 2),
    ];
    s.app.approvals = vec![approval_dto("ses_4", "apr_1", "run cargo test")];
    for session in &s.app.sessions {
        s.ui.hub.mark_seen(&session.id, 0);
    }
    s.ui.hub.toggle_pin(&sid("ses_2"));
    let ids: Vec<(HubGroup, String)> = rows(&s)
        .iter()
        .map(|r| (r.group, r.session.id.to_string()))
        .collect();
    assert_eq!(
        ids,
        [
            (HubGroup::Pinned, "ses_2".to_owned()),
            (HubGroup::NeedsYou, "ses_4".to_owned()),
            // Running: creation time, oldest first.
            (HubGroup::Running, "ses_3".to_owned()),
            (HubGroup::Running, "ses_1".to_owned()),
            (HubGroup::Idle, "ses_5".to_owned()),
        ]
    );
    // Output or activity does not move a running row.
    s.app.sessions[0].last_activity_at = Some(now());
    s.app.sessions[0].last_event_sequence = 99;
    let again: Vec<String> = rows(&s).iter().map(|r| r.session.id.to_string()).collect();
    assert_eq!(again, ["ses_2", "ses_4", "ses_3", "ses_1", "ses_5"]);
}

#[test]
fn children_are_listed_only_under_an_expanded_parent() {
    let mut s = state();
    let parent = with("ses_1", "running", 9);
    let mut quiet = with("ses_2", "running", 8);
    quiet.parent_session_id = Some(sid("ses_1"));
    let mut asking = with("ses_3", "waiting_for_approval", 7);
    asking.parent_session_id = Some(sid("ses_1"));
    s.app.sessions = vec![parent, quiet, asking];
    let ids = |s: &AppState| -> Vec<(String, u8)> {
        rows(s)
            .iter()
            .map(|r| (r.session.id.to_string(), r.depth))
            .collect()
    };
    // One row for the parent; the waiting child moves it into needs you.
    assert_eq!(ids(&s), [("ses_1".to_owned(), 0)]);
    let parent = &rows(&s)[0];
    assert_eq!(parent.children, 2);
    assert_eq!(parent.children_need_you, 1);
    assert_eq!(parent.group, HubGroup::NeedsYou);
    assert_eq!(parent.state_group, HubGroup::Running);
    s.ui.hub.expanded.insert(sid("ses_1"));
    assert_eq!(
        ids(&s),
        [
            ("ses_1".to_owned(), 0),
            ("ses_2".to_owned(), 1),
            ("ses_3".to_owned(), 1)
        ]
    );
}

#[test]
fn the_filter_matches_title_id_and_state_words() {
    let mut s = state();
    s.app.sessions = vec![with("ses_1", "running", 1), with("ses_2", "completed", 2)];
    s.app.sessions[0].title = "Fix the login test".to_owned();
    s.ui.hub.filter = "LOGIN".to_owned();
    assert_eq!(rows(&s).len(), 1);
    s.ui.hub.filter = "idle".to_owned();
    assert_eq!(rows(&s)[0].session.id.as_str(), "ses_2");
    s.ui.hub.filter = "ses_".to_owned();
    assert_eq!(rows(&s).len(), 2);
}

#[test]
fn idle_folds_into_more_and_priority_groups_stay_visible() {
    let mut s = state();
    s.app.sessions = (1..=20)
        .map(|n| {
            with(
                &format!("ses_{n}"),
                if n <= 3 { "running" } else { "completed" },
                n,
            )
        })
        .collect();
    let rows = rows(&s);
    let lines = plan(&rows, &s.ui.hub, 10, false);
    assert_eq!(lines.len(), 10);
    let running = lines
        .iter()
        .filter(|l| matches!(l, HubLine::Row(i) if rows[*i].group == HubGroup::Running))
        .count();
    assert_eq!(running, 3, "every running row is listed");
    assert!(matches!(lines.last(), Some(HubLine::More { hidden }) if *hidden == 17 - 4));
    // Unfolded: everything, the list scrolls.
    let mut hub = s.ui.hub.clone();
    hub.idle_unfolded = true;
    assert_eq!(plan(&rows, &hub, 10, false).len(), 2 + 20);
    // Folded groups keep their header only.
    hub.idle_unfolded = false;
    hub.toggle_collapsed(HubGroup::Idle);
    assert_eq!(plan(&rows, &hub, 10, false).len(), 1 + 3 + 1);
}

#[test]
fn the_empty_state_lists_the_main_groups() {
    let s = state();
    let lines = plan(&[], &s.ui.hub, 20, false);
    assert_eq!(
        lines,
        [
            HubLine::Header {
                group: HubGroup::NeedsYou,
                count: 0,
                collapsed: false
            },
            HubLine::Note(HubGroup::NeedsYou),
            HubLine::Header {
                group: HubGroup::Running,
                count: 0,
                collapsed: false
            },
            HubLine::Note(HubGroup::Running),
            HubLine::Header {
                group: HubGroup::Idle,
                count: 0,
                collapsed: false
            },
            HubLine::Note(HubGroup::Idle),
        ]
    );
    assert_eq!(plan(&[], &s.ui.hub, 20, true).len(), 2);
}

#[test]
fn ages_tick_coarsely_and_freeze_when_finished() {
    assert_eq!(format_age(0), "0s");
    assert_eq!(format_age(7), "6s");
    assert_eq!(format_age(59), "58s");
    assert_eq!(format_age(61), "1m");
    assert_eq!(format_age(3_599), "59m");
    assert_eq!(format_age(3_600 + 7 * 60), "1h 05m");
    let mut s = state();
    let mut done = with("ses_1", "completed", 30);
    done.completed_at = Some(done.created_at + Duration::seconds(95));
    s.app.sessions = vec![done, with("ses_2", "running", 3)];
    let rows = rows(&s);
    let finished = rows
        .iter()
        .find(|r| r.session.id.as_str() == "ses_1")
        .unwrap();
    let label = age_label(finished, now()).unwrap();
    assert_eq!(label.text, "1m");
    assert!(!label.ticking);
    assert_eq!(age_label(finished, now() + Duration::hours(3)), Some(label));
    let running = rows
        .iter()
        .find(|r| r.session.id.as_str() == "ses_2")
        .unwrap();
    assert_eq!(
        age_label(running, now()),
        Some(AgeLabel {
            text: "3m".to_owned(),
            ticking: true
        })
    );
}

#[test]
fn counts_line_omits_zeros() {
    let counts = HubCounts {
        needs_you: 2,
        running: 0,
        failed: 1,
        idle: 12,
    };
    assert_eq!(counts.line(" · "), "2 need you · 1 failed · 12 idle");
    assert_eq!(HubCounts::default().line(" · "), "nothing running");
    let idle = HubCounts {
        idle: 3,
        ..HubCounts::default()
    };
    assert_eq!(idle.line(" · "), "nothing running · 3 idle");
}

#[test]
fn freshness_and_the_animation_budget() {
    let mut s = state();
    s.app.sessions = (1..=20)
        .map(|n| {
            let mut session = with(&format!("ses_{n}"), "running", n);
            session.last_activity_at = Some(now() - Duration::seconds(1));
            session
        })
        .collect();
    s.app.sessions[0].last_activity_at = Some(now() - Duration::seconds(30));
    let rows = rows(&s);
    let lines = plan(&rows, &s.ui.hub, 40, false);
    let animated = animated_rows(&rows, &lines, 0..lines.len(), now());
    assert_eq!(animated.len(), MAX_ANIMATED_ROWS);
    assert!(
        !animated.contains(&sid("ses_1")),
        "a silent row does not spin"
    );
    // Only visible rows count.
    let animated = animated_rows(&rows, &lines, 0..4, now());
    assert_eq!(animated.len(), 3);
    // Nothing running: nothing animates.
    for session in &mut s.app.sessions {
        session.status = SessionStatus::Completed;
    }
    let rows = super::rows(&s);
    let lines = plan(&rows, &s.ui.hub, 40, false);
    assert!(animated_rows(&rows, &lines, 0..lines.len(), now()).is_empty());
}

#[test]
fn the_poll_interval_backs_off_and_slows_when_unfocused() {
    let mut hub = HubUi::default();
    assert_eq!(hub.poll_interval_secs(2, true), 2);
    assert_eq!(hub.poll_interval_secs(2, false), UNFOCUSED_POLL_SECS);
    hub.poll_failures = 2;
    assert_eq!(hub.poll_interval_secs(2, true), 8);
    hub.poll_failures = 9;
    assert_eq!(hub.poll_interval_secs(2, true), MAX_POLL_BACKOFF_SECS);
}

/// (status, last sequence, parent index, pending approvals, seen, pinned,
/// minutes since creation)
type Spec = (usize, u64, Option<usize>, usize, bool, bool, i64);

fn arbitrary_sessions() -> impl Strategy<Value = Vec<Spec>> {
    proptest::collection::vec(
        (
            0..STATUSES.len(),
            0u64..5,
            proptest::option::of(0usize..12),
            0usize..3,
            any::<bool>(),
            any::<bool>(),
            0i64..120,
        ),
        0..12,
    )
}

proptest! {
    /// Every listed root session lands in exactly one group, child sessions
    /// at most once, the groups are in order, and the order does not depend
    /// on the order the server listed the sessions in.
    #[test]
    fn every_session_lands_in_exactly_one_group(spec in arbitrary_sessions(), rotate in 0usize..12) {
        let mut s = state();
        let mut approvals = Vec::new();
        for (index, (status, sequence, parent, pending, seen, pinned, minutes)) in spec.iter().enumerate() {
            let id = format!("ses_{index}");
            let mut session = with(&id, STATUSES[*status], *minutes);
            session.last_event_sequence = *sequence;
            if let Some(parent) = parent.filter(|p| *p < index) {
                session.parent_session_id = Some(sid(&format!("ses_{parent}")));
            }
            if STATUSES[*status] != "archived" {
                for n in 0..*pending {
                    approvals.push(approval_dto(&id, &format!("apr_{index}_{n}"), "run"));
                }
            }
            if *seen {
                s.ui.hub.mark_seen(&session.id, *sequence);
            }
            if *pinned {
                s.ui.hub.toggle_pin(&session.id);
            }
            s.app.sessions.push(session);
        }
        s.app.approvals = approvals;
        let first: Vec<(SessionId, HubGroup)> =
            rows(&s).iter().map(|r| (r.session.id.clone(), r.group)).collect();
        let mut seen_ids: BTreeMap<SessionId, usize> = BTreeMap::new();
        for (id, _) in &first {
            *seen_ids.entry(id.clone()).or_default() += 1;
        }
        prop_assert!(seen_ids.values().all(|n| *n == 1), "a session is listed twice");
        let loaded: Vec<&SessionId> = s.app.sessions.iter()
            .filter(|x| x.status != SessionStatus::Archived)
            .map(|x| &x.id)
            .collect();
        for session in &s.app.sessions {
            let root = session.parent_session_id.as_ref().is_none_or(|p| !loaded.contains(&p));
            let listed = seen_ids.contains_key(&session.id);
            if session.status == SessionStatus::Archived {
                prop_assert!(!listed);
            } else if root {
                prop_assert!(listed, "root {} is missing", session.id);
            }
        }
        for pair in first.windows(2) {
            prop_assert!(pair[0].1 <= pair[1].1, "groups out of order");
        }
        for (id, group) in &first {
            prop_assert_eq!(*group == HubGroup::Pinned, s.ui.hub.is_pinned(id));
        }
        // The server's order does not matter.
        let len = s.app.sessions.len().max(1);
        s.app.sessions.rotate_left(rotate % len);
        let second: Vec<(SessionId, HubGroup)> =
            rows(&s).iter().map(|r| (r.session.id.clone(), r.group)).collect();
        prop_assert_eq!(first, second);
    }
}
