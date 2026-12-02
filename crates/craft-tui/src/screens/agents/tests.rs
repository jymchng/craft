//! Tests of the agent hub: the `←` flow, every hub action through the
//! dispatcher, polling only while visible, the animation budget and
//! snapshots at the four reference sizes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration as StdDuration;

use chrono::Duration;
use craft_protocol::dto::{Attachment, ExecutionMode, Session, SessionStatus};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use insta::assert_snapshot;
use serde_json::json;

use crate::actions::{ClientAction, TuiAction};
use crate::animation::{self, AnimationMode, Motion};
use crate::client::{ClientRequest, HistoryPage, Opened, ResponseData, SessionOp};
use crate::events::{ErrorClass, FailureKind, InputEvent, TerminalEvent, TuiEvent, TuiFailure};
use crate::navigation::routes;
use crate::state::Dialog;
use crate::state::hub::{HubGroup, HubKey, HubOrigin, MAX_ANIMATED_ROWS};
use crate::testing::fixtures::{Harness, SES, approval_dto, now, session, sid, snapshot, turn_dto};
use crate::testing::{alt, char_key, ctrl, key, typed};

fn shift(code: KeyCode) -> TuiEvent {
    TuiEvent::Input(InputEvent::Key(KeyEvent::new(code, KeyModifiers::SHIFT)))
}

fn row(id: &str, title: &str, status: &str, minutes: i64) -> Session {
    let mut s = session(id, title, status);
    s.created_at = now() - Duration::minutes(minutes);
    s.updated_at = s.created_at;
    s
}

/// Answers every pending `ListSessions` with `sessions`.
fn list(h: &mut Harness, sessions: &[Session]) {
    while let Some((id, _)) = h.take_request(|r| matches!(r, ClientRequest::ListSessions)) {
        h.respond(id, ResponseData::Sessions(sessions.to_vec()));
    }
}

/// Answers every pending read: the list with `sessions`, everything else
/// empty, so that no request stays in flight.
fn settle(h: &mut Harness, sessions: &[Session]) {
    list(h, sessions);
    let settled = |r: &ClientRequest| {
        matches!(
            r,
            ClientRequest::ListApprovals
                | ClientRequest::ListSessionApprovals { .. }
                | ClientRequest::ListWorkspaces
                | ClientRequest::PeekTranscript { .. }
        )
    };
    while let Some((id, request)) = h.take_request(settled) {
        let data = match request {
            ClientRequest::ListSessions => ResponseData::Sessions(sessions.to_vec()),
            ClientRequest::ListWorkspaces => ResponseData::Workspaces(Vec::new()),
            ClientRequest::PeekTranscript { .. } => ResponseData::History(HistoryPage {
                entries: Vec::new(),
                has_more_before: false,
                cursor: None,
            }),
            _ => ResponseData::Approvals(Vec::new()),
        };
        h.respond(id, data);
    }
}

fn board() -> Vec<Session> {
    let mut running = row("ses_10", "Fix flaky checkout test", "running", 4);
    running.attached_clients = 2;
    running.execution_mode = ExecutionMode::Background;
    let mut waiting = row(
        "ses_11",
        "Migrate billing schema",
        "waiting_for_approval",
        9,
    );
    waiting.updated_at = now() - Duration::minutes(2);
    let mut done = row("ses_12", "Release notes draft", "completed", 130);
    done.completed_at = Some(done.created_at + Duration::seconds(95));
    let mut failed = row("ses_13", "Bump the toolchain", "failed", 30);
    failed.completed_at = Some(failed.created_at + Duration::minutes(3));
    vec![
        running,
        waiting,
        done,
        failed,
        row("ses_14", "Empty session", "created", 1),
    ]
}

/// A harness on the hub (entered directly) showing `sessions`.
fn hub_with(sessions: &[Session]) -> Harness {
    let mut h = Harness::new();
    h.event(TuiEvent::Terminal(TerminalEvent::Resize(80, 24)));
    h.action(TuiAction::navigate(routes::AGENTS));
    settle(&mut h, sessions);
    h.effects.clear();
    h
}

fn screen_at(h: &mut Harness, width: u16, height: u16) -> String {
    h.event(TuiEvent::Terminal(TerminalEvent::Resize(width, height)));
    h.screen(width, height)
}

fn selected(h: &Harness) -> Option<HubKey> {
    h.state.ui.hub.selected.clone()
}

fn select_row(h: &mut Harness, id: &str) {
    h.state.ui.hub.selected = Some(HubKey::Row(sid(id)));
}

/// Opens `SES` with an attachment, as a real open does.
fn open_attached(h: &mut Harness) {
    h.action(TuiAction::open_session(routes::CONVERSATION, sid(SES)));
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::OpenSession { .. }))
        .unwrap();
    let attachment: Attachment = serde_json::from_value(json!({
        "id": "att_1", "session_id": SES, "client_id": "cli_1", "access_level": "owner",
        "last_acknowledged_sequence": 0, "connected_at": "2026-12-01T10:00:00Z",
        "last_seen_at": "2026-12-01T10:00:00Z"
    }))
    .unwrap();
    let mut s = session(SES, "Fix the bug", "running");
    s.last_event_sequence = 4;
    h.respond(
        id,
        ResponseData::Opened(Box::new(Opened {
            snapshot: snapshot(s, 4),
            attachment: Some(attachment),
            live: true,
        })),
    );
}

// ----- the Left flow ----------------------------------------------------------------------------

#[test]
fn left_twice_on_an_empty_composer_detaches_and_shows_the_hub() {
    let mut h = Harness::new();
    open_attached(&mut h);
    h.effects.clear();
    h.event(key(KeyCode::Left));
    assert_eq!(h.route(), routes::CONVERSATION);
    assert!(h.state.ui.hub.left_armed.is_some());
    assert!(h.screen(80, 24).contains("again for the agent list"));
    h.event(key(KeyCode::Left));
    assert_eq!(h.route(), routes::AGENTS);
    assert!(h.state.view().is_none(), "the session is closed locally");
    let detach = h.take_request(|r| {
        matches!(r, ClientRequest::SessionOp { op: SessionOp::Detach, session_id } if session_id.as_str() == SES)
    });
    assert!(detach.is_some(), "session.detach is sent");
    assert!(
        h.effects
            .iter()
            .any(|e| matches!(e, crate::actions::Effect::Unsubscribe(s) if s.as_str() == SES)),
        "the subscription is closed"
    );
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ListSessions))
            .is_some()
    );
    let hub = &h.state.ui.hub;
    assert_eq!(hub.origin, HubOrigin::Conversation);
    assert_eq!(hub.came_from, Some(sid(SES)));
    assert_eq!(hub.selected, Some(HubKey::Row(sid(SES))));
    // Nothing was stopped: no interrupt, cancel or archive.
    assert!(h.requests().iter().all(|(_, r)| !matches!(
        r,
        ClientRequest::SessionOp {
            op: SessionOp::Interrupt | SessionOp::Cancel | SessionOp::Archive,
            ..
        }
    )));
}

#[test]
fn left_with_text_only_moves_the_cursor() {
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("ab"));
    h.event(key(KeyCode::Left));
    h.event(key(KeyCode::Left));
    assert_eq!(h.route(), routes::CONVERSATION);
    assert_eq!(h.state.ui.conversation.composer.cursor(), (0, 0));
    assert!(h.state.ui.hub.left_armed.is_none());
}

#[test]
fn the_left_window_expires_and_other_keys_cancel_it() {
    let mut h = Harness::new();
    h.open_default();
    h.event(key(KeyCode::Left));
    h.event(TuiEvent::Timer(now() + Duration::seconds(4)));
    h.event(key(KeyCode::Left));
    assert_eq!(h.route(), routes::CONVERSATION, "the window had expired");
    h.event(key(KeyCode::End));
    assert!(h.state.ui.hub.left_armed.is_none());
    assert!(
        !h.screen(80, 24).contains("again for the agent list"),
        "the hint goes with the arming"
    );
    h.event(key(KeyCode::Left));
    assert_eq!(h.route(), routes::CONVERSATION);
    // Within the window: leaves.
    h.event(TuiEvent::Timer(now() + Duration::seconds(6)));
    h.event(key(KeyCode::Left));
    assert_eq!(h.route(), routes::AGENTS);
}

#[test]
fn left_can_be_turned_off() {
    let mut h = Harness::new();
    h.open_default();
    h.state.ui.prefs.left_opens_hub = false;
    h.event(key(KeyCode::Left));
    h.event(key(KeyCode::Left));
    assert_eq!(h.route(), routes::CONVERSATION);
}

#[test]
fn a_round_trip_restores_draft_cursor_and_scroll() {
    let mut h = Harness::new();
    open_attached(&mut h);
    h.events(typed("half written"));
    h.event(key(KeyCode::Left));
    h.state.ui.conversation.scroll = 7;
    h.state.ui.conversation.scroll_total = 40;
    // The palette's "Agent hub" command leaves with a draft in place.
    h.action(ClientAction::LeaveToHub);
    assert_eq!(h.route(), routes::AGENTS);
    assert!(h.state.ui.conversation.composer.is_empty());
    let mut listed = session(SES, "Fix the bug", "running");
    listed.last_event_sequence = 4;
    list(&mut h, &[listed.clone()]);
    // Enter on the selected (came-from) row attaches again.
    h.event(key(KeyCode::Enter));
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::OpenSession { .. }))
        .expect("the row is opened");
    assert!(matches!(
        request,
        ClientRequest::OpenSession {
            attach: true,
            subscribe: true,
            ..
        }
    ));
    h.respond(
        id,
        ResponseData::Opened(Box::new(Opened {
            snapshot: snapshot(listed, 4),
            attachment: None,
            live: true,
        })),
    );
    assert_eq!(h.route(), routes::CONVERSATION);
    assert_eq!(h.composer(), "half written");
    assert_eq!(h.state.ui.conversation.composer.cursor(), (0, 11));
    assert_eq!(h.state.ui.conversation.scroll, 7);
}

#[test]
fn esc_in_the_hub_returns_to_the_conversation_it_came_from() {
    let mut h = Harness::new();
    open_attached(&mut h);
    h.event(key(KeyCode::Left));
    h.event(key(KeyCode::Left));
    h.effects.clear();
    h.event(key(KeyCode::Esc));
    assert_eq!(h.route(), routes::CONVERSATION);
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::OpenSession { session_id, .. } if session_id.as_str() == SES))
            .is_some()
    );
}

#[test]
fn esc_at_the_root_of_a_direct_hub_leaves() {
    let mut h = hub_with(&board());
    // The ladder: peek, filter, input, then leave.
    h.event(char_key(' '));
    assert!(h.state.ui.hub.peek);
    h.event(key(KeyCode::Esc));
    assert!(!h.state.ui.hub.peek);
    h.events(typed("draft"));
    h.event(key(KeyCode::Esc));
    assert!(h.state.ui.hub.input.is_empty());
    assert!(!h.state.should_quit);
    h.event(key(KeyCode::Esc));
    assert!(h.state.should_quit);
}

// ----- list navigation -------------------------------------------------------------------------

#[test]
fn selection_moves_over_rows_and_headers_and_jumps_between_groups() {
    let mut h = hub_with(&board());
    // The first row is selected by default (needs you comes first).
    assert_eq!(
        h.screen(80, 24).lines().filter(|l| l.contains('▶')).count(),
        1
    );
    h.event(key(KeyCode::Home));
    assert_eq!(selected(&h), Some(HubKey::Header(HubGroup::NeedsYou)));
    h.event(key(KeyCode::Down));
    assert_eq!(selected(&h), Some(HubKey::Row(sid("ses_11"))));
    h.event(alt(KeyCode::Down));
    assert_eq!(selected(&h), Some(HubKey::Header(HubGroup::Running)));
    h.event(alt(KeyCode::Down));
    h.event(alt(KeyCode::Down));
    h.event(alt(KeyCode::Down));
    assert_eq!(selected(&h), Some(HubKey::Header(HubGroup::Idle)));
    h.event(alt(KeyCode::Up));
    assert_eq!(selected(&h), Some(HubKey::Header(HubGroup::Failed)));
    h.event(key(KeyCode::End));
    assert_eq!(selected(&h), Some(HubKey::Row(sid("ses_12"))));
    h.event(key(KeyCode::PageUp));
    assert_eq!(selected(&h), Some(HubKey::Header(HubGroup::NeedsYou)));
    h.event(key(KeyCode::PageDown));
    assert!(matches!(selected(&h), Some(HubKey::Row(_))));
}

#[test]
fn enter_on_a_header_folds_the_group() {
    let mut h = hub_with(&board());
    h.state.ui.hub.selected = Some(HubKey::Header(HubGroup::Idle));
    h.event(key(KeyCode::Enter));
    assert!(h.state.ui.hub.is_collapsed(HubGroup::Idle));
    let screen = h.screen(80, 24);
    assert!(screen.contains("Idle 2 (folded"), "{screen}");
    assert!(!screen.contains("Release notes draft"));
    h.event(key(KeyCode::Enter));
    assert!(!h.state.ui.hub.is_collapsed(HubGroup::Idle));
}

#[test]
fn enter_or_right_on_a_row_opens_it() {
    let mut h = hub_with(&board());
    select_row(&mut h, "ses_10");
    h.event(key(KeyCode::Right));
    assert_eq!(h.route(), routes::CONVERSATION);
    assert!(h.take_request(|r| matches!(r, ClientRequest::OpenSession { session_id, .. } if session_id.as_str() == "ses_10")).is_some());
}

#[test]
fn printable_keys_are_text_and_list_keys_act_only_on_an_empty_input() {
    let mut h = hub_with(&board());
    h.events(typed("fix it?"));
    h.event(char_key(' '));
    assert_eq!(h.state.ui.hub.input.text(), "fix it? ");
    assert!(!h.state.ui.hub.peek);
    h.event(key(KeyCode::Home));
    assert_eq!(h.state.ui.hub.input.cursor(), (0, 0));
    h.event(key(KeyCode::Right));
    assert_eq!(h.route(), routes::AGENTS, "Right moves the cursor");
    assert_eq!(h.state.ui.hub.input.cursor(), (0, 1));
}

#[test]
fn find_filters_the_loaded_rows() {
    let mut h = hub_with(&board());
    h.event(ctrl(KeyCode::Char('f')));
    h.events(typed("billing"));
    let screen = h.screen(80, 24);
    assert!(screen.contains("Migrate billing schema"));
    assert!(!screen.contains("Release notes draft"));
    assert!(screen.contains("filter: billing"));
    h.event(key(KeyCode::Enter));
    assert!(!h.state.ui.hub.filtering);
    assert_eq!(h.state.ui.hub.filter, "billing");
    h.event(key(KeyCode::Esc));
    assert!(h.state.ui.hub.filter.is_empty());
}

#[test]
fn pins_are_client_local_and_come_first() {
    let mut h = hub_with(&board());
    select_row(&mut h, "ses_12");
    h.event(alt(KeyCode::Char('p')));
    assert!(h.state.ui.hub.is_pinned(&sid("ses_12")));
    let rows = crate::state::hub::rows(&h.state);
    assert_eq!(rows[0].session.id.as_str(), "ses_12");
    assert_eq!(rows[0].group, HubGroup::Pinned);
    assert!(h.requests().is_empty(), "pinning sends nothing");
    h.event(alt(KeyCode::Char('p')));
    assert!(!h.state.ui.hub.is_pinned(&sid("ses_12")));
}

#[test]
fn tab_lists_child_sessions_under_their_parent() {
    let mut sessions = board();
    let mut child = row("ses_20", "Subagent: write tests", "running", 2);
    child.parent_session_id = Some(sid("ses_10"));
    sessions.push(child);
    let mut h = hub_with(&sessions);
    assert!(!h.screen(80, 24).contains("Subagent"));
    select_row(&mut h, "ses_10");
    h.event(key(KeyCode::Tab));
    assert!(h.screen(80, 24).contains("Subagent"));
}

// ----- actions ---------------------------------------------------------------------------------

#[test]
fn dispatch_creates_a_background_session_then_starts_its_turn() {
    let mut h = hub_with(&board());
    h.state.ui.hub.workspace = Some("wks_1".parse().unwrap());
    h.events(typed("Add retries to the uploader\nsecond line"));
    // `\n` is Enter: the text so far is dispatched.
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::DispatchSession { .. }))
        .expect("session.create");
    let ClientRequest::DispatchSession { params, text, key } = request else {
        unreachable!()
    };
    assert_eq!(text, "Add retries to the uploader");
    assert_eq!(params.title.as_deref(), Some("Add retries to the uploader"));
    assert_eq!(params.execution_mode, Some(ExecutionMode::Background));
    assert_eq!(
        params
            .workspace_id
            .as_ref()
            .map(ToString::to_string)
            .as_deref(),
        Some("wks_1")
    );
    assert_eq!(h.route(), routes::AGENTS, "the hub stays");
    let created = row("ses_30", "Add retries to the uploader", "created", 0);
    h.respond(id, ResponseData::Session(Box::new(created)));
    assert_eq!(selected(&h), Some(HubKey::Row(sid("ses_30"))));
    let rows = crate::state::hub::rows(&h.state);
    let new = rows
        .iter()
        .find(|r| r.session.id.as_str() == "ses_30")
        .unwrap();
    assert_eq!(new.group, HubGroup::Running, "the row appears as starting");
    assert!(h.screen(80, 24).contains("starting"));
    let (turn_id, turn) = h
        .take_request(|r| matches!(r, ClientRequest::DispatchTurn { .. }))
        .expect("turn.start");
    assert!(matches!(turn, ClientRequest::DispatchTurn { key: k, .. } if k == key));
    h.effects.clear();
    h.respond(
        turn_id,
        ResponseData::Turn(Box::new(turn_dto("ses_30", "trn_1", 1, "running"))),
    );
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ListSessions))
            .is_some(),
        "the row is refreshed at once"
    );
}

#[test]
fn a_failed_first_turn_keeps_the_text() {
    let mut h = hub_with(&board());
    h.events(typed("Write the changelog\n"));
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::DispatchSession { .. }))
        .unwrap();
    h.respond(
        id,
        ResponseData::Session(Box::new(row("ses_31", "Write the changelog", "created", 0))),
    );
    let (turn, _) = h
        .take_request(|r| matches!(r, ClientRequest::DispatchTurn { .. }))
        .unwrap();
    h.fail(
        turn,
        TuiFailure::new(ErrorClass::Application, FailureKind::Other, "no provider"),
    );
    assert_eq!(h.state.ui.hub.input.text(), "Write the changelog");
    assert!(!h.state.ui.hub.starting.contains(&sid("ses_31")));
    assert!(h.last_notice().contains("did not start"));
}

#[test]
fn short_input_is_not_dispatched() {
    let mut h = hub_with(&board());
    h.events(typed("ok\n"));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::DispatchSession { .. }))
            .is_none()
    );
    assert_eq!(h.state.ui.hub.input.text(), "ok");
    assert!(h.last_notice().contains("Too short"));
}

#[test]
fn a_slash_line_in_the_hub_runs_the_command() {
    let mut h = hub_with(&board());
    h.events(typed("/help\n"));
    assert_eq!(h.route(), routes::HELP);
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::DispatchSession { .. }))
            .is_none()
    );
}

#[test]
fn rename_edits_the_title_in_place() {
    let mut sessions = board();
    sessions[2].revision = 7;
    let mut h = hub_with(&sessions);
    select_row(&mut h, "ses_12");
    h.event(alt(KeyCode::Char('r')));
    assert!(h.screen(80, 24).contains("rename: Release notes draft"));
    for _ in 0.."draft".len() {
        h.event(key(KeyCode::Backspace));
    }
    h.events(typed("v2"));
    h.event(key(KeyCode::Enter));
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::RenameSession { .. }))
        .expect("session.update");
    assert_eq!(
        request,
        ClientRequest::RenameSession {
            session_id: sid("ses_12"),
            title: "Release notes v2".to_owned(),
            expected_revision: Some(7),
        }
    );
    let mut renamed = sessions[2].clone();
    renamed.title = "Release notes v2".to_owned();
    h.respond(id, ResponseData::Session(Box::new(renamed)));
    assert!(h.screen(80, 24).contains("Release notes v2"));
    // Esc cancels an edit.
    h.event(alt(KeyCode::Char('r')));
    h.event(key(KeyCode::Esc));
    assert!(h.state.ui.hub.rename.is_none());
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::RenameSession { .. }))
            .is_none()
    );
}

#[test]
fn stop_interrupts_first_and_archives_on_the_second_press_after_confirming() {
    let mut h = hub_with(&board());
    select_row(&mut h, "ses_10");
    h.event(alt(KeyCode::Char('x')));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::SessionOp { op: SessionOp::Interrupt, session_id } if session_id.as_str() == "ses_10"))
            .is_some()
    );
    assert!(h.state.ui.overlays.dialog.is_none());
    h.event(alt(KeyCode::Char('x')));
    assert!(matches!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Confirm { .. })
    ));
    h.event(char_key('y'));
    assert!(
        h.take_request(|r| matches!(
            r,
            ClientRequest::SessionOp {
                op: SessionOp::Archive,
                ..
            }
        ))
        .is_some()
    );
}

#[test]
fn the_stop_window_expires() {
    let mut h = hub_with(&board());
    select_row(&mut h, "ses_10");
    h.event(alt(KeyCode::Char('x')));
    h.event(TuiEvent::Timer(now() + Duration::seconds(3)));
    assert!(h.state.ui.hub.stop_armed.is_none());
    h.effects.clear();
    h.event(alt(KeyCode::Char('x')));
    assert!(h.state.ui.overlays.dialog.is_none(), "a new first press");
}

#[test]
fn stop_on_an_idle_row_asks_before_archiving() {
    let mut h = hub_with(&board());
    select_row(&mut h, "ses_12");
    h.event(alt(KeyCode::Char('x')));
    assert!(matches!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Confirm { .. })
    ));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::SessionOp { .. }))
            .is_none()
    );
    h.event(key(KeyCode::Esc));
    assert!(h.state.ui.overlays.dialog.is_none());
}

// ----- peek and approvals ------------------------------------------------------------------------

fn with_approval(sessions: &[Session]) -> Harness {
    let mut h = hub_with(sessions);
    h.action(ClientAction::HubPoll);
    list(&mut h, sessions);
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::ListSessionApprovals { .. }))
        .expect("approvals of the waiting session are listed");
    let mut approval = approval_dto("ses_11", "apr_1", "run psql -f migrate.sql");
    approval.request_payload_summary = Some(json!({"command": "psql -f migrate.sql"}));
    h.respond(id, ResponseData::Approvals(vec![approval]));
    h.effects.clear();
    h
}

#[test]
fn approvals_are_listed_per_waiting_session() {
    let mut h = hub_with(&board());
    h.action(ClientAction::HubPoll);
    list(&mut h, &board());
    let requests: Vec<_> = h
        .requests()
        .into_iter()
        .filter_map(|(_, r)| match r {
            ClientRequest::ListSessionApprovals { session_id } => Some(session_id.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(requests, ["ses_11"]);
}

#[test]
fn peek_shows_the_transcript_and_follows_the_selection() {
    let mut h = hub_with(&board());
    select_row(&mut h, "ses_10");
    h.event(char_key(' '));
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::PeekTranscript { session_id } if session_id.as_str() == "ses_10"))
        .expect("transcript.get latest");
    let entry = serde_json::from_value(json!({
        "id": "msg_1", "session_id": "ses_10", "kind": "assistant_message", "state": "finalized",
        "sequence": 3, "updated_sequence": 3, "created_at": "2026-12-01T10:00:00Z",
        "fallback_text": "The flaky test raced the token refresh."
    }))
    .unwrap();
    h.respond(
        id,
        ResponseData::History(HistoryPage {
            entries: vec![entry],
            has_more_before: false,
            cursor: None,
        }),
    );
    let screen = screen_at(&mut h, 80, 24);
    assert!(screen.contains("raced the token refresh"), "{screen}");
    h.event(key(KeyCode::Down));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::PeekTranscript { .. }))
            .is_some()
    );
}

#[test]
fn peek_on_a_waiting_row_opens_the_approval_prompt_and_deciding_refreshes_the_row() {
    let mut h = with_approval(&board());
    select_row(&mut h, "ses_11");
    h.event(char_key(' '));
    assert!(
        matches!(&h.state.ui.overlays.dialog, Some(Dialog::Approval(id)) if id.as_str() == "apr_1")
    );
    let screen = screen_at(&mut h, 80, 24);
    assert!(screen.contains("psql -f migrate.sql"), "{screen}");
    assert!(screen.contains("HIGH RISK"));
    // High risk: a digit only moves the focus (the two-step rule).
    h.event(char_key('1'));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::DecideApproval { .. }))
            .is_none()
    );
    h.event(key(KeyCode::Enter));
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::DecideApproval { .. }))
        .expect("permission.approve");
    assert!(matches!(
        request,
        ClientRequest::DecideApproval {
            decision: craft_protocol::dto::DecisionKind::Approve,
            ..
        }
    ));
    let mut decided = approval_dto("ses_11", "apr_1", "run psql -f migrate.sql");
    decided.status = craft_protocol::dto::ApprovalStatus::Approved;
    h.respond(id, ResponseData::Approval(Box::new(decided)));
    assert!(h.state.ui.overlays.dialog.is_none());
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ListSessions))
            .is_some(),
        "the row is refreshed at once"
    );
}

#[test]
fn approving_a_request_that_does_not_fit_is_refused_but_rejecting_works() {
    let mut h = hub_with(&board());
    h.event(TuiEvent::Terminal(TerminalEvent::Resize(60, 20)));
    h.action(ClientAction::HubPoll);
    list(&mut h, &board());
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::ListSessionApprovals { .. }))
        .unwrap();
    let mut approval = approval_dto("ses_11", "apr_1", "run a long migration");
    let script: Vec<String> = (0..40)
        .map(|n| format!("ALTER TABLE t{n} ADD COLUMN c{n} int;"))
        .collect();
    approval.request_payload_summary = Some(json!({"command": script.join("\n")}));
    h.respond(id, ResponseData::Approvals(vec![approval]));
    select_row(&mut h, "ses_11");
    h.event(char_key(' '));
    assert!(matches!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Approval(_))
    ));
    h.event(char_key('a'));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::DecideApproval { .. }))
            .is_none()
    );
    assert!(h.last_notice().contains("does not fit"));
    h.event(char_key('r'));
    assert!(
        h.take_request(|r| matches!(
            r,
            ClientRequest::DecideApproval {
                decision: craft_protocol::dto::DecisionKind::Reject,
                ..
            }
        ))
        .is_some()
    );
}

#[test]
fn a_decision_made_elsewhere_leaves_needs_you_on_the_next_poll() {
    let mut h = with_approval(&board());
    let groups = |h: &Harness| -> Vec<(String, HubGroup)> {
        crate::state::hub::rows(&h.state)
            .iter()
            .map(|r| (r.session.id.to_string(), r.group))
            .collect()
    };
    assert!(groups(&h).contains(&("ses_11".to_owned(), HubGroup::NeedsYou)));
    let mut after = board();
    after[1].status = SessionStatus::Running;
    h.action(ClientAction::HubPoll);
    list(&mut h, &after);
    assert!(groups(&h).contains(&("ses_11".to_owned(), HubGroup::Running)));
    assert!(h.state.app.approvals.is_empty());
}

// ----- polling, paints and animation -----------------------------------------------------------

fn count(h: &Harness, predicate: impl Fn(&ClientRequest) -> bool) -> usize {
    h.requests().iter().filter(|(_, r)| predicate(r)).count()
}

#[test]
fn polling_runs_only_while_the_hub_is_visible() {
    let mut h = Harness::new();
    h.state.ui.prefs.refresh_secs = 3_600;
    // The general refresh (start-up) is answered; it is not the hub's.
    h.event(TuiEvent::Timer(now()));
    settle(&mut h, &board());
    h.effects.clear();
    // Hidden: a minute of ticks sends nothing.
    for step in 1..=240 {
        h.event(TuiEvent::Timer(now() + Duration::milliseconds(250 * step)));
    }
    assert!(h.requests().is_empty(), "{:?}", h.requests());
    assert!(h.state.ui.hub.last_poll.is_none());
    // Visible: one list every two seconds (answered, so none is in flight).
    h.action(TuiAction::navigate(routes::AGENTS));
    let start = now() + Duration::seconds(60);
    let mut polls = 0;
    for step in 0..=40 {
        h.event(TuiEvent::Timer(start + Duration::milliseconds(250 * step)));
        while let Some((id, _)) = h.take_request(|r| matches!(r, ClientRequest::ListSessions)) {
            polls += 1;
            h.respond(id, ResponseData::Sessions(board()));
        }
        settle(&mut h, &board());
    }
    assert!((5..=7).contains(&polls), "{polls} polls in 10 s");
    // Hidden again (an opened conversation): polling stops.
    h.state.ui.navigation.go(routes::CONVERSATION.into());
    h.effects.clear();
    for step in 1..=80 {
        h.event(TuiEvent::Timer(
            start + Duration::seconds(10) + Duration::milliseconds(250 * step),
        ));
    }
    assert_eq!(
        count(&h, |r| matches!(
            r,
            ClientRequest::ListSessions | ClientRequest::ListSessionApprovals { .. }
        )),
        0
    );
}

#[test]
fn an_unchanged_poll_paints_nothing() {
    let mut h = hub_with(&board());
    h.state.ui.redraw = false;
    h.action(ClientAction::HubPoll);
    h.state.ui.redraw = false;
    list(&mut h, &board());
    assert!(!h.state.ui.redraw, "an identical list is not news");
    let mut changed = board();
    changed[0].status = SessionStatus::Completed;
    h.action(ClientAction::HubPoll);
    h.state.ui.redraw = false;
    list(&mut h, &changed);
    assert!(h.state.ui.redraw);
}

#[test]
fn ages_redraw_on_their_coarse_deadline_only() {
    let mut h = hub_with(&[row("ses_1", "Long job", "running", 0)]);
    h.state.ui.prefs.hub_refresh_secs = 60;
    h.state.ui.hub.last_poll = Some(now() + Duration::hours(1));
    h.state.ui.prefs.refresh_secs = 3_600;
    h.state.ui.last_refresh = Some(now() + Duration::hours(1));
    let mut redraws = 0;
    for step in 1..=16 {
        h.state.ui.redraw = false;
        h.event(TuiEvent::Timer(now() + Duration::milliseconds(250 * step)));
        redraws += usize::from(h.state.ui.redraw);
    }
    // Four seconds under a minute old: the label changes every 2 s.
    assert_eq!(redraws, 2);
    // A hub of finished rows never redraws for time.
    let mut done = row("ses_2", "Done", "completed", 5);
    done.completed_at = Some(now());
    let mut h = hub_with(&[done]);
    h.state.ui.hub.last_poll = Some(now() + Duration::hours(1));
    h.state.ui.last_refresh = Some(now() + Duration::hours(1));
    for step in 1..=40 {
        h.state.ui.redraw = false;
        h.event(TuiEvent::Timer(now() + Duration::milliseconds(250 * step)));
        assert!(!h.state.ui.redraw);
    }
}

fn fresh_runners(n: usize) -> Vec<Session> {
    (0..n)
        .map(|i| {
            let mut s = row(
                &format!("ses_{}", 100 + i),
                &format!("job {i}"),
                "running",
                1,
            );
            s.last_activity_at = Some(now() - Duration::seconds(1));
            s
        })
        .collect()
}

#[test]
fn an_idle_or_empty_hub_arms_no_animation_timer() {
    let h = hub_with(&[]);
    assert_eq!(animation::demand(&h.state), None);
    let h = hub_with(&board());
    assert_eq!(animation::demand(&h.state), None, "no fresh running row");
}

#[test]
fn running_rows_share_one_phase_and_at_most_twelve_move() {
    let mut h = hub_with(&fresh_runners(30));
    h.event(TuiEvent::Terminal(TerminalEvent::Resize(160, 50)));
    assert_eq!(animation::motions(&h.state), [Motion::HubRows]);
    assert_eq!(
        animation::demand(&h.state),
        Some(StdDuration::from_millis(160))
    );
    let moving = super::layout::animated(&h.state);
    assert_eq!(moving.len(), MAX_ANIMATED_ROWS);
    h.event(TuiEvent::Frame(StdDuration::from_millis(480)));
    let screen = h.screen(160, 50);
    let frame = h.state.ui.animation.specs.hub_spinner.unicode[3];
    let spinning = screen.lines().filter(|l| l.contains(frame)).count();
    assert_eq!(spinning, MAX_ANIMATED_ROWS, "{screen}");
    assert!(screen.contains('◐'), "the others are steady");
    // Activity older than five seconds stops the motion.
    h.event(TuiEvent::Timer(now() + Duration::seconds(6)));
    assert_eq!(animation::demand(&h.state), None);
}

#[test]
fn reduced_and_off_modes_do_not_animate_the_hub() {
    for (mode, glyph) in [(AnimationMode::Reduced, "•"), (AnimationMode::Off, "◐")] {
        let mut h = hub_with(&fresh_runners(3));
        h.state.ui.animation.mode = mode;
        assert_eq!(animation::demand(&h.state), None);
        let before = h.screen(80, 24);
        h.event(TuiEvent::Frame(StdDuration::from_millis(400)));
        assert_eq!(
            h.screen(80, 24),
            before,
            "{mode:?}: output is independent of the clock"
        );
        assert!(before.contains(glyph), "{mode:?}\n{before}");
    }
}

#[test]
fn a_waiting_row_has_a_steady_marker() {
    let h = with_approval(&board());
    let before = h.screen(80, 24);
    let line = before
        .lines()
        .find(|l| l.contains("Migrate billing"))
        .unwrap();
    assert!(line.contains('▲'), "{line}");
    assert!(line.contains("approval"));
    assert_eq!(animation::demand(&h.state), None);
}

// ----- snapshots ---------------------------------------------------------------------------------

const SIZES: [(u16, u16); 4] = [(60, 20), (80, 24), (120, 40), (160, 50)];

fn snap(name: &str, h: &mut Harness) {
    for (width, height) in SIZES {
        let screen = screen_at(h, width, height);
        assert_snapshot!(format!("{name}_{width}x{height}"), screen);
    }
}

#[test]
fn snapshot_hub_empty() {
    let mut h = hub_with(&[]);
    snap("hub_empty", &mut h);
}

#[test]
fn snapshot_hub_board() {
    let mut sessions = board();
    let mut many: Vec<Session> = (0..30)
        .map(|n| {
            let mut s = row(
                &format!("ses_{}", 200 + n),
                &format!("Old task {n}"),
                "completed",
                300 + n,
            );
            s.completed_at = Some(s.created_at + Duration::minutes(n));
            s
        })
        .collect();
    sessions.append(&mut many);
    let mut h = with_approval(&sessions);
    h.state.ui.hub.came_from = Some(sid("ses_10"));
    h.state.ui.hub.origin = HubOrigin::Conversation;
    snap("hub_board", &mut h);
}

#[test]
fn snapshot_hub_peek_with_a_pending_approval() {
    let mut h = with_approval(&board());
    select_row(&mut h, "ses_11");
    h.event(char_key(' '));
    snap("hub_peek_approval", &mut h);
}

#[test]
fn snapshot_hub_ascii_and_dispatch_input() {
    let mut h = with_approval(&board());
    h.state.ui.terminal.capabilities.unicode = false;
    h.events(typed("Add retries to the uploader"));
    let screen = screen_at(&mut h, 80, 24);
    assert_snapshot!("hub_ascii_input_80x24", screen);
}

#[test]
fn shift_left_still_reaches_the_editor() {
    // Only plain Left is bound; modified arrows keep their editor meaning.
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("abc"));
    h.event(shift(KeyCode::Left));
    assert_eq!(h.route(), routes::CONVERSATION);
}
