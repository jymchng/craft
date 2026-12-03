//! Dispatcher tests: every action category and event category, headless and
//! without a server (PRD 06 §16.1).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use chrono::Duration;
use craft_protocol::dto::{ApprovalScope, DecisionKind};
use crossterm::event::KeyCode;
use proptest::prelude::*;
use serde_json::json;

use crate::actions::{
    ActionCategory, AppCommand, ClientAction, Effect, NavAction, SystemAction, TuiAction, UiAction,
};
use crate::client::{ClientRequest, ResponseData, SessionOp};
use crate::events::{
    ConnectionStatus, ErrorClass, FailureKind, InputEvent, StreamEvent, TerminalEvent, TuiEvent,
    TuiFailure,
};
use crate::navigation::routes;
use crate::state::ui::{MAX_QUEUED_INPUTS, MAX_TOASTS};
use crate::state::{ActivityKind, ActivityState, Caps, Dialog, NoticeLevel, StreamLink};
use crate::testing::fixtures::{
    Harness, SES, TS, approval, approval_dto, item, now, session, sid, snapshot, turn, turn_dto,
};
use crate::testing::{alt, char_key, ctrl, key, typed};

fn start_turn(h: &Harness) -> Option<(String, String)> {
    h.requests().into_iter().rev().find_map(|(_, r)| match r {
        ClientRequest::StartTurn { key, text, .. } => Some((key, text)),
        _ => None,
    })
}

fn running_turn(h: &mut Harness, id: &str, sequence: u64) {
    h.emit(
        "turn.started",
        json!({"turn": turn(SES, id, sequence, "running")}),
    );
}

// ----- start-up, timer, connection ------------------------------------------------------------

#[test]
fn start_loads_sessions_and_approvals_and_opens_the_requested_session() {
    let mut h = Harness::new();
    let effects = super::start(&mut h.state, &h.registries, Some(sid(SES)));
    let requests: Vec<&ClientRequest> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::Request { request, .. } => Some(request),
            _ => None,
        })
        .collect();
    assert!(matches!(requests[0], ClientRequest::ListSessions));
    assert!(matches!(requests[1], ClientRequest::ListApprovals));
    assert!(matches!(
        requests[2],
        ClientRequest::OpenSession {
            attach: true,
            subscribe: true,
            ..
        }
    ));
    assert_eq!(h.state.client.pending.len(), 3);
    assert_eq!(h.state.client.opening(), Some(&sid(SES)));
}

#[test]
fn timer_refreshes_periodically_and_expires_toasts() {
    let mut h = Harness::new();
    h.action(TuiAction::notify(crate::state::NoticeLevel::Info, "hello"));
    h.event(TuiEvent::Timer(now()));
    assert_eq!(h.requests().len(), 2, "first tick refreshes");
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::ListSessions))
        .unwrap();
    h.respond(
        id,
        ResponseData::Sessions(vec![session("ses_9", "Other", "running")]),
    );
    assert!(h.state.app.sessions_loaded);
    h.event(TuiEvent::Timer(now() + Duration::seconds(1)));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ListSessions))
            .is_none(),
        "not due yet"
    );
    assert_eq!(h.state.ui.notifications.toasts.len(), 1);
    h.event(TuiEvent::Timer(now() + Duration::seconds(30)));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ListSessions))
            .is_some()
    );
    assert!(h.state.ui.notifications.toasts.is_empty(), "toasts expire");
    assert_eq!(h.state.ui.notifications.log.len(), 1, "but stay in the log");
}

#[test]
fn connection_changes_are_announced_once() {
    let mut h = Harness::new();
    let lost = ConnectionStatus::Reconnecting {
        attempt: 1,
        cause: "eof".into(),
    };
    h.event(TuiEvent::Connection(lost.clone()));
    h.event(TuiEvent::Connection(lost));
    assert_eq!(h.notices(), ["Connection lost; reconnecting..."]);
    h.event(TuiEvent::Connection(ConnectionStatus::Connected));
    assert_eq!(h.last_notice(), "Reconnected");
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ListSessions))
            .is_some()
    );
    h.event(TuiEvent::Connection(ConnectionStatus::Closed {
        reason: "gave up".into(),
    }));
    assert!(h.last_notice().contains("Connection closed: gave up"));
    let before = h.requests().len();
    h.event(TuiEvent::Timer(now() + Duration::seconds(60)));
    assert_eq!(
        h.requests().len(),
        before,
        "no refresh on a closed connection"
    );
}

#[test]
fn terminal_events_update_ui_state_and_shutdown_quits() {
    let mut h = Harness::new();
    h.event(TuiEvent::Terminal(TerminalEvent::Resize(120, 40)));
    assert_eq!(h.state.ui.terminal.size, (120, 40));
    h.event(TuiEvent::Terminal(TerminalEvent::FocusLost));
    assert!(!h.state.ui.terminal.focused);
    h.event(TuiEvent::Terminal(TerminalEvent::Shutdown));
    assert!(h.state.should_quit);
    assert!(h.effects.contains(&Effect::Quit));
}

// ----- composer, submission, queue ------------------------------------------------------------

// The foundation used Enter for a new line and a modified Enter to submit.
// PRD 07 phase 4 inverts that on purpose (docs/tui/ux-research.md §14.3):
// Enter submits; Ctrl+J, Alt+Enter and backslash-Enter insert a new line.
#[test]
fn enter_submits_and_the_newline_keys_insert_line_breaks() {
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("fix it")).event(alt(KeyCode::Enter));
    h.events(typed("please")).event(ctrl(KeyCode::Char('j')));
    h.events(typed("now\\")).event(key(KeyCode::Enter));
    assert_eq!(
        h.composer(),
        "fix it\nplease\nnow\n",
        "Alt+Enter, Ctrl+J and a trailing backslash insert line breaks"
    );
    h.events(typed("thanks"));
    assert!(start_turn(&h).is_none());
    h.event(key(KeyCode::Enter));
    assert_eq!(
        start_turn(&h),
        Some(("t-1".into(), "fix it\nplease\nnow\nthanks".into()))
    );
    assert!(h.composer().is_empty());
    assert!(h.state.ui.conversation.sending.is_some());
    // Shift+Enter is a new line where the terminal reports it distinctly.
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("a"));
    h.event(TuiEvent::key(crossterm::event::KeyEvent::new(
        KeyCode::Enter,
        crossterm::event::KeyModifiers::SHIFT,
    )));
    assert_eq!(h.composer(), "a\n");
    assert!(start_turn(&h).is_none());
}

#[test]
fn blank_input_is_not_sent_and_text_without_a_session_is_kept() {
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("  ")).event(key(KeyCode::Enter));
    assert!(start_turn(&h).is_none());
    h.event(key(KeyCode::Enter));
    assert!(
        start_turn(&h).is_none(),
        "Enter on an empty composer does nothing"
    );

    let mut h = Harness::new();
    h.events(typed("hello")).event(key(KeyCode::Enter));
    assert!(start_turn(&h).is_none());
    assert_eq!(h.composer(), "hello", "nothing typed is lost");
    assert!(h.last_notice().contains("Open a session first"));
}

#[test]
fn input_is_queued_while_a_turn_is_active_and_sent_afterwards() {
    let mut h = Harness::new();
    h.open_default();
    running_turn(&mut h, "trn_1", 1);
    h.events(typed("second")).event(key(KeyCode::Enter));
    h.events(typed("third")).event(key(KeyCode::Enter));
    assert!(
        start_turn(&h).is_none(),
        "nothing is sent while the turn runs"
    );
    assert_eq!(h.state.ui.conversation.queue.len(), 2);
    let screen = h.screen(80, 24);
    assert!(
        screen.contains("❯ second") && screen.contains("  third"),
        "{screen}"
    );

    // Editing: Alt+Up (like Up) takes every queued input back into the
    // composer, one per line (Claude Code's take-back; composer-keys spec
    // differences 1 and 2). Enter queues the result again as one input.
    h.event(alt(KeyCode::Up));
    assert_eq!(h.composer(), "second\nthird");
    assert!(h.state.ui.conversation.queue.is_empty());
    h.events(typed("!")).event(key(KeyCode::Enter));
    h.events(typed("fourth")).event(key(KeyCode::Enter));
    assert_eq!(h.state.ui.conversation.queue.len(), 2);

    // When the turn ends the queue goes out in typing order as one message
    // (spec difference 5), not as one turn per input.
    h.emit(
        "turn.completed",
        json!({"turn": turn(SES, "trn_1", 1, "completed")}),
    );
    let (key_1, text) = start_turn(&h).unwrap();
    assert_eq!(text, "second\nthird!\nfourth");
    assert!(h.state.ui.conversation.queue.is_empty());
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::StartTurn { .. }))
        .unwrap();
    h.events(typed("fifth")).event(key(KeyCode::Enter));
    assert!(
        start_turn(&h).is_none(),
        "an input typed while the message is on its way waits"
    );
    h.respond(
        id,
        ResponseData::Turn(Box::new(turn_dto(SES, "trn_2", 2, "running"))),
    );
    assert!(start_turn(&h).is_none(), "the next one waits for trn_2");
    h.emit(
        "turn.completed",
        json!({"turn": turn(SES, "trn_2", 2, "completed")}),
    );
    let (key_2, text) = start_turn(&h).unwrap();
    assert_eq!(text, "fifth");
    assert_ne!(key_1, key_2, "every input has its own idempotency key");
}

#[test]
fn queue_is_bounded_and_can_be_cleared() {
    let mut h = Harness::new();
    h.open_default();
    running_turn(&mut h, "trn_1", 1);
    for n in 0..(MAX_QUEUED_INPUTS + 3) {
        h.action(AppCommand::SendMessage(format!("m{n}")));
    }
    assert_eq!(h.state.ui.conversation.queue.len(), MAX_QUEUED_INPUTS);
    assert!(h.last_notice().contains("queue is full"));
    assert!(!h.composer().is_empty(), "the rejected text is handed back");
    h.event(ctrl(KeyCode::Char('u')));
    h.command("/unqueue");
    assert!(h.state.ui.conversation.queue.is_empty());
}

#[test]
fn failed_submission_returns_the_text() {
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("do it")).event(key(KeyCode::Enter));
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::StartTurn { .. }))
        .unwrap();
    h.fail(
        id,
        TuiFailure::new(ErrorClass::Connection, FailureKind::Other, "timed out"),
    );
    assert_eq!(h.composer(), "do it");
    assert!(h.state.ui.conversation.sending.is_none());
    assert!(h.last_notice().contains("message failed: timed out"));
    assert_eq!(h.state.client.stats.failures, 1);
}

#[test]
fn steering_targets_the_running_turn() {
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("faster")).event(alt(KeyCode::Char('s')));
    assert!(h.last_notice().contains("No turn is running"));
    assert_eq!(h.composer(), "faster");
    running_turn(&mut h, "trn_1", 1);
    h.event(alt(KeyCode::Char('s')));
    let steer = h
        .take_request(|r| matches!(r, ClientRequest::Steer { .. }))
        .unwrap()
        .1;
    assert!(
        matches!(steer, ClientRequest::Steer { ref text, ref turn_id, .. }
        if text == "faster" && turn_id.as_str() == "trn_1")
    );
    h.command("/steer and add tests");
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::Steer { .. }))
            .is_some()
    );
}

// Owner direction (composer-keys spec difference 15): Esc Esc with a draft
// now clears it, as in Claude Code; a single Esc still never does. The
// double press is covered by
// `esc_esc_with_a_draft_clears_it_and_up_brings_it_back`. This test used to
// press Esc twice and assert that the draft survived both.
#[test]
fn a_single_escape_keeps_the_draft_and_ctrl_c_clears_then_asks_to_quit() {
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("draft"));
    h.state.ui.conversation.scroll = 5;
    h.event(key(KeyCode::Esc));
    assert_eq!(h.composer(), "draft", "Esc keeps what was typed");
    assert_eq!(
        h.state.ui.conversation.scroll, 0,
        "Esc returns to the newest content"
    );

    // Ctrl+C clears the draft (Up brings it back) ...
    h.event(ctrl(KeyCode::Char('c')));
    assert!(h.composer().is_empty());
    assert!(!h.state.should_quit);
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "draft");
    h.event(ctrl(KeyCode::Char('c')));
    // ... and with nothing to clear it asks first: only an immediate second
    // press leaves, and leaving never touches the session.
    h.event(ctrl(KeyCode::Char('c')));
    assert!(!h.state.should_quit);
    assert!(h.screen(80, 24).contains("Press Ctrl+C again to leave"));
    h.event(char_key('x'));
    h.event(ctrl(KeyCode::Char('u')));
    h.event(ctrl(KeyCode::Char('c')));
    assert!(!h.state.should_quit, "another key in between disarms");
    h.event(ctrl(KeyCode::Char('c')));
    assert!(h.state.should_quit);
    assert!(
        h.requests()
            .iter()
            .all(|(_, r)| !matches!(r, ClientRequest::SessionOp { .. })),
        "quitting sends no session command"
    );
}

#[test]
fn paste_is_inserted_verbatim_without_triggering_commands() {
    let mut h = Harness::new();
    h.open_default();
    h.event(TuiEvent::Input(InputEvent::Paste(
        "/exit\r\nline two\u{1b}[31m".into(),
    )));
    assert_eq!(h.composer(), "/exit\nline two[31m");
    assert!(!h.state.should_quit);
    assert!(h.effects.iter().all(|e| !matches!(e, Effect::Quit)));
}

// ----- slash commands ---------------------------------------------------------------------------

#[test]
fn slash_commands_resolve_through_the_registry() {
    let mut h = Harness::new();
    h.open_default();
    h.command("/help");
    assert_eq!(h.route(), routes::HELP);
    assert!(h.composer().is_empty());
    h.event(key(KeyCode::Esc));
    assert_eq!(h.route(), routes::CONVERSATION);

    h.command("/frobnicate");
    assert!(
        h.last_notice().contains("unknown command `/frobnicate`"),
        "{}",
        h.last_notice()
    );
    h.command("/hlp");
    assert!(
        h.last_notice().contains("did you mean /help"),
        "{}",
        h.last_notice()
    );
    h.command("/mode");
    assert!(
        h.last_notice()
            .contains("usage: /mode <foreground|background>"),
        "{}",
        h.last_notice()
    );
    h.command("/mode background");
    assert!(
        h.take_request(|r| matches!(
            r,
            ClientRequest::SessionOp {
                op: SessionOp::SetMode(_),
                ..
            }
        ))
        .is_some()
    );
    // A command whose method the server does not list says which one.
    h.state.client.caps.controls.set_permission_mode = false;
    h.command("/plan");
    assert!(
        h.last_notice()
            .contains("`session.set_permission_mode` is not available on this server"),
        "{}",
        h.last_notice()
    );
    assert!(
        h.requests()
            .iter()
            .all(|(_, r)| !matches!(r, ClientRequest::SessionOp { .. }))
    );
    // Commands are remembered in the input history.
    h.event(ctrl(KeyCode::Char('p')));
    assert_eq!(h.composer(), "/plan");
}

#[test]
fn every_reserved_name_of_the_spec_is_registered() {
    let h = Harness::new();
    for name in [
        "help",
        "model",
        "permissions",
        "plan",
        "compact",
        "clear",
        "resume",
        "sessions",
        "agents",
        "tasks",
        "config",
        "theme",
        "status",
        "exit",
    ] {
        assert!(h.registries.commands.by_slash(name).is_some(), "/{name}");
    }
    assert!(
        h.registries.problems.is_empty(),
        "{:?}",
        h.registries.problems
    );
    assert!(
        h.registries.keys.conflicts().is_empty(),
        "{:?}",
        h.registries.keys.conflicts()
    );
}

#[test]
fn tab_completes_slash_commands_and_arguments() {
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("/he")).event(key(KeyCode::Tab));
    assert_eq!(h.composer(), "/help ");
    h.event(ctrl(KeyCode::Char('u')));
    h.events(typed("/mode b")).event(key(KeyCode::Tab));
    assert_eq!(h.composer(), "/mode background ");
    h.event(ctrl(KeyCode::Char('u')));
    h.events(typed("/s")).event(key(KeyCode::Tab));
    assert_eq!(
        h.composer(),
        "/sessions",
        "ambiguous: Tab takes the selected row of the popup"
    );
    h.event(ctrl(KeyCode::Char('u')));
    h.events(typed("/s"));
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Tab));
    assert_ne!(h.composer(), "/sessions", "Down selects another candidate");
}

#[test]
fn commands_needing_a_session_say_so() {
    let mut h = Harness::new();
    h.command("/interrupt");
    assert!(
        h.last_notice().contains("open a session first"),
        "{}",
        h.last_notice()
    );
    h.command("/status");
    assert_eq!(h.route(), routes::SETTINGS);
    assert!(h.screen(80, 24).contains("no session is open"));
    h.event(key(KeyCode::Esc));
    h.command("/new My task");
    let request = h
        .take_request(|r| matches!(r, ClientRequest::CreateSession(_)))
        .unwrap()
        .1;
    assert!(
        matches!(request, ClientRequest::CreateSession(p) if p.title.as_deref() == Some("My task"))
    );
}

#[test]
fn capabilities_gate_commands() {
    let mut h = Harness::with_registries(crate::app::Registries::builtin(), Caps::default());
    h.command("/new x");
    assert!(
        h.last_notice().contains("not available on this server"),
        "{}",
        h.last_notice()
    );
    assert!(h.requests().is_empty());
    h.action(AppCommand::Approve {
        approval_id: "apr_1".parse().unwrap(),
        scope: craft_protocol::dto::ApprovalScope::Once,
        comment: None,
    });
    assert!(h.last_notice().contains("not available on this server"));
    h.action(ClientAction::LoadHistory);
    assert!(h.last_notice().contains("transcript.read"));
    assert!(
        h.requests().is_empty(),
        "no call the negotiated capabilities forbid"
    );
}

// ----- navigation -------------------------------------------------------------------------------

#[test]
fn overlays_open_close_and_preserve_conversation_context() {
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("half written"));
    h.state.ui.conversation.scroll = 3;
    // Ctrl+S with a draft stashes it; F-keys and commands open overlays.
    h.action(TuiAction::navigate(routes::SESSIONS));
    assert_eq!(h.route(), routes::SESSIONS);
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ListSessions))
            .is_some(),
        "entering refreshes"
    );
    h.event(char_key('j'));
    assert_eq!(
        h.composer(),
        "half written",
        "list keys do not reach the composer"
    );
    h.event(key(KeyCode::F(1)));
    assert_eq!(h.route(), routes::HELP);
    h.event(key(KeyCode::Esc));
    assert_eq!(h.route(), routes::SESSIONS, "back follows the back stack");
    h.event(key(KeyCode::Esc));
    assert_eq!(h.route(), routes::CONVERSATION);
    assert_eq!(h.composer(), "half written");
    assert_eq!(h.state.ui.conversation.scroll, 3);
    let snapshot = h.state.navigation_snapshot();
    assert_eq!(
        (snapshot.route.as_str(), snapshot.session.as_deref()),
        ("conversation", Some(SES))
    );
}

#[test]
fn unknown_routes_and_failing_guards_are_refused_with_a_reason() {
    let mut h = Harness::new();
    h.action(TuiAction::navigate("nowhere"));
    assert!(h.last_notice().contains("unknown screen `nowhere`"));
    assert_eq!(h.route(), routes::CONVERSATION);
    h.action(NavAction::Back);
    assert_eq!(
        h.route(),
        routes::CONVERSATION,
        "back at the root is a no-op"
    );
}

#[test]
fn session_browser_searches_opens_and_archives() {
    let mut h = Harness::new();
    h.action(TuiAction::navigate(routes::SESSIONS));
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::ListSessions))
        .unwrap();
    h.respond(
        id,
        ResponseData::Sessions(vec![
            session("ses_a", "Refactor parser", "running"),
            session("ses_b", "Fix flaky test", "completed"),
        ]),
    );
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("Refactor parser  [running] foreground / detached"),
        "{screen}"
    );
    h.event(char_key('/')).events(typed("flaky"));
    assert!(h.state.ui.sessions.searching);
    assert_eq!(h.state.ui.sessions.search, "flaky");
    assert!(!h.screen(100, 30).contains("Refactor parser"));
    h.event(key(KeyCode::Enter));
    assert!(!h.state.ui.sessions.searching);
    h.event(char_key('x'));
    assert!(matches!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Confirm { .. })
    ));
    h.event(char_key('n'));
    assert!(h.state.ui.overlays.dialog.is_none());
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::SessionOp { .. }))
            .is_none()
    );
    h.event(char_key('x')).event(char_key('y'));
    let archive = h
        .take_request(|r| matches!(r, ClientRequest::SessionOp { .. }))
        .unwrap()
        .1;
    assert!(
        matches!(archive, ClientRequest::SessionOp { ref session_id, op: SessionOp::Archive }
        if session_id.as_str() == "ses_b")
    );
    h.event(key(KeyCode::Enter));
    assert_eq!(h.route(), routes::CONVERSATION);
    assert_eq!(h.state.client.opening().map(|s| s.as_str()), Some("ses_b"));
}

#[test]
fn switching_sessions_parks_and_restores_the_draft() {
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("draft for one"));
    h.open(snapshot(session("ses_2", "Second", "created"), 0));
    assert!(h.effects.contains(&Effect::Unsubscribe(sid(SES))));
    assert!(h.composer().is_empty());
    assert_eq!(h.state.session_id(), Some(&sid("ses_2")));
    h.open(snapshot(session(SES, "Fix the bug", "created"), 0));
    assert_eq!(h.composer(), "draft for one");
}

// ----- approvals --------------------------------------------------------------------------------

#[test]
fn approval_dialog_opens_decides_and_closes() {
    let mut h = Harness::new();
    h.open_default();
    h.emit(
        "permission.requested",
        json!({"approval": approval(SES, "apr_1", "Run rm -rf build")}),
    );
    assert_eq!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Approval("apr_1".parse().unwrap()))
    );
    let screen = h.screen(80, 24);
    assert!(
        screen.contains("Run rm -rf build") && screen.contains("HIGH RISK"),
        "{screen}"
    );
    assert!(
        screen.contains("1. Yes")
            && screen.contains("2. No, and tell craft what to do differently"),
        "{screen}"
    );
    assert!(!screen.contains("for this session"));
    // A dangerous request starts with the focus on Reject.
    assert_eq!(h.state.ui.conversation.prompt.selected, 1);
    // Typing does not leak into the composer while the dialog is open.
    h.events(typed("zz"));
    assert!(h.composer().is_empty());
    // "Allow for session" is refused unless the server offers it.
    h.event(char_key('s'));
    assert!(h.last_notice().contains("does not offer"));
    h.event(char_key('a'));
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::DecideApproval { .. }))
        .unwrap();
    assert!(matches!(
        request,
        ClientRequest::DecideApproval {
            decision: DecisionKind::Approve,
            scope: Some(ApprovalScope::Once),
            ..
        }
    ));
    h.event(char_key('a'));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::DecideApproval { .. }))
            .is_none(),
        "no double decision"
    );
    let mut decided = approval_dto(SES, "apr_1", "Run rm -rf build");
    decided.status = craft_protocol::dto::ApprovalStatus::Approved;
    h.respond(id, ResponseData::Approval(Box::new(decided)));
    assert!(h.state.ui.overlays.dialog.is_none());
    assert!(h.state.pending_approvals().is_empty());
    assert!(h.last_notice().starts_with("Approved"));
}

#[test]
fn session_scope_is_offered_only_when_the_server_lists_it() {
    let mut h = Harness::new();
    h.open_default();
    let mut request = approval(SES, "apr_1", "Edit files");
    request["request_payload_summary"] = json!({"offered_scopes": ["once", "session"]});
    h.emit("permission.requested", json!({"approval": request}));
    assert!(
        h.screen(90, 24)
            .contains("2. Yes, and don't ask again this session")
    );
    h.event(char_key('s'));
    let request = h
        .take_request(|r| matches!(r, ClientRequest::DecideApproval { .. }))
        .unwrap()
        .1;
    assert!(matches!(
        request,
        ClientRequest::DecideApproval {
            scope: Some(ApprovalScope::Session),
            ..
        }
    ));
}

#[test]
fn dismissed_approval_stays_pending_and_resolution_elsewhere_closes_the_dialog() {
    let mut h = Harness::new();
    h.open_default();
    h.emit(
        "permission.requested",
        json!({"approval": approval(SES, "apr_1", "Push")}),
    );
    h.event(key(KeyCode::Esc));
    assert!(h.state.ui.overlays.dialog.is_none());
    assert_eq!(
        h.state.pending_approvals().len(),
        1,
        "dismissing is not deciding"
    );
    h.emit("item.created", json!({"item": item(SES, "itm_1", 1, "status_update", "completed", json!({"message": "x"}))}));
    assert!(
        h.state.ui.overlays.dialog.is_none(),
        "it does not pop up again by itself"
    );
    // It is still reachable from the approvals overlay.
    h.event(alt(KeyCode::Char('a')));
    assert_eq!(h.route(), routes::APPROVALS);
    assert!(h.screen(80, 24).contains("[HIGH] Push"));
    h.event(key(KeyCode::Enter));
    assert!(matches!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Approval(_))
    ));
    // Another client decides it.
    let mut rejected = approval(SES, "apr_1", "Push");
    rejected["status"] = json!("rejected");
    h.emit("permission.rejected", json!({"approval": rejected}));
    assert!(h.state.ui.overlays.dialog.is_none());
    assert!(h.state.pending_approvals().is_empty());
    assert!(h.last_notice().contains("Approval rejected"));
    assert!(h.screen(80, 24).contains("No approvals are waiting."));
}

#[test]
fn approvals_of_other_sessions_are_announced_and_decidable() {
    let mut h = Harness::new();
    h.open_default();
    h.action(ClientAction::Refresh);
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::ListApprovals))
        .unwrap();
    h.respond(
        id,
        ResponseData::Approvals(vec![approval_dto("ses_7", "apr_9", "Deploy")]),
    );
    assert!(
        h.last_notice()
            .contains("1 approval(s) waiting in other sessions")
    );
    assert!(
        h.state.ui.overlays.dialog.is_none(),
        "foreign approvals never interrupt"
    );
    assert!(h.screen(100, 24).contains("1 approval(s)"));
    h.action(UiAction::ShowApproval("apr_9".parse().unwrap()));
    h.event(char_key('r'));
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::DecideApproval { .. }))
        .unwrap();
    assert!(matches!(
        request,
        ClientRequest::DecideApproval {
            decision: DecisionKind::Reject,
            scope: None,
            ..
        }
    ));
    h.fail(
        id,
        TuiFailure::new(
            ErrorClass::Application,
            FailureKind::Conflict,
            "already decided",
        ),
    );
    assert!(
        h.notices()
            .iter()
            .any(|n| n == "That approval was already decided")
    );
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ListApprovals))
            .is_some(),
        "the list is refreshed"
    );
}

// ----- stream, projection, recovery -------------------------------------------------------------

#[test]
fn streaming_text_tool_activity_and_completion_are_projected() {
    let mut h = Harness::new();
    h.open_default();
    running_turn(&mut h, "trn_1", 1);
    h.emit("item.created", json!({"item": item(SES, "itm_1", 1, "assistant_message", "in_progress", json!({"text": ""}))}));
    h.emit(
        "item.delta",
        json!({"item_id": "itm_1", "offset": 0, "delta": "Looking at "}),
    );
    h.emit(
        "item.delta",
        json!({"item_id": "itm_1", "offset": 11, "delta": "the parser"}),
    );
    h.emit(
        "item.delta",
        json!({"item_id": "itm_1", "offset": 11, "delta": "the parser"}),
    );
    let view = h.state.view().unwrap();
    assert_eq!(
        view.items[0].text(),
        Some("Looking at the parser"),
        "duplicate deltas are ignored"
    );
    let activity = &view.activities()[0];
    assert_eq!(
        (&activity.kind, activity.state),
        (&ActivityKind::AssistantText, ActivityState::Running)
    );
    assert!(activity.streaming);
    let screen = h.screen(80, 24);
    assert!(screen.contains("● Looking at the parser"), "{screen}");
    assert!(screen.contains("responding"), "{screen}");

    // Two tools run concurrently next to the streaming message.
    let call = |n: u32| json!({"tool_call_id": format!("c{n}"), "tool_name": "grep", "arguments": {"q": n}, "tool_execution_id": format!("tex_{n}")});
    h.emit(
        "item.created",
        json!({"item": item(SES, "itm_2", 2, "tool_call", "in_progress", call(1))}),
    );
    h.emit(
        "item.created",
        json!({"item": item(SES, "itm_3", 3, "tool_call", "in_progress", call(2))}),
    );
    h.emit("tool.execution.output", json!({"tool_execution_id": "tex_2", "chunk": {"offset": 0, "stream": "stdout", "text": "match one\n"}}));
    let view = h.state.view().unwrap();
    assert_eq!(view.active_activities().len(), 3);
    assert_eq!(view.activities()[2].body, "match one");
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("running grep"),
        "the status line names the work\n{screen}"
    );
    assert!(
        screen.contains("match one"),
        "live tool output is shown\n{screen}"
    );

    h.emit(
        "item.completed",
        json!({"item": item(SES, "itm_3", 3, "tool_call", "completed", call(2))}),
    );
    h.emit(
        "item.failed",
        json!({"item": item(SES, "itm_2", 2, "tool_call", "failed", call(1))}),
    );
    h.emit("item.completed", json!({"item": item(SES, "itm_1", 1, "assistant_message", "completed", json!({"text": "Looking at the parser. Done."}))}));
    h.emit(
        "turn.completed",
        json!({"turn": turn(SES, "trn_1", 1, "completed")}),
    );
    let view = h.state.view().unwrap();
    let states: Vec<ActivityState> = view.activities().iter().map(|a| a.state).collect();
    assert_eq!(
        states,
        [
            ActivityState::Completed,
            ActivityState::Failed,
            ActivityState::Completed
        ]
    );
    assert_eq!(view.items[0].text(), Some("Looking at the parser. Done."));
    assert!(view.active_turn().is_none());
    assert_eq!(h.last_notice(), "Turn completed");
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("grep(") && screen.contains("failed"),
        "{screen}"
    );
}

#[test]
fn tool_call_waiting_for_an_approval_is_marked() {
    let mut h = Harness::new();
    h.open_default();
    let call = json!({"tool_call_id": "c1", "tool_name": "shell", "arguments": {}, "tool_execution_id": "tex_1"});
    h.emit(
        "item.created",
        json!({"item": item(SES, "itm_1", 1, "tool_call", "in_progress", call)}),
    );
    let mut request = approval(SES, "apr_1", "Run tests");
    request["tool_execution_id"] = json!("tex_1");
    h.emit("permission.requested", json!({"approval": request}));
    assert_eq!(
        h.state.view().unwrap().activities()[0].state,
        ActivityState::AwaitingApproval
    );
    assert!(h.screen(80, 24).contains("waiting for approval"));
}

#[test]
fn replayed_events_do_not_raise_notifications_and_duplicates_are_ignored() {
    let mut h = Harness::new();
    h.open_default();
    h.stream(
        &sid(SES),
        StreamEvent::Reconnecting {
            attempt: 1,
            cause: "eof".into(),
        },
    );
    assert!(matches!(
        h.state.client.link(),
        Some(StreamLink::Reconnecting { .. })
    ));
    assert!(
        h.screen(80, 24)
            .contains("connection lost (eof); reconnecting, attempt 1")
    );
    h.stream(&sid(SES), StreamEvent::Reconnected { resumed_after: 0 });
    assert_eq!(h.state.client.link(), Some(&StreamLink::Replaying));
    let before = h.notices().len();
    h.emit(
        "turn.completed",
        json!({"turn": turn(SES, "trn_1", 1, "completed")}),
    );
    assert_eq!(h.notices().len(), before, "replay is not news");
    h.stream(&sid(SES), StreamEvent::Live { head_sequence: 1 });
    assert_eq!(h.state.client.link(), Some(&StreamLink::Live));
    assert_eq!(h.state.client.subscription.as_ref().unwrap().reconnects, 1);
    // At-least-once delivery: the same sequence again changes nothing.
    let view = h.state.view().unwrap().clone();
    let duplicate = crate::testing::fixtures::event(
        SES,
        1,
        "turn.failed",
        json!({"turn": turn(SES, "trn_1", 1, "failed")}),
    );
    h.stream(&sid(SES), StreamEvent::Event(Box::new(duplicate)));
    assert_eq!(h.state.view().unwrap(), &view);
}

#[test]
fn resync_rebuilds_the_projection_from_the_snapshot() {
    let mut h = Harness::new();
    h.open_default();
    h.emit(
        "item.created",
        json!({"item": item(SES, "itm_1", 1, "user_message", "completed", json!({"text": "old"}))}),
    );
    h.events(typed("draft"));
    let mut fresh = snapshot(session(SES, "Fix the bug", "running"), 40);
    fresh.items = vec![
        serde_json::from_value(item(
            SES,
            "itm_9",
            9,
            "assistant_message",
            "completed",
            json!({"text": "fresh"}),
        ))
        .unwrap(),
    ];
    h.stream(&sid(SES), StreamEvent::Resynced(Box::new(fresh)));
    let view = h.state.view().unwrap();
    assert_eq!(view.last_sequence, 40);
    assert_eq!(view.items.len(), 1);
    assert_eq!(view.items[0].text(), Some("fresh"));
    assert_eq!(h.state.client.subscription.as_ref().unwrap().resyncs, 1);
    assert_eq!(h.composer(), "draft", "UI state survives a resync");
    assert!(h.last_notice().contains("reloaded from a snapshot"));
    // Events at or below the snapshot are stale; newer ones apply.
    let stale =
        crate::testing::fixtures::event(SES, 12, "session.status.changed", json!({"to": "failed"}));
    h.stream(&sid(SES), StreamEvent::Event(Box::new(stale)));
    assert_eq!(h.state.view().unwrap().session.status.as_str(), "running");
    h.stream(&sid(SES), StreamEvent::Ended(Some("slow consumer".into())));
    assert!(matches!(
        h.state.client.link(),
        Some(StreamLink::Ended { .. })
    ));
    assert!(
        h.screen(90, 24)
            .contains("live updates stopped: slow consumer")
    );
}

#[test]
fn unknown_events_and_item_kinds_are_tolerated() {
    let mut h = Harness::new();
    h.open_default();
    h.emit("quantum.entangled", json!({"anything": [1, 2, 3]}));
    h.emit(
        "item.created",
        json!({"item": item(SES, "itm_1", 1, "hologram", "completed", json!({"shape": "cube"}))}),
    );
    h.emit("item.created", json!({"not": "an item"}));
    h.emit("turn.started", json!("garbage"));
    let view = h.state.view().unwrap();
    assert_eq!(view.unknown_events, 1);
    assert_eq!(view.undecodable_events, 2);
    assert_eq!(view.last_sequence, 4, "the cursor still advances");
    let activity = &view.activities()[0];
    assert_eq!(activity.kind, ActivityKind::Other("hologram".into()));
    assert!(activity.body.contains("cube"), "the fallback text is shown");
    assert!(
        view.activity
            .iter()
            .any(|e| e.event_type == "quantum.entangled" && !e.known)
    );
    assert!(h.screen(80, 24).contains("hologram"));
    // Events of a session that is not open are ignored.
    let stray = crate::testing::fixtures::event("ses_other", 1, "turn.started", json!({}));
    h.stream(&sid("ses_other"), StreamEvent::Event(Box::new(stray)));
    assert_eq!(h.state.view().unwrap().last_sequence, 4);
}

// ----- requests: correlation, cancellation, failure, retry -------------------------------------

#[test]
fn pending_requests_are_shown_cancelled_and_late_answers_ignored() {
    let mut h = Harness::new();
    h.action(TuiAction::open_session(routes::CONVERSATION, sid(SES)));
    assert!(h.screen(80, 24).contains("Opening session..."));
    assert!(h.screen(80, 24).contains("loading session"));
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::OpenSession { .. }))
        .unwrap();
    h.command("/stop");
    assert!(h.effects.contains(&Effect::Cancel(id)));
    assert!(h.state.client.pending.is_empty());
    assert_eq!(h.state.client.stats.cancelled, 1);
    h.respond(
        id,
        ResponseData::Opened(Box::new(crate::client::Opened {
            snapshot: snapshot(session(SES, "Late", "created"), 0),
            attachment: None,
            live: true,
        })),
    );
    assert!(
        h.state.view().is_none(),
        "the answer to a cancelled request is ignored"
    );
    h.command("/stop");
    assert_eq!(h.last_notice(), "Nothing to cancel");
}

#[test]
fn failures_are_typed_reported_and_retryable() {
    let mut h = Harness::new();
    h.action(TuiAction::open_session(routes::CONVERSATION, sid(SES)));
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::OpenSession { .. }))
        .unwrap();
    h.fail(
        id,
        TuiFailure::new(
            ErrorClass::Connection,
            FailureKind::Other,
            "connection reset",
        ),
    );
    assert!(h.last_notice().contains("session failed: connection reset"));
    assert!(h.state.client.last_failure.is_some());
    h.command("/retry");
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::OpenSession { .. }))
            .is_some()
    );
    assert!(h.state.client.last_failure.is_none());
    h.command("/retry");
    assert_eq!(h.last_notice(), "Nothing to retry");

    let mut h = Harness::new();
    h.open_default();
    h.command("/fork");
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::SessionOp { .. }))
        .unwrap();
    h.fail(id, TuiFailure::unsupported("method not found"));
    assert_eq!(h.last_notice(), "fork: not available on this server");
}

#[test]
fn background_refresh_failures_do_not_spam() {
    let mut h = Harness::new();
    for round in 0..3 {
        h.event(TuiEvent::Timer(now() + Duration::seconds(10 * round)));
        while let Some((id, _)) = h.take_request(|r| {
            matches!(
                r,
                ClientRequest::ListSessions | ClientRequest::ListApprovals
            )
        }) {
            h.fail(id, TuiFailure::application("database is locked"));
        }
    }
    let shown = h
        .notices()
        .iter()
        .filter(|n| n.starts_with("sessions failed"))
        .count();
    assert_eq!(shown, 3, "a failing first load is reported every time");
    assert_eq!(
        h.state.ui.notifications.toasts.len(),
        3,
        "errors stay until they are dismissed"
    );
    assert!(h.state.ui.notifications.dismiss_errors());
    assert!(h.state.ui.notifications.toasts.is_empty());
    let mut h = Harness::new();
    h.event(TuiEvent::Timer(now()));
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::ListSessions))
        .unwrap();
    h.respond(id, ResponseData::Sessions(Vec::new()));
    h.event(TuiEvent::Timer(now() + Duration::seconds(10)));
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::ListSessions))
        .unwrap();
    h.fail(id, TuiFailure::application("database is locked"));
    assert!(
        h.state.ui.notifications.toasts.is_empty(),
        "later failures only go to the log"
    );
    assert!(
        h.notices().iter().any(|n| n.contains("database is locked")),
        "but never vanish"
    );
}

#[test]
fn session_changes_in_the_background_are_announced() {
    let mut h = Harness::new();
    h.action(ClientAction::Refresh);
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::ListSessions))
        .unwrap();
    h.respond(
        id,
        ResponseData::Sessions(vec![session("ses_a", "Build", "running")]),
    );
    assert!(h.notices().is_empty());
    h.state.ui.last_refresh = None;
    h.action(ClientAction::Refresh);
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::ListSessions))
        .unwrap();
    h.respond(
        id,
        ResponseData::Sessions(vec![session("ses_a", "Build", "failed")]),
    );
    assert_eq!(h.last_notice(), "\"Build\" failed");
}

// ----- lifecycle commands, quit -----------------------------------------------------------------

#[test]
fn destructive_commands_ask_first() {
    let mut h = Harness::new();
    h.open_default();
    h.command("/cancel");
    assert!(matches!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Confirm { .. })
    ));
    assert!(h.screen(80, 24).contains("y confirm   n / Esc cancel"));
    assert!(
        h.requests()
            .iter()
            .all(|(_, r)| !matches!(r, ClientRequest::SessionOp { .. }))
    );
    h.event(key(KeyCode::Enter));
    assert!(
        h.state.ui.overlays.dialog.is_some(),
        "Enter is not a confirmation: the safe default is no"
    );
    h.event(char_key('y'));
    assert!(
        h.take_request(|r| matches!(
            r,
            ClientRequest::SessionOp {
                op: SessionOp::Cancel,
                ..
            }
        ))
        .is_some()
    );

    h.command("/archive");
    h.event(char_key('y'));
    let (id, _) = h
        .take_request(|r| {
            matches!(
                r,
                ClientRequest::SessionOp {
                    op: SessionOp::Archive,
                    ..
                }
            )
        })
        .unwrap();
    h.respond(
        id,
        ResponseData::Session(Box::new(session(SES, "Fix the bug", "archived"))),
    );
    assert!(
        h.state.view().is_none(),
        "the archived session is closed locally"
    );
    assert!(h.effects.contains(&Effect::Unsubscribe(sid(SES))));
}

#[test]
fn interrupt_detach_and_fork() {
    let mut h = Harness::new();
    h.open_default();
    h.command("/interrupt");
    assert_eq!(h.last_notice(), "No turn is active");
    h.event(key(KeyCode::Esc));
    assert!(
        h.requests()
            .iter()
            .all(|(_, r)| !matches!(r, ClientRequest::SessionOp { .. })),
        "Esc without a running turn interrupts nothing"
    );
    running_turn(&mut h, "trn_1", 1);
    // Esc interrupts the turn that is running.
    h.event(key(KeyCode::Esc));
    assert!(
        h.take_request(|r| matches!(
            r,
            ClientRequest::SessionOp {
                op: SessionOp::Interrupt,
                ..
            }
        ))
        .is_some()
    );
    assert!(!h.state.should_quit, "interrupting never quits the TUI");

    h.command("/fork Second try");
    let (id, _) = h
        .take_request(|r| {
            matches!(
                r,
                ClientRequest::SessionOp {
                    op: SessionOp::Fork { .. },
                    ..
                }
            )
        })
        .unwrap();
    h.respond(
        id,
        ResponseData::Session(Box::new(session("ses_2", "Second try", "created"))),
    );
    assert_eq!(h.state.client.opening().map(|s| s.as_str()), Some("ses_2"));

    let mut h = Harness::new();
    h.open_default();
    h.command("/detach");
    let (id, _) = h
        .take_request(|r| {
            matches!(
                r,
                ClientRequest::SessionOp {
                    op: SessionOp::Detach,
                    ..
                }
            )
        })
        .unwrap();
    h.respond(id, ResponseData::Done);
    assert!(h.state.view().is_none());
    assert!(h.last_notice().contains("keeps running"));
}

#[test]
fn quitting_never_touches_sessions_and_asks_when_input_is_queued() {
    let mut h = Harness::new();
    h.open_default();
    h.event(ctrl(KeyCode::Char('q')));
    assert!(h.state.should_quit);
    assert!(h.effects.contains(&Effect::Quit));
    assert!(
        h.requests().iter().all(|(_, r)| r.is_read()),
        "quitting issues no command to the server"
    );

    let mut h = Harness::new();
    h.open_default();
    running_turn(&mut h, "trn_1", 1);
    h.action(AppCommand::SendMessage("later".into()));
    h.command("/exit");
    assert!(!h.state.should_quit);
    assert!(
        h.screen(80, 24)
            .contains("1 queued input(s) have not been sent")
    );
    h.event(char_key('y'));
    assert!(h.state.should_quit);
}

// ----- themes, categories, extensions -----------------------------------------------------------

#[test]
fn themes_switch_through_actions() {
    let mut h = Harness::new();
    h.command("/theme light");
    assert_eq!(h.state.ui.theme.0, "light");
    h.command("/theme neon");
    assert!(
        h.last_notice()
            .contains("unknown theme `neon` (available: dark, light, high-contrast, monochrome)")
    );
    assert_eq!(h.state.ui.theme.0, "light");
    h.command("/theme");
    assert_eq!(h.state.ui.theme.0, "high-contrast");
    h.state.ui.terminal.capabilities.color = false;
    h.state.ui.terminal.capabilities.unicode = false;
    let (theme, glyphs) = crate::layouts::appearance(&h.state, &h.registries);
    assert_eq!(
        theme.id.0, "monochrome",
        "no colour: monochrome regardless of the selection"
    );
    assert_eq!(glyphs, crate::themes::Glyphs::ASCII);
    assert!(
        h.screen(80, 24).is_ascii(),
        "ASCII fallback draws no Unicode"
    );
}

#[test]
fn actions_are_classified() {
    let cases = [
        (TuiAction::navigate("help"), ActionCategory::Navigation),
        (
            TuiAction::Ui(UiAction::Activate),
            ActionCategory::Presentation,
        ),
        (
            TuiAction::Client(ClientAction::Refresh),
            ActionCategory::ClientRequest,
        ),
        (
            TuiAction::App(AppCommand::Interrupt),
            ActionCategory::ApplicationCommand,
        ),
        (
            TuiAction::System(SystemAction::Quit),
            ActionCategory::System,
        ),
    ];
    for (action, category) in cases {
        assert_eq!(action.category(), category);
    }
}

mod extension {
    use std::sync::Arc;

    use ratatui::Frame;
    use ratatui::layout::Rect;

    use super::*;
    use crate::actions::ExtensionAction;
    use crate::app::Registries;
    use crate::commands::keybindings::{KeyChord, KeyScope};
    use crate::commands::{CommandCategory, CommandDefinition};
    use crate::extensions::{
        CommandRegistrar, ExtensionGrant, ExtensionView, KeybindingRegistrar, ScreenRegistrar,
        ThemeRegistrar, TuiExtension,
    };
    use crate::navigation::RouteDefinition;
    use crate::screens::{RenderContext, Screen, UpdateContext};
    use crate::state::UiState;
    use crate::themes::ThemeSpec;

    struct NotesScreen;

    impl Screen for NotesScreen {
        fn route(&self) -> RouteDefinition {
            RouteDefinition::new("notes", "Notes", "scratch notes").shortcut("f9")
        }

        fn update(
            &self,
            _: &mut UiState,
            _: &UpdateContext<'_>,
            action: &UiAction,
        ) -> Vec<TuiAction> {
            match action {
                UiAction::Cancel => vec![TuiAction::Navigation(NavAction::Back)],
                UiAction::Activate => vec![TuiAction::App(AppCommand::Interrupt)],
                UiAction::Screen(name) if name == "boom" => panic!("update exploded"),
                _ => Vec::new(),
            }
        }

        fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
            crate::components::widgets::empty_state(frame, area, "notes go here", ctx.theme);
        }
    }

    struct Notes;

    impl TuiExtension for Notes {
        fn id(&self) -> &str {
            "notes"
        }

        fn register_commands(&self, registrar: &mut CommandRegistrar<'_>) {
            registrar.register(
                CommandDefinition::simple(
                    "notes.count",
                    "Count",
                    CommandCategory::System,
                    vec![TuiAction::Extension(ExtensionAction {
                        extension: "notes".into(),
                        name: "count".into(),
                        payload: json!(null),
                    })],
                )
                .slash("count"),
            );
            registrar.register(
                CommandDefinition::simple(
                    "notes.send",
                    "Send",
                    CommandCategory::System,
                    vec![TuiAction::App(AppCommand::SendMessage(
                        "from extension".into(),
                    ))],
                )
                .slash("ext-send"),
            );
            registrar.register(
                CommandDefinition::new("notes.crash", "Crash", CommandCategory::System, |_| {
                    panic!("command exploded")
                })
                .slash("crash"),
            );
            // Taken names are refused.
            registrar.register(
                CommandDefinition::simple(
                    "notes.help",
                    "Help",
                    CommandCategory::System,
                    Vec::new(),
                )
                .slash("help"),
            );
        }

        fn register_keybindings(&self, registrar: &mut KeybindingRegistrar<'_>) {
            registrar.bind(
                KeyScope::Global,
                KeyChord::parse("f8").unwrap(),
                "notes.count",
            );
            registrar.bind(
                KeyScope::Global,
                KeyChord::parse("ctrl+q").unwrap(),
                "notes.count",
            );
        }

        fn register_screens(&self, registrar: &mut ScreenRegistrar<'_>) {
            registrar.register(Arc::new(NotesScreen));
        }

        fn register_themes(&self, registrar: &mut ThemeRegistrar<'_>) {
            registrar.register(&ThemeSpec {
                id: "notes-night".into(),
                base: Some("dark".into()),
                tokens: [("accent".to_owned(), "fg=green bold".to_owned())].into(),
            });
            registrar.register(&ThemeSpec {
                id: "dark".into(),
                ..ThemeSpec::default()
            });
        }

        fn handle_action(
            &self,
            store: &mut serde_json::Value,
            action: &ExtensionAction,
            view: &ExtensionView,
        ) -> Vec<TuiAction> {
            let count = store.as_u64().unwrap_or(0) + 1;
            *store = json!(count);
            vec![
                TuiAction::notify(
                    crate::state::NoticeLevel::Info,
                    format!("{} #{count} on {}", action.name, view.route),
                ),
                TuiAction::System(SystemAction::ForceQuit),
            ]
        }
    }

    fn harness(grant: ExtensionGrant) -> Harness {
        let mut registries = Registries::builtin();
        registries.register_extension(Arc::new(Notes), grant);
        Harness::with_registries(registries, Caps::all())
    }

    #[test]
    fn registration_is_scoped_and_conflicts_are_refused() {
        let h = harness(ExtensionGrant::UI_ONLY);
        let problems = h.registries.problems.join("\n");
        assert!(
            problems.contains("slash command `/help` is already registered"),
            "{problems}"
        );
        assert!(
            problems.contains("Ctrl+q in global is bound to `app.exit`"),
            "{problems}"
        );
        assert!(problems.contains("theme `dark` is built in"), "{problems}");
        let count = h.registries.commands.by_slash("count").unwrap();
        assert_eq!(count.extension.as_deref(), Some("notes"));
        assert_eq!(count.category, CommandCategory::Extension);
        let route = h.registries.navigation.get(&"notes".into()).unwrap();
        assert_eq!(route.extension.as_deref(), Some("notes"));
        assert!(h.registries.themes.get(&"notes-night".into()).is_some());
        assert!(
            h.registries
                .commands
                .by_slash("help")
                .unwrap()
                .extension
                .is_none()
        );
    }

    #[test]
    fn a_registered_screen_is_reachable_without_touching_central_code() {
        let mut h = harness(ExtensionGrant::UI_ONLY);
        h.action(TuiAction::navigate("notes"));
        assert_eq!(h.route(), "notes");
        assert!(h.screen(80, 24).contains("notes go here"));
        h.event(key(KeyCode::Esc));
        assert_eq!(h.route(), routes::CONVERSATION);
        // The route also got a navigation command.
        assert!(h.registries.commands.get(&"nav.notes".into()).is_some());
    }

    #[test]
    fn extension_actions_are_limited_by_the_grant() {
        let mut h = harness(ExtensionGrant::UI_ONLY);
        h.open_default();
        h.event(key(KeyCode::F(8)));
        assert!(h.notices().iter().any(|n| n == "count #1 on conversation"));
        assert!(!h.state.should_quit, "system actions are never admitted");
        assert!(
            h.notices()
                .iter()
                .any(|n| n.contains("not allowed to perform System actions"))
        );
        h.command("/count");
        assert_eq!(
            h.state.ui.extensions["notes"],
            json!(2),
            "the store is private and persistent"
        );
        h.command("/ext-send");
        assert!(start_turn(&h).is_none());
        assert!(
            h.last_notice()
                .contains("not allowed to perform ApplicationCommand actions")
        );

        let mut h = harness(ExtensionGrant {
            application_commands: true,
            client_requests: false,
        });
        h.open_default();
        h.command("/ext-send");
        assert_eq!(
            start_turn(&h).map(|(_, text)| text).as_deref(),
            Some("from extension")
        );
    }

    #[test]
    fn a_panicking_extension_is_disabled_and_the_tui_keeps_running() {
        let mut h = harness(ExtensionGrant::UI_ONLY);
        h.open_default();
        h.command("/crash");
        assert!(
            h.last_notice().contains(
                "extension `notes` failed in a command and was disabled: command exploded"
            )
        );
        h.command("/count");
        assert!(h.last_notice().contains("extension `notes` is disabled"));
        h.action(TuiAction::navigate("notes"));
        assert_eq!(h.route(), routes::CONVERSATION);
        // The rest of the TUI is unaffected.
        h.events(typed("still works")).event(key(KeyCode::Enter));
        assert!(start_turn(&h).is_some());

        let mut h = harness(ExtensionGrant::UI_ONLY);
        h.action(TuiAction::navigate("notes"));
        h.action(TuiAction::screen("boom"));
        assert!(h.last_notice().contains("failed in a screen"));
        assert_eq!(h.route(), routes::CONVERSATION);
    }
}

// ----- rendering at the required sizes ----------------------------------------------------------

fn populated() -> Harness {
    let mut h = Harness::new();
    h.open_default();
    running_turn(&mut h, "trn_1", 1);
    h.emit("item.created", json!({"item": item(SES, "itm_1", 1, "user_message", "completed", json!({"text": "Please fix the flaky test in the parser module"}))}));
    h.emit("item.created", json!({"item": item(SES, "itm_2", 2, "assistant_message", "in_progress", json!({"text": ""}))}));
    h.emit("item.delta", json!({"item_id": "itm_2", "offset": 0, "delta": "日本語 and a very long line ".repeat(20)}));
    h.emit("item.created", json!({"item": item(SES, "itm_3", 3, "command_execution", "completed", json!({"command": "cargo", "arguments": ["test"], "exit_code": 1, "output_excerpt": "line\n".repeat(40)}))}));
    h.emit("item.created", json!({"item": item(SES, "itm_4", 4, "file_change", "completed", json!({"path": "src/a.rs", "change": "modified", "diff": "@@ -1 +1 @@\n-a\n+b", "additions": 1, "deletions": 1}))}));
    h
}

#[test]
fn renders_at_every_required_size_without_overlap() {
    let sizes = [(60, 20), (80, 24), (120, 40), (160, 50)];
    let mut variants: Vec<(&str, Harness)> = Vec::new();
    variants.push(("empty", Harness::new()));
    variants.push(("conversation", populated()));
    let mut queue = populated();
    queue
        .events(typed("line one\nline two\nline three"))
        .event(alt(KeyCode::Enter));
    queue.events(typed("still typing"));
    variants.push(("queue", queue));
    for route in [routes::SESSIONS, routes::APPROVALS, routes::HELP] {
        let mut h = populated();
        h.action(TuiAction::navigate(route));
        variants.push((route, h));
    }
    let mut dialog = populated();
    dialog.emit(
        "permission.requested",
        json!({"approval": approval(SES, "apr_1", &"Delete the whole build directory ".repeat(6))}),
    );
    variants.push(("approval", dialog));
    for (name, h) in &variants {
        for (width, height) in sizes {
            let screen = h.screen(width, height);
            let lines: Vec<&str> = screen.lines().collect();
            assert_eq!(lines.len(), usize::from(height), "{name} {width}x{height}");
            assert!(
                lines[0].starts_with("craft"),
                "{name} {width}x{height}: header\n{screen}"
            );
            let status = lines[lines.len() - 1];
            assert!(
                !status.trim().is_empty() && !status.starts_with(' '),
                "{name} {width}x{height}: status line\n{screen}"
            );
            assert!(
                status.ends_with("F1 help")
                    || status.ends_with("? for shortcuts")
                    || status.ends_with("? help"),
                "{name} {width}x{height}: {status}"
            );
            if *name == "approval" {
                // The prompt takes the composer's place and is never hidden:
                // the request, every option and the keys are on screen.
                for needed in [
                    "Shell command",
                    "1. Yes",
                    "2. No, and tell craft what to do differently",
                    "Enter confirm",
                ] {
                    assert!(
                        screen.contains(needed),
                        "{name} {width}x{height}: `{needed}` visible\n{screen}"
                    );
                }
            } else {
                // The composer is never pushed off screen.
                assert!(
                    lines.iter().any(|line| line.starts_with('❯')),
                    "{name} {width}x{height}: composer\n{screen}"
                );
            }
        }
    }
}

#[test]
fn tiny_and_odd_sizes_never_panic() {
    let h = populated();
    for (width, height) in [
        (1, 1),
        (10, 3),
        (19, 5),
        (20, 2),
        (20, 5),
        (25, 6),
        (39, 30),
        (40, 9),
        (40, 10),
        (300, 2),
        (3, 80),
    ] {
        let screen = h.screen(width, height);
        assert_eq!(screen.lines().count(), usize::from(height));
    }
    assert!(h.screen(10, 3).contains("craft: ter"));
    let mut dialog = populated();
    dialog.emit(
        "permission.requested",
        json!({"approval": approval(SES, "apr_1", "x")}),
    );
    dialog.action(TuiAction::navigate(routes::HELP));
    for (width, height) in [(20, 5), (21, 7), (40, 8)] {
        let _ = dialog.screen(width, height);
    }
}

#[test]
fn long_conversations_scroll_and_stay_bounded() {
    let mut h = Harness::new();
    h.open_default();
    for n in 1..=300u64 {
        h.emit("item.created", json!({"item": item(SES, &format!("itm_{n}"), n, "user_message", "completed", json!({"text": format!("message number {n}")}))}));
    }
    let bottom = h.screen(80, 24);
    assert!(bottom.contains("message number 300") && !bottom.contains("message number 1\n"));
    h.event(key(KeyCode::PageUp));
    let up = h.state.ui.conversation.scroll;
    assert!(up > 0);
    assert!(!h.screen(80, 24).contains("message number 300"));
    h.event(ctrl(KeyCode::Home));
    assert!(h.screen(80, 24).contains("message number 1"));
    let top = h.state.ui.conversation.scroll;
    h.event(key(KeyCode::PageUp));
    assert_eq!(
        h.state.ui.conversation.scroll, top,
        "scroll is clamped at the top"
    );
    h.event(ctrl(KeyCode::End));
    assert_eq!(h.state.ui.conversation.scroll, 0);
}

// ----- interactive features (PRD 07 phase 4) --------------------------------------------------

fn file_item(n: u64, kind: &str, path: &str) -> serde_json::Value {
    json!({"item": item(SES, &format!("itm_f{n}"), n, kind, "completed",
        json!({"path": path, "change": "modified", "additions": 1, "deletions": 0}))})
}

#[test]
fn at_completes_paths_seen_in_the_session_and_says_so() {
    // A server that cannot list workspace files (`workspace.list_files`).
    let caps = Caps {
        controls: crate::state::ControlCaps::default(),
        ..Caps::all()
    };
    let mut h = Harness::with_registries(crate::app::Registries::builtin(), caps);
    h.open_default();
    h.emit(
        "item.created",
        file_item(1, "file_read", "src/parser/mod.rs"),
    );
    h.emit("item.created", file_item(2, "file_change", "src/lexer.rs"));
    h.emit("item.created", file_item(3, "file_read", "docs/guide.md"));
    h.events(typed("look at @src"));
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("src/lexer.rs") && screen.contains("src/parser/mod.rs"),
        "{screen}"
    );
    assert!(
        !screen.contains("  docs/guide.md"),
        "filtered by what was typed\n{screen}"
    );
    assert!(
        screen.contains("paths seen in this session only"),
        "the popup says where the candidates come from\n{screen}"
    );
    // The most recently seen match is first; Tab takes it.
    h.event(key(KeyCode::Tab));
    assert_eq!(h.composer(), "look at @src/lexer.rs ");
    // Enter accepts too instead of sending a half-typed reference.
    h.events(typed("and @par"));
    h.event(key(KeyCode::Enter));
    assert_eq!(
        h.composer(),
        "look at @src/lexer.rs and @src/parser/mod.rs "
    );
    assert!(start_turn(&h).is_none());
    // Esc closes the popup for this text and keeps the draft.
    h.events(typed("@"));
    assert!(
        h.screen(100, 30)
            .contains("paths seen in this session only")
    );
    h.event(key(KeyCode::Esc));
    assert!(
        !h.screen(100, 30)
            .contains("paths seen in this session only")
    );
    assert!(h.composer().ends_with('@'));
}

#[test]
fn slash_popup_lists_commands_and_enter_runs_the_selection() {
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("/he"));
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("/help") && screen.contains("show keys and commands"),
        "{screen}"
    );
    h.event(key(KeyCode::Enter));
    assert_eq!(h.route(), routes::HELP, "Enter runs the prefix match");
    h.event(key(KeyCode::Esc));
    // A command that needs an argument is completed, not run.
    h.events(typed("/mod"));
    h.event(key(KeyCode::Enter));
    assert_eq!(h.composer(), "/mode ");
    // Down selects; unavailable commands are listed with the reason.
    h.event(ctrl(KeyCode::Char('u')));
    h.state.client.caps.controls.set_permission_mode = false;
    h.events(typed("/p"));
    let screen = h.screen(120, 30);
    assert!(
        screen.contains("/plan") && screen.contains("unavailable:"),
        "{screen}"
    );
}

#[test]
fn history_search_finds_older_inputs_and_can_be_cancelled() {
    let mut h = Harness::new();
    h.open_default();
    for text in ["run the parser tests", "fix the lexer", "run clippy"] {
        h.state.ui.conversation.composer.remember(text);
    }
    h.events(typed("draft"));
    h.event(ctrl(KeyCode::Char('r')));
    h.events(typed("run"));
    assert_eq!(h.composer(), "run clippy", "the newest match");
    assert!(
        h.screen(120, 30)
            .contains("search prompts (this workspace): run_")
    );
    h.event(ctrl(KeyCode::Char('r')));
    assert_eq!(
        h.composer(),
        "run the parser tests",
        "Ctrl+R again goes further back"
    );
    // The end keys follow Claude Code (composer-keys spec difference 14):
    // Ctrl+C cancels and restores the input, Esc and Tab keep the match for
    // editing, Enter sends it. Before, Esc restored and Enter only kept.
    h.event(ctrl(KeyCode::Char('c')));
    assert_eq!(h.composer(), "draft", "Ctrl+C restores the draft");
    h.event(ctrl(KeyCode::Char('r')));
    h.events(typed("lexer"));
    h.event(key(KeyCode::Esc));
    assert_eq!(h.composer(), "fix the lexer", "Esc keeps the match");
    assert!(h.state.ui.conversation.search.is_none());
    assert!(start_turn(&h).is_none());
    h.event(ctrl(KeyCode::Char('c')));
    h.event(ctrl(KeyCode::Char('r')));
    h.events(typed("clippy"));
    h.event(key(KeyCode::Enter));
    assert_eq!(
        start_turn(&h).map(|(_, text)| text).as_deref(),
        Some("run clippy"),
        "Enter accepts the match and sends it"
    );
    assert!(h.composer().is_empty());
}

#[test]
fn large_pastes_collapse_to_a_placeholder_and_expand_on_send() {
    let mut h = Harness::new();
    h.open_default();
    let pasted = (1..=20)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    h.events(typed("see: "));
    h.event(TuiEvent::Input(InputEvent::Paste(pasted.clone())));
    assert_eq!(h.composer(), "see: [Pasted text #1 +20 lines]");
    assert!(h.last_notice().contains("is sent in full"));
    h.event(key(KeyCode::Enter));
    assert_eq!(
        start_turn(&h).map(|(_, text)| text),
        Some(format!("see: {pasted}"))
    );
    // Alt+V shows the text in place instead.
    let mut h = Harness::new();
    h.open_default();
    h.event(TuiEvent::Input(InputEvent::Paste(pasted.clone())));
    h.event(alt(KeyCode::Char('v')));
    assert_eq!(h.composer(), pasted);
    // A short paste is inserted as it is.
    let mut h = Harness::new();
    h.event(TuiEvent::Input(InputEvent::Paste("two\nlines".into())));
    assert_eq!(h.composer(), "two\nlines");
}

#[test]
fn a_scrolled_view_stays_put_and_counts_new_items() {
    let mut h = Harness::new();
    h.open_default();
    let message = |n: u64| json!({"item": item(SES, &format!("itm_{n}"), n, "user_message", "completed", json!({"text": format!("message number {n}")}))});
    for n in 1..=60 {
        h.emit("item.created", message(n));
    }
    h.event(key(KeyCode::PageUp));
    h.event(key(KeyCode::PageUp));
    let before = h.screen(80, 24);
    assert!(!before.contains("message number 60"));
    let top_line = before.lines().nth(1).unwrap().to_owned();
    for n in 61..=65 {
        h.emit("item.created", message(n));
    }
    let after = h.screen(80, 24);
    assert_eq!(
        after.lines().nth(1).unwrap(),
        top_line,
        "new content below does not move a scrolled-up view"
    );
    assert!(after.contains("5 new (End follows)"), "{after}");
    // The mouse wheel scrolls too, and End (empty composer) follows again.
    h.event(TuiEvent::Input(InputEvent::Scroll(3)));
    assert!(h.state.ui.conversation.scroll > 0);
    h.event(key(KeyCode::End));
    assert_eq!(h.state.ui.conversation.scroll, 0);
    let tail = h.screen(80, 24);
    assert!(
        tail.contains("message number 65") && !tail.contains("new (End"),
        "{tail}"
    );
}

#[test]
fn the_palette_searches_runs_and_remembers_commands() {
    let mut h = Harness::new();
    h.open_default();
    // Plan mode is not listed by this server: `/plan` is blocked.
    h.state.client.caps.controls.set_permission_mode = false;
    h.event(key(KeyCode::F(2)));
    assert_eq!(h.route(), routes::PALETTE);
    h.events(typed("appr"));
    assert_eq!(h.state.ui.palette.query, "appr");
    assert!(h.composer().is_empty(), "typing goes to the palette");
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("Pending approvals") && screen.contains("/approvals"),
        "{screen}"
    );
    h.event(key(KeyCode::Enter));
    assert_eq!(
        h.route(),
        routes::APPROVALS,
        "Enter runs the selected command"
    );
    h.event(key(KeyCode::Esc));
    // Recently used commands come first for an empty query.
    h.event(key(KeyCode::F(2)));
    let rows =
        crate::screens::palette::rows(&h.registries.commands, &h.registries.keys, &h.state, "");
    assert_eq!(rows[0].id.0, "nav.approvals");
    assert!(rows[0].recent);
    // Commands that cannot run are listed last with the reason, and say so.
    let blocked = rows.iter().find(|row| row.slash == "/plan").unwrap();
    assert!(
        blocked
            .unavailable
            .as_deref()
            .unwrap()
            .contains("`session.set_permission_mode`")
    );
    h.events(typed("plan mode"));
    h.event(key(KeyCode::Enter));
    assert!(
        h.last_notice()
            .contains("`session.set_permission_mode` is not available"),
        "{}",
        h.last_notice()
    );
    // A command with a required argument lands in the composer.
    h.event(key(KeyCode::F(2)));
    h.events(typed("change execution"));
    h.event(key(KeyCode::Enter));
    assert_eq!(h.composer(), "/mode ");
}

#[test]
fn live_deltas_outside_the_event_log_update_the_text_without_advancing_the_sequence() {
    let mut h = Harness::new();
    h.open_default();
    h.emit("item.created", json!({"item": item(SES, "itm_1", 1, "assistant_message", "in_progress", json!({"text": ""}))}));
    let sequence = h.state.view().unwrap().last_sequence;
    for (offset, delta) in [(0u64, "Hello"), (5, " wor"), (5, " wor"), (9, "ld")] {
        h.stream(
            &sid(SES),
            crate::client::intake::live_delta("itm_1".parse().unwrap(), "text", offset, delta),
        );
    }
    let view = h.state.view().unwrap();
    assert_eq!(
        view.items[0].text(),
        Some("Hello world"),
        "duplicates are ignored"
    );
    assert_eq!(
        view.last_sequence, sequence,
        "the durable sequence is untouched"
    );
    assert!(h.screen(80, 24).contains("Hello world"));
    // The durable completion stays authoritative.
    h.emit("item.completed", json!({"item": item(SES, "itm_1", 1, "assistant_message", "completed", json!({"text": "Hello, world."}))}));
    assert_eq!(
        h.state.view().unwrap().items[0].text(),
        Some("Hello, world.")
    );
}

/// The daemon's durable payloads may not decode into this version's typed
/// views (for example `item.created` as `{item_id, kind, ordinal, payload}`
/// instead of `{item}`). The projection then reloads the authoritative
/// snapshot, keeps text streamed live, and live deltas continue.
#[test]
fn an_undecodable_payload_reloads_the_snapshot_and_keeps_streaming() {
    let is_refresh = |r: &ClientRequest| matches!(r, ClientRequest::RefreshSnapshot { .. });
    let mut h = Harness::new();
    h.open_default();
    h.emit(
        "item.created",
        json!({"item_id": "itm_1", "kind": "assistant_message", "ordinal": 1,
               "payload": {"type": "assistant_message", "text": ""}}),
    );
    // A second undecodable event while the first refresh is in flight asks
    // for one more after it, not for a parallel one.
    h.emit("turn.started", json!({}));
    let refreshes: Vec<_> = h
        .requests()
        .into_iter()
        .filter(|(_, r)| is_refresh(r))
        .collect();
    assert_eq!(refreshes.len(), 1, "one refresh in flight: {refreshes:?}");
    let (id, _) = h.take_request(is_refresh).unwrap();

    let mut fresh = snapshot(session(SES, "Fix the bug", "running"), 2);
    fresh.items = vec![
        serde_json::from_value(item(
            SES,
            "itm_1",
            1,
            "assistant_message",
            "in_progress",
            json!({"text": ""}),
        ))
        .unwrap(),
    ];
    h.respond(id, ResponseData::Snapshot(Box::new(fresh.clone())));
    let view = h.state.view().unwrap();
    assert_eq!(view.last_sequence, 2);
    assert_eq!(view.session.status.as_str(), "running");
    assert_eq!(h.state.client.subscription.as_ref().unwrap().refreshes, 1);
    let (again, _) = h
        .take_request(is_refresh)
        .expect("the wanted second refresh");

    // Live text streams into the reloaded item and survives the next refresh.
    for (offset, delta) in [(0u64, "Hello"), (5, " world")] {
        h.stream(
            &sid(SES),
            crate::client::intake::live_delta("itm_1".parse().unwrap(), "text", offset, delta),
        );
    }
    h.respond(again, ResponseData::Snapshot(Box::new(fresh)));
    assert_eq!(h.state.view().unwrap().items[0].text(), Some("Hello world"));
    assert!(h.screen(80, 24).contains("Hello world"));
    assert!(
        h.take_request(is_refresh).is_none(),
        "nothing more was wanted"
    );

    // A snapshot older than the stream is not applied; another is asked for.
    h.emit(
        "item.completed",
        json!({"item_id": "itm_1", "payload": {"text": "Hello world!"}}),
    );
    let (id, _) = h.take_request(is_refresh).unwrap();
    let stale = snapshot(session(SES, "Fix the bug", "running"), 1);
    h.respond(id, ResponseData::Snapshot(Box::new(stale)));
    assert_eq!(h.state.view().unwrap().last_sequence, 3);
    let (id, _) = h
        .take_request(is_refresh)
        .expect("a newer snapshot is requested");
    let mut done = snapshot(session(SES, "Fix the bug", "completed"), 3);
    done.items = vec![
        serde_json::from_value(item(
            SES,
            "itm_1",
            1,
            "assistant_message",
            "completed",
            json!({"text": "Hello world!"}),
        ))
        .unwrap(),
    ];
    h.respond(id, ResponseData::Snapshot(Box::new(done)));
    assert_eq!(
        h.state.view().unwrap().items[0].text(),
        Some("Hello world!")
    );
}

/// `permission.approved` naming the approval only by id (the daemon's own
/// payload) still closes the prompt and says who decided.
#[test]
fn an_approval_resolved_by_id_closes_the_prompt_and_names_the_decider() {
    let mut fresh = snapshot(session(SES, "Fix the bug", "waiting_for_approval"), 0);
    fresh.pending_approvals = vec![approval_dto(SES, "apr_1", "Run the tests")];
    let mut h = Harness::new();
    h.open(fresh);
    assert!(h.screen(80, 24).contains("1. Yes"));
    h.emit(
        "permission.approved",
        json!({"approval_id": "apr_1", "decisions": [{
            "approval_id": "apr_1", "decided_by": "usr_alice", "client_id": "cli_1",
            "decision": "approve", "decided_at": TS
        }]}),
    );
    let view = h.state.view().unwrap();
    assert!(view.pending_approvals.is_empty());
    assert_eq!(view.undecodable_events, 0);
    assert!(!h.screen(80, 24).contains("1. Yes"));
    assert!(
        h.notices()
            .iter()
            .any(|n| n.contains("approved by usr_alice")),
        "{:?}",
        h.notices()
    );
}

/// Live text can arrive before the durable `item.created` of its item: it
/// is shown in a provisional item, survives a refresh, and the recorded
/// item replaces it.
#[test]
fn text_streamed_before_its_item_exists_is_shown_and_then_replaced() {
    let mut h = Harness::new();
    h.open_default();
    for (offset, delta) in [(0u64, "Early "), (6, "words")] {
        h.stream(
            &sid(SES),
            crate::client::intake::live_delta("itm_7".parse().unwrap(), "text", offset, delta),
        );
    }
    assert_eq!(h.state.view().unwrap().items[0].text(), Some("Early words"));
    assert!(h.screen(80, 24).contains("Early words"));
    // A refresh before the item is recorded keeps it.
    h.emit("turn.started", json!({}));
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::RefreshSnapshot { .. }))
        .unwrap();
    h.respond(
        id,
        ResponseData::Snapshot(Box::new(snapshot(
            session(SES, "Fix the bug", "running"),
            1,
        ))),
    );
    assert_eq!(h.state.view().unwrap().items[0].text(), Some("Early words"));
    // The recorded item is authoritative.
    h.emit(
        "item.created",
        json!({"item": item(SES, "itm_7", 3, "assistant_message", "completed", json!({"text": "Early words, final."}))}),
    );
    let view = h.state.view().unwrap();
    assert_eq!(view.items.len(), 1);
    assert_eq!(view.items[0].text(), Some("Early words, final."));
}

/// A session that starts waiting for an approval this client has not seen
/// reloads the snapshot, which carries the pending request.
#[test]
fn waiting_for_an_unseen_approval_reloads_the_snapshot() {
    let is_refresh = |r: &ClientRequest| matches!(r, ClientRequest::RefreshSnapshot { .. });
    let mut h = Harness::new();
    h.open_default();
    h.emit(
        "session.status.changed",
        json!({"from": "running", "to": "waiting_for_approval"}),
    );
    let (id, _) = h.take_request(is_refresh).expect("a refresh");
    let mut fresh = snapshot(session(SES, "Fix the bug", "waiting_for_approval"), 1);
    fresh.pending_approvals = vec![approval_dto(SES, "apr_1", "Run the tests")];
    h.respond(id, ResponseData::Snapshot(Box::new(fresh)));
    assert_eq!(h.state.view().unwrap().pending_approvals.len(), 1);
    assert!(h.screen(80, 24).contains("1. Yes"));
    // Known already: no further refresh.
    h.emit(
        "session.status.changed",
        json!({"from": "running", "to": "waiting_for_approval"}),
    );
    assert!(h.take_request(is_refresh).is_none());
}

#[test]
fn an_observer_sees_the_request_read_only() {
    let mut h = Harness::new();
    h.open_default();
    let attachment = json!({
        "id": "att_1", "session_id": SES, "client_id": "cli_me", "access_level": "observer",
        "last_acknowledged_sequence": 0, "connected_at": TS, "last_seen_at": TS
    });
    h.emit("session.attached", json!({"attachment": attachment}));
    h.state.client.subscription.as_mut().unwrap().attachment = Some("att_1".parse().unwrap());
    h.emit(
        "permission.requested",
        json!({"approval": approval(SES, "apr_1", "Push to origin")}),
    );
    let screen = h.screen(100, 30);
    assert!(screen.contains("Waiting for an approver"), "{screen}");
    assert!(!screen.contains("1. Yes"), "{screen}");
    h.event(char_key('a'));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::DecideApproval { .. }))
            .is_none()
    );
    assert!(h.last_notice().contains("without the right to decide"));
}

#[test]
fn a_prompt_that_interrupts_typing_does_not_take_the_next_key_as_a_decision() {
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("please rename the "));
    let mut request = approval(SES, "apr_1", "Read a file");
    request["risk_level"] = json!("low");
    h.emit("permission.requested", json!({"approval": request}));
    // The next letter of the sentence happens to be a decision key.
    h.event(char_key('a'));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::DecideApproval { .. }))
            .is_none(),
        "the first key after the prompt appeared decides nothing"
    );
    assert!(h.last_notice().contains("press the key again"));
    assert_eq!(
        h.composer(),
        "please rename the ",
        "and the draft is untouched"
    );
    // A deliberate second press decides.
    h.event(char_key('a'));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::DecideApproval { .. }))
            .is_some()
    );
}

#[test]
fn notifications_have_their_own_rows_and_never_cover_a_dialog() {
    let mut h = Harness::new();
    h.open_default();
    h.command("/archive");
    assert!(matches!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Confirm { .. })
    ));
    h.action(TuiAction::notify(NoticeLevel::Error, "the server said no"));
    for (width, height) in [(60, 20), (80, 24), (120, 40)] {
        let screen = h.screen(width, height);
        let lines: Vec<&str> = screen.lines().collect();
        assert!(screen.contains("y confirm   n / Esc cancel"), "{screen}");
        assert!(screen.contains("Archive session?"), "{screen}");
        let notice = lines
            .iter()
            .position(|l| l.contains("error: the server said no"))
            .unwrap();
        assert_eq!(
            notice,
            lines.len() - 2,
            "directly above the status line\n{screen}"
        );
    }
    // Errors stay until dismissed; information leaves by itself.
    h.event(key(KeyCode::Esc));
    h.event(TuiEvent::Timer(now() + Duration::seconds(60)));
    assert!(h.screen(80, 24).contains("the server said no"));
    h.event(key(KeyCode::Esc));
    assert!(!h.screen(80, 24).contains("the server said no"));
    h.action(TuiAction::notify(NoticeLevel::Info, "just so you know"));
    assert!(h.screen(80, 24).contains("just so you know"));
    h.event(TuiEvent::Timer(now() + Duration::seconds(70)));
    assert!(!h.screen(80, 24).contains("just so you know"));
}

// ----- properties -------------------------------------------------------------------------------

fn arbitrary_event() -> impl Strategy<Value = TuiEvent> {
    let keys = prop_oneof![
        any::<char>().prop_map(KeyCode::Char),
        Just(KeyCode::Enter),
        Just(KeyCode::Esc),
        Just(KeyCode::Tab),
        Just(KeyCode::BackTab),
        Just(KeyCode::Backspace),
        Just(KeyCode::Delete),
        Just(KeyCode::Up),
        Just(KeyCode::Down),
        Just(KeyCode::Left),
        Just(KeyCode::Right),
        Just(KeyCode::Home),
        Just(KeyCode::End),
        Just(KeyCode::PageUp),
        Just(KeyCode::PageDown),
        (1u8..12).prop_map(KeyCode::F),
    ];
    prop_oneof![
        6 => (keys, 0u8..4).prop_map(|(code, modifier)| match modifier {
            1 => ctrl(code),
            2 => alt(code),
            _ => key(code),
        }),
        1 => "\\PC{0,20}".prop_map(|text| TuiEvent::Input(InputEvent::Paste(text))),
        1 => (0u16..200, 0u16..60).prop_map(|(w, h)| TuiEvent::Terminal(TerminalEvent::Resize(w, h))),
        1 => (0i64..100).prop_map(|s| TuiEvent::Timer(now() + Duration::seconds(s))),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Arbitrary input never panics the dispatcher or the renderer, and every
    /// bounded collection stays bounded.
    #[test]
    fn dispatcher_and_renderer_survive_arbitrary_input(
        events in proptest::collection::vec(arbitrary_event(), 0..120),
        with_session in any::<bool>(),
        with_approval in any::<bool>(),
    ) {
        let mut h = Harness::new();
        if with_session {
            h.open_default();
            running_turn(&mut h, "trn_1", 1);
            if with_approval {
                h.emit("permission.requested", json!({"approval": approval(SES, "apr_1", "Do it")}));
            }
        }
        for (index, event) in events.into_iter().enumerate() {
            h.event(event);
            if h.state.should_quit {
                break;
            }
            prop_assert!(h.state.ui.conversation.queue.len() <= MAX_QUEUED_INPUTS);
            prop_assert!(h.state.ui.notifications.toasts.len() <= MAX_TOASTS);
            prop_assert!(h.state.client.pending.len() <= crate::state::client::MAX_PENDING_REQUESTS);
            prop_assert!(h.state.ui.navigation.back_stack().len() <= crate::navigation::MAX_BACK_STACK);
            if index % 8 == 0 {
                let (width, height) = h.state.ui.terminal.size;
                let _ = h.screen(width, height);
            }
        }
    }

    /// The reducer is deterministic: the same events produce the same state.
    #[test]
    fn dispatch_is_deterministic(events in proptest::collection::vec(arbitrary_event(), 0..60)) {
        let run = |events: &[TuiEvent]| {
            let mut h = Harness::new();
            h.open_default();
            for event in events {
                h.event(event.clone());
            }
            (h.state, h.effects)
        };
        let (state_a, effects_a) = run(&events);
        let (state_b, effects_b) = run(&events);
        prop_assert_eq!(state_a, state_b);
        prop_assert_eq!(effects_a, effects_b);
    }
}

// ----- rewind (ADR 0021) ----------------------------------------------------------------------

fn checkpoint(n: u64, prompt: &str, files: u32) -> craft_protocol::methods::TurnCheckpoint {
    craft_protocol::methods::TurnCheckpoint {
        turn_id: format!("trn_01926f1c-3b7a-7d2e-8c11-5a4b9e0f7d{n:02}")
            .parse()
            .unwrap(),
        ordinal: n,
        status: craft_protocol::dto::TurnStatus::Completed,
        prompt: Some(prompt.to_owned()),
        created_at: now(),
        files_changed: files,
        files_created: 0,
        files_deleted: 0,
        not_restorable: 0,
        shell_caveat: false,
    }
}

fn rewind_result(applied: bool, conflicts: u32) -> craft_protocol::methods::SessionRewindResult {
    craft_protocol::methods::SessionRewindResult {
        rewind_id: applied.then(|| "rwd_1".to_owned()),
        applied,
        forked_session_id: None,
        files: vec![craft_protocol::methods::FileRestore {
            path: "a.txt".to_owned(),
            action: Some(craft_protocol::methods::FileRestoreAction::Rewritten),
            status: if applied {
                craft_protocol::methods::FileRestoreStatus::Restored
            } else {
                craft_protocol::methods::FileRestoreStatus::Conflict
            },
            reason: None,
        }],
        conflicts,
        shell_caveat: false,
        prompt: Some("second prompt".to_owned()),
    }
}

#[test]
fn esc_esc_on_an_empty_idle_composer_opens_the_rewind_picker_and_restores_code() {
    let mut h = Harness::new();
    h.open_default();
    h.event(key(KeyCode::Esc));
    assert!(
        h.requests()
            .iter()
            .all(|(_, r)| !matches!(r, ClientRequest::ListCheckpoints { .. })),
        "one Esc does not open the picker"
    );
    h.event(key(KeyCode::Esc));
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::ListCheckpoints { .. }))
        .expect("the second Esc lists checkpoints");
    assert!(matches!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Rewind(_))
    ));
    h.respond(
        id,
        ResponseData::Checkpoints(vec![
            checkpoint(1, "first prompt", 1),
            checkpoint(2, "second prompt", 2),
        ]),
    );
    // The newest prompt is selected; Enter shows the choices; Down Down picks
    // "Restore code".
    h.event(key(KeyCode::Enter));
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Enter));
    assert!(h.state.ui.overlays.dialog.is_none(), "the picker closes");
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::Rewind { .. }))
        .expect("session.rewind");
    let ClientRequest::Rewind {
        to_turn_id,
        mode,
        force,
        ..
    } = request
    else {
        unreachable!()
    };
    assert_eq!(
        to_turn_id.as_str(),
        "trn_01926f1c-3b7a-7d2e-8c11-5a4b9e0f7d02"
    );
    assert_eq!(mode, craft_protocol::methods::RewindMode::Code);
    assert!(!force);
    h.respond(id, ResponseData::Rewound(Box::new(rewind_result(true, 0))));
    assert!(
        h.last_notice().contains("Restored 1 file(s)"),
        "{}",
        h.last_notice()
    );
    assert_eq!(
        h.state.ui.conversation.composer.text(),
        "second prompt",
        "the prompt returns to the composer"
    );
}

#[test]
fn rewind_conflicts_ask_before_forcing_and_a_draft_blocks_esc_esc() {
    let mut h = Harness::new();
    h.open_default();
    h.command("/rewind");
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::ListCheckpoints { .. }))
        .unwrap();
    h.respond(
        id,
        ResponseData::Checkpoints(vec![checkpoint(1, "only prompt", 1)]),
    );
    h.event(key(KeyCode::Enter));
    h.event(key(KeyCode::Enter));
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::Rewind { .. }))
        .unwrap();
    h.respond(id, ResponseData::Rewound(Box::new(rewind_result(false, 1))));
    assert!(matches!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Confirm { .. })
    ));
    h.event(char_key('y'));
    let (_, request) = h
        .take_request(|r| matches!(r, ClientRequest::Rewind { .. }))
        .expect("forced rewind");
    assert!(matches!(request, ClientRequest::Rewind { force: true, .. }));

    // With text in the composer Esc Esc never opens the picker (it clears
    // the draft instead; a third Esc only arms the picker again).
    let mut h = Harness::new();
    h.open_default();
    h.event(char_key('x'));
    h.event(key(KeyCode::Esc));
    h.event(key(KeyCode::Esc));
    assert!(h.composer().is_empty());
    h.event(key(KeyCode::Esc));
    assert!(h.state.ui.overlays.dialog.is_none());
    assert!(
        h.requests()
            .iter()
            .all(|(_, r)| !matches!(r, ClientRequest::ListCheckpoints { .. }))
    );
}
