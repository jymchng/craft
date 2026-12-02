//! Dispatcher tests of the child-agent surfaces: data flow, footer focus,
//! viewing, stopping and messaging a child, the refresh policy and the
//! animation budget.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use chrono::Duration;
use crossterm::event::KeyCode;
use serde_json::{Value, json};

use crate::actions::{AppCommand, SubagentCommand};
use crate::animation;
use crate::client::{
    ClientRequest, MessageOutcome, MessageRoute, Opened, ResponseData, SubagentRequest,
    SubagentResponse,
};
use crate::events::{StreamEvent, TuiEvent, TuiFailure};
use crate::state::Dialog;
use crate::state::subagents::PanelFocus;
use crate::testing::fixtures::{Harness, SES, TS, event, now, session, sid, snapshot};
use crate::testing::subagent_snapshots::{child, with_children};
use crate::testing::{buffer_text, char_key, key, render_buffer, typed};

fn is_list(r: &ClientRequest) -> bool {
    matches!(r, ClientRequest::Subagent(SubagentRequest::List { .. }))
}

fn is_inspect(r: &ClientRequest) -> bool {
    matches!(r, ClientRequest::Subagent(SubagentRequest::Inspect { .. }))
}

fn answer_list(h: &mut Harness, nodes: Vec<Value>) {
    let (id, _) = h.take_request(is_list).expect("agent.list");
    h.respond(
        id,
        ResponseData::Subagent(SubagentResponse::Listed {
            nodes: serde_json::from_value(Value::Array(nodes)).unwrap(),
            truncated: false,
        }),
    );
}

/// A wall-clock tick `after` the state's clock; returns whether it asked
/// for a redraw.
fn tick(h: &mut Harness, after: Duration) -> bool {
    h.state.ui.redraw = false;
    let at = h.state.now + after;
    h.event(TuiEvent::Timer(at));
    h.state.ui.redraw
}

#[test]
fn opening_a_session_lists_its_agents_and_agent_events_list_again_once() {
    let mut h = Harness::new();
    h.open_default();
    let (_, request) = h.take_request(is_list).expect("agent.list on open");
    assert_eq!(
        request,
        ClientRequest::Subagent(SubagentRequest::List {
            session_id: sid(SES)
        })
    );
    // The first list is still in flight: two events ask for one more list.
    let mut h = Harness::new();
    h.open_default();
    let delegation = child(0, "running", 10, None)["delegation"].clone();
    h.emit("agent.spawned", json!({"delegation": delegation.clone()}));
    h.emit("agent.started", json!({"delegation": delegation}));
    assert_eq!(h.requests().iter().filter(|(_, r)| is_list(r)).count(), 1);
    assert!(h.state.app.subagents.list_again);
    answer_list(&mut h, vec![child(0, "running", 10, None)]);
    assert_eq!(
        h.requests().iter().filter(|(_, r)| is_list(r)).count(),
        1,
        "asked again once"
    );
    assert_eq!(h.state.app.subagents.children().len(), 1);
}

#[test]
fn without_agent_list_the_panel_shows_the_streamed_delegations() {
    let mut h = Harness::new();
    h.open_default();
    let (id, _) = h.take_request(is_list).unwrap();
    h.fail(
        id,
        TuiFailure::unsupported("agent.list").with_rpc(-32601, None),
    );
    assert!(h.state.app.subagents.list_error.is_some());
    let delegation = child(0, "running", 10, None)["delegation"].clone();
    h.emit("agent.spawned", json!({"delegation": delegation}));
    let text = h.screen(80, 24);
    assert!(text.contains("main"), "{text}");
    assert!(text.contains("Research the parser"), "{text}");
}

#[test]
fn down_focuses_the_pill_then_the_rows_and_enter_views_a_child() {
    let mut h = with_children(3);
    h.event(key(KeyCode::Down));
    assert_eq!(h.state.ui.subagents.focus, PanelFocus::Pill);
    h.event(key(KeyCode::Down));
    assert_eq!(h.state.ui.subagents.focus, PanelFocus::Row(0));
    h.event(key(KeyCode::Down));
    assert_eq!(h.state.ui.subagents.focus, PanelFocus::Row(1));
    // x and f do not reach the composer while the footer has the focus.
    h.event(char_key('x'));
    assert!(matches!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Confirm { .. })
    ));
    h.event(char_key('n'));
    assert!(h.composer().is_empty());
    h.event(key(KeyCode::Enter));
    let (_, open) = h
        .take_request(|r| matches!(r, ClientRequest::OpenSession { .. }))
        .expect("the child opens");
    assert!(
        matches!(open, ClientRequest::OpenSession { session_id, .. } if session_id == sid("ses_c0"))
    );
    let viewing = h.state.ui.subagents.viewing.clone().unwrap();
    assert_eq!(viewing.parent, sid(SES));
    assert_eq!(viewing.agent_type, "general-purpose");
    assert_eq!(h.state.ui.subagents.focus, PanelFocus::None);
}

#[test]
fn up_from_the_top_row_returns_to_the_pill_and_esc_to_the_composer() {
    let mut h = with_children(2);
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Up));
    assert_eq!(h.state.ui.subagents.focus, PanelFocus::Pill);
    h.event(key(KeyCode::Esc));
    assert_eq!(h.state.ui.subagents.focus, PanelFocus::None);
    // Enter on the pill opens the tasks dialog.
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Enter));
    assert_eq!(h.route(), crate::navigation::routes::EXECUTIONS);
}

#[test]
fn typing_returns_the_focus_to_the_composer() {
    let mut h = with_children(1);
    h.event(key(KeyCode::Down));
    h.events(typed("hi"));
    assert_eq!(h.state.ui.subagents.focus, PanelFocus::None);
    assert_eq!(h.composer(), "hi");
}

#[test]
fn stopping_asks_first_then_cancels_the_delegation() {
    let mut h = with_children(2);
    h.action(AppCommand::Subagent(SubagentCommand::ConfirmStop(
        "dlg_1".parse().unwrap(),
    )));
    let Some(Dialog::Confirm { message, .. }) = &h.state.ui.overlays.dialog else {
        panic!("a confirmation");
    };
    assert!(message.contains("Find flaky login tests"), "{message}");
    h.event(char_key('y'));
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::Subagent(SubagentRequest::Cancel { .. })))
        .expect("agent.cancel");
    assert_eq!(
        request,
        ClientRequest::Subagent(SubagentRequest::Cancel {
            delegation_id: "dlg_1".parse().unwrap()
        })
    );
    let mut stopped = child(1, "cancelled", 100, None);
    stopped["delegation"]["completed_at"] = json!(TS);
    h.respond(
        id,
        ResponseData::Subagent(SubagentResponse::Cancelled(Box::new(
            serde_json::from_value(stopped).unwrap(),
        ))),
    );
    assert!(
        h.notices()
            .iter()
            .any(|n| n == "Stopped \"Find flaky login tests\""),
        "{:?}",
        h.notices()
    );
}

/// Views child 0 (in `status`) of a panel and opens the child session.
fn viewing(status: &str, running_turn: bool) -> Harness {
    let mut h = Harness::new();
    h.open_default();
    answer_list(&mut h, vec![child(0, status, 60, None)]);
    h.action(AppCommand::Subagent(SubagentCommand::View(
        "dlg_0".parse().unwrap(),
    )));
    let mut s = session("ses_c0", "Research the parser", "running");
    s.parent_session_id = Some(sid(SES));
    let session_id = s.id.clone();
    // Answer the open the panel asked for (a navigation would forget the
    // way back to the parent).
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::OpenSession { .. }))
        .expect("the child opens");
    h.respond(
        id,
        ResponseData::Opened(Box::new(Opened {
            snapshot: snapshot(s, 0),
            attachment: None,
            live: true,
        })),
    );
    h.stream(&session_id, StreamEvent::Live { head_sequence: 0 });
    assert_eq!(h.state.session_id(), Some(&session_id));
    if running_turn {
        let turn = json!({"id": "trn_c", "session_id": "ses_c0", "sequence": 1, "status": "running", "created_at": TS});
        let envelope = event("ses_c0", 1, "turn.started", json!({"turn": turn}));
        h.stream(&session_id, StreamEvent::Event(Box::new(envelope)));
    }
    h
}

fn message_request(h: &mut Harness) -> Option<ClientRequest> {
    h.take_request(|r| matches!(r, ClientRequest::Subagent(SubagentRequest::Message { .. })))
        .map(|(_, r)| r)
}

#[test]
fn the_composer_of_a_viewed_child_says_whom_it_messages() {
    let h = viewing("completed", false);
    let text = h.screen(80, 24);
    assert!(text.contains("Message @general-purpose"), "{text}");
    assert!(text.contains("main"), "{text}");
}

#[test]
fn a_message_to_a_working_child_steers_its_turn() {
    let mut h = viewing("running", true);
    h.command("look at the lexer too");
    let request = message_request(&mut h).expect("a message");
    let ClientRequest::Subagent(SubagentRequest::Message {
        route,
        parent_session_id,
        child_session_id,
        ..
    }) = request
    else {
        unreachable!()
    };
    assert_eq!(route, MessageRoute::Steer("trn_c".parse().unwrap()));
    assert_eq!(parent_session_id, sid(SES));
    assert_eq!(child_session_id, sid("ses_c0"));
    assert!(
        !h.requests()
            .iter()
            .any(|(_, r)| matches!(r, ClientRequest::StartTurn { .. })),
        "no plain turn"
    );
}

#[test]
fn a_message_to_a_finished_child_resumes_it() {
    let mut h = viewing("completed", false);
    h.command("now fix it");
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::Subagent(SubagentRequest::Message { .. })))
        .unwrap();
    assert!(matches!(
        request,
        ClientRequest::Subagent(SubagentRequest::Message {
            route: MessageRoute::Resume,
            ..
        })
    ));
    let mut resumed = child(0, "running", 0, None);
    resumed["delegation"]["id"] = json!("dlg_9");
    h.respond(
        id,
        ResponseData::Subagent(SubagentResponse::Messaged(MessageOutcome::Resumed(
            Box::new(serde_json::from_value(resumed).unwrap()),
        ))),
    );
    assert!(
        h.notices()
            .iter()
            .any(|n| n == "Resuming agent @general-purpose"),
        "{:?}",
        h.notices()
    );
    assert_eq!(
        h.state
            .ui
            .subagents
            .viewing
            .as_ref()
            .unwrap()
            .delegation
            .as_str(),
        "dlg_9"
    );
}

#[test]
fn a_queued_message_says_so() {
    let mut h = viewing("running", true);
    h.command("also check tests");
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::Subagent(SubagentRequest::Message { .. })))
        .unwrap();
    h.respond(
        id,
        ResponseData::Subagent(SubagentResponse::Messaged(MessageOutcome::Queued)),
    );
    assert!(
        h.notices()
            .iter()
            .any(|n| n == "Message queued for delivery to @general-purpose at its next tool round"),
        "{:?}",
        h.notices()
    );
}

#[test]
fn a_stopped_child_refuses_messages_and_keeps_the_text() {
    let mut h = viewing("cancelled", false);
    h.command("are you there");
    assert!(message_request(&mut h).is_none());
    assert!(
        h.last_notice().contains("was stopped"),
        "{}",
        h.last_notice()
    );
    assert_eq!(h.composer(), "are you there");
}

#[test]
fn back_from_a_child_returns_to_the_parent_and_ends_the_child_view() {
    let mut h = viewing("running", true);
    h.command("/back");
    let (id, _) = h
        .take_request(
            |r| matches!(r, ClientRequest::OpenSession { session_id, .. } if *session_id == sid(SES)),
        )
        .expect("the parent reopens");
    h.respond(
        id,
        ResponseData::Opened(Box::new(Opened {
            snapshot: snapshot(session(SES, "Fix the bug", "running"), 0),
            attachment: None,
            live: true,
        })),
    );
    assert!(h.state.ui.subagents.viewing.is_none());
    assert_eq!(
        h.state.app.subagents.session,
        Some(sid(SES)),
        "the panel stays"
    );
    assert!(h.state.app.subagents.loaded);
}

#[test]
fn an_idle_panel_costs_no_redraw_and_no_frames() {
    // Only a needs-input child: no counters on screen.
    let mut h = Harness::new();
    h.open_default();
    answer_list(&mut h, vec![child(2, "needs_input", 60, None)]);
    assert!(h.screen(80, 24).contains("needs input"));
    assert!(!tick(&mut h, Duration::seconds(1)), "no counter changed");
    assert!(animation::demand(&h.state).is_none(), "no animation frames");
    // No child at all: nothing.
    let mut h = Harness::new();
    h.open_default();
    answer_list(&mut h, Vec::new());
    assert!(!tick(&mut h, Duration::seconds(1)));
}

#[test]
fn a_running_child_repaints_once_per_second_and_schedules_no_frames() {
    let mut h = with_children(1);
    assert!(
        animation::demand(&h.state).is_none(),
        "the panel glyph is static"
    );
    assert!(tick(&mut h, Duration::seconds(1)), "the second changed");
    assert!(
        !tick(&mut h, Duration::milliseconds(250)),
        "same second: nothing"
    );
}

#[test]
fn only_the_digits_repaint_from_one_second_to_the_next() {
    let mut h = with_children(3);
    let before = render_buffer(&h.state, &h.registries, 120, 40);
    h.state.now = now() + Duration::seconds(1);
    let after = render_buffer(&h.state, &h.registries, 120, 40);
    let mut changed = Vec::new();
    for y in 0..40u16 {
        for x in 0..120u16 {
            let a = before.cell((x, y)).unwrap();
            let b = after.cell((x, y)).unwrap();
            if a != b {
                changed.push((a.symbol().to_owned(), b.symbol().to_owned()));
            }
        }
    }
    assert!(!changed.is_empty(), "{}", buffer_text(&after));
    for (a, b) in &changed {
        assert!(
            a.chars().all(|c| c.is_ascii_digit()) && b.chars().all(|c| c.is_ascii_digit()),
            "a non-digit cell changed: {a:?} -> {b:?}"
        );
    }
}

#[test]
fn the_panel_polls_only_while_it_shows_working_children() {
    let mut h = with_children(1);
    h.effects.clear();
    tick(&mut h, Duration::seconds(6));
    assert!(h.requests().iter().any(|(_, r)| is_list(r)), "polled");
    let mut h = Harness::new();
    h.open_default();
    answer_list(&mut h, Vec::new());
    h.effects.clear();
    tick(&mut h, Duration::seconds(6));
    assert!(
        !h.requests().iter().any(|(_, r)| is_list(r)),
        "nothing shown: no poll"
    );
}

#[test]
fn the_detail_view_inspects_while_open_and_stops_when_closed() {
    let mut h = with_children(1);
    h.command("/tasks");
    h.event(key(KeyCode::Enter));
    assert_eq!(h.route(), crate::navigation::routes::AGENT_DETAIL);
    let (id, _) = h.take_request(is_inspect).expect("agent.inspect");
    h.respond(
        id,
        ResponseData::Subagent(SubagentResponse::Inspected(Box::new(
            serde_json::from_value(json!({"agent": child(0, "running", 3_600, None)})).unwrap(),
        ))),
    );
    tick(&mut h, Duration::seconds(3));
    assert!(h.take_request(is_inspect).is_some(), "re-read while open");
    h.event(key(KeyCode::Esc));
    assert_eq!(h.route(), crate::navigation::routes::CONVERSATION);
    h.effects.clear();
    tick(&mut h, Duration::seconds(3));
    assert!(h.take_request(is_inspect).is_none(), "closed: no reads");
}
