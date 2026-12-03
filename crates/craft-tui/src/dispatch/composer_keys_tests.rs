//! Dispatcher tests of the composer keys: Up, Down, Ctrl+P, Ctrl+N, Esc,
//! send now and the history search, with and without queued inputs.
//!
//! The target behaviour is Claude Code's, as specified in
//! `docs/research/tui/claude-code-composer-keys.md`. Each test names the
//! acceptance criterion (`AC n`, section 4), the difference (`Δn`,
//! section 5) or the state-table cell (`U6`, `E2`, ...) it covers. Where the
//! spec's evidence is Inferred or Unknown the test says which stage of
//! `scripts/research/probe-composer-keys.sh` will settle it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};

use crate::client::{ClientRequest, ResponseData, SessionOp};
use crate::components::vim::Vim;
use crate::events::{ErrorClass, FailureKind, InputEvent, TuiEvent, TuiFailure};
use crate::screens::conversation::completion;
use crate::testing::fixtures::{Harness, SES, item, turn, turn_dto};
use crate::testing::{alt, char_key, ctrl, key, typed};

/// The two spellings of Up and Down (AC 10, Δ7): every scenario that takes
/// `keys` runs once with the arrows and once with Ctrl+P / Ctrl+N.
#[derive(Clone)]
struct Keys {
    up: TuiEvent,
    down: TuiEvent,
    name: &'static str,
}

fn both() -> [Keys; 2] {
    [
        Keys {
            up: key(KeyCode::Up),
            down: key(KeyCode::Down),
            name: "Up/Down",
        },
        Keys {
            up: ctrl(KeyCode::Char('p')),
            down: ctrl(KeyCode::Char('n')),
            name: "Ctrl+P/Ctrl+N",
        },
    ]
}

fn open() -> Harness {
    let mut h = Harness::new();
    h.open_default();
    h
}

fn running(h: &mut Harness) {
    h.emit(
        "turn.started",
        json!({"turn": turn(SES, "trn_1", 1, "running")}),
    );
}

fn end_turn(h: &mut Harness, status: &str) {
    h.emit(
        "turn.completed",
        json!({"turn": turn(SES, "trn_1", 1, status)}),
    );
}

/// An item of the running turn.
fn turn_item(h: &mut Harness, n: u64, kind: &str, status: &str, payload: Value) {
    let mut value = item(SES, &format!("itm_{n}"), n, kind, status, payload);
    value["turn_id"] = json!("trn_1");
    let event = if status == "completed" {
        "item.completed"
    } else {
        "item.started"
    };
    h.emit(event, json!({"item": value}));
}

fn queue(h: &mut Harness, texts: &[&str]) {
    for text in texts {
        h.events(typed(text)).event(key(KeyCode::Enter));
    }
    assert_eq!(h.state.ui.conversation.queue.len(), texts.len());
}

fn queued(h: &Harness) -> Vec<String> {
    h.state
        .ui
        .conversation
        .queue
        .iter()
        .map(|q| q.text.clone())
        .collect()
}

fn history(h: &Harness) -> Vec<String> {
    h.state
        .ui
        .conversation
        .composer
        .history()
        .cloned()
        .collect()
}

fn remember(h: &mut Harness, texts: &[&str]) {
    for text in texts {
        h.state.ui.conversation.composer.remember(text);
    }
}

fn started(h: &Harness) -> Vec<String> {
    h.requests()
        .into_iter()
        .filter_map(|(_, r)| match r {
            ClientRequest::StartTurn { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn steered(h: &Harness) -> Vec<String> {
    h.requests()
        .into_iter()
        .filter_map(|(_, r)| match r {
            ClientRequest::Steer { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn interrupted(h: &Harness) -> bool {
    h.requests().iter().any(|(_, r)| {
        matches!(
            r,
            ClientRequest::SessionOp {
                op: SessionOp::Interrupt,
                ..
            }
        )
    })
}

fn cursor(h: &Harness) -> (usize, usize) {
    h.state.ui.conversation.composer.cursor()
}

fn browsing(h: &Harness) -> bool {
    h.state.ui.conversation.composer.browsing_history()
}

fn menu_open(h: &Harness) -> bool {
    completion::completion(&h.state, &h.registries.commands).is_some()
}

// ----- Up with queued inputs ---------------------------------------------------------------

// AC 1, Δ1, cell U2 (Observed for two messages, UX 11.4).
#[test]
fn up_on_an_empty_composer_takes_back_every_queued_input() {
    for keys in both() {
        let mut h = open();
        remember(&mut h, &["an older prompt"]);
        running(&mut h);
        queue(&mut h, &["a", "b"]);
        h.event(keys.up.clone());
        assert_eq!(
            h.composer(),
            "a\nb",
            "{}: one per line, in queue order",
            keys.name
        );
        assert!(queued(&h).is_empty(), "{}", keys.name);
        assert!(!browsing(&h), "{}: the history is not opened", keys.name);
        // Enter queues the result again as one entry.
        h.event(key(KeyCode::Enter));
        assert_eq!(queued(&h), ["a\nb"], "{}", keys.name);
        assert!(started(&h).is_empty() && steered(&h).is_empty());
    }
}

// AC 2, Δ2, cell U6. The order and the separator are Documented; the
// cursor (end of the queued block) is the spec's default: unverified until
// `probe-composer-keys.sh` stage Q2.
#[test]
fn up_from_the_first_row_takes_the_queue_back_ahead_of_the_draft() {
    for keys in both() {
        let mut h = open();
        running(&mut h);
        queue(&mut h, &["a", "b"]);
        h.events(typed("c"));
        h.event(keys.up.clone());
        assert_eq!(h.composer(), "a\nb\nc", "{}", keys.name);
        assert!(queued(&h).is_empty());
        assert_eq!(cursor(&h), (1, 1), "{}: after the queued block", keys.name);
        // One undo step brings the draft back as it was.
        h.event(ctrl(KeyCode::Char('z')));
        assert_eq!(h.composer(), "c");
    }
}

// AC 3, cell U7 (probe Q3).
#[test]
fn up_moves_the_cursor_first_and_takes_back_only_from_the_first_row() {
    for keys in both() {
        let mut h = open();
        running(&mut h);
        queue(&mut h, &["a"]);
        h.events(typed("x")).event(ctrl(KeyCode::Char('j')));
        h.events(typed("y"));
        assert_eq!(cursor(&h), (1, 1));
        h.event(keys.up.clone());
        assert_eq!(cursor(&h), (0, 1), "{}: the cursor moves", keys.name);
        assert_eq!(h.composer(), "x\ny");
        assert_eq!(queued(&h), ["a"], "{}: the queue is untouched", keys.name);
        h.event(keys.up.clone());
        assert_eq!(h.composer(), "a\nx\ny", "{}", keys.name);
        assert!(queued(&h).is_empty());
    }
}

// Cell U12 (Inferred; probe Q5): take-back wins over the history, and
// nothing that was on screen is lost.
#[test]
fn take_back_wins_while_a_history_entry_is_shown() {
    let mut h = open();
    remember(&mut h, &["recalled"]);
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "recalled");
    running(&mut h);
    h.action(crate::actions::AppCommand::SendMessage("queued".into()));
    assert_eq!(queued(&h), ["queued"]);
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "queued\nrecalled");
    assert!(queued(&h).is_empty());
}

// Δ1, cell U22: Alt+Up is a craft alias of the same take-back, from any row.
#[test]
fn alt_up_takes_the_queue_back_from_any_row() {
    let mut h = open();
    running(&mut h);
    queue(&mut h, &["a", "b"]);
    h.events(typed("x")).event(ctrl(KeyCode::Char('j')));
    h.events(typed("y"));
    h.event(alt(KeyCode::Up));
    assert_eq!(h.composer(), "a\nb\nx\ny");
    assert!(queued(&h).is_empty());
    h.event(alt(KeyCode::Up));
    assert_eq!(h.last_notice(), "No input is queued");
}

// Cell D2 (Documented by omission; probe Q4): Down has no queue function.
#[test]
fn down_leaves_the_queue_alone() {
    for keys in both() {
        let mut h = open();
        running(&mut h);
        queue(&mut h, &["a"]);
        h.event(keys.down.clone());
        assert_eq!(queued(&h), ["a"], "{}", keys.name);
        assert!(h.composer().is_empty());
    }
}

// Δ20, cell U15 (Unknown; probe V2): vim's `k` at the first line is the
// same Up, so it takes the queue back before it reaches the history.
#[test]
fn vim_k_and_j_at_the_edges_are_up_and_down() {
    let mut h = open();
    h.state.ui.conversation.vim = Some(Vim::default());
    remember(&mut h, &["older"]);
    h.events(typed("draft")).event(key(KeyCode::Esc));
    h.event(char_key('k'));
    assert_eq!(h.composer(), "older", "k on the first line: history");
    h.event(char_key('j'));
    assert_eq!(
        h.composer(),
        "draft",
        "j on the last line: back to the draft"
    );
    running(&mut h);
    h.action(crate::actions::AppCommand::SendMessage("queued".into()));
    h.event(char_key('k'));
    assert_eq!(h.composer(), "queued\ndraft", "the queue comes first");
    assert!(queued(&h).is_empty());
}

// ----- Up and Down without a queue -----------------------------------------------------------

// AC 4, cells U5 and D5. The cursor after the draft is restored is Unknown
// (probe H2).
#[test]
fn history_from_the_first_row_keeps_the_draft_and_shows_the_rule_label() {
    for keys in both() {
        let mut h = open();
        remember(&mut h, &["first", "second"]);
        h.events(typed("x")).event(ctrl(KeyCode::Char('j')));
        h.events(typed("y"));
        h.event(keys.up.clone());
        assert_eq!(h.composer(), "x\ny", "{}: row 2 to row 1", keys.name);
        assert!(!h.screen(80, 24).contains("History"));
        h.event(keys.up.clone());
        assert_eq!(h.composer(), "second", "{}", keys.name);
        assert!(h.screen(80, 24).contains("History 2/2"), "{}", keys.name);
        h.event(keys.down.clone());
        assert_eq!(h.composer(), "x\ny", "{}: the draft is back", keys.name);
        assert!(!h.screen(80, 24).contains("History"), "{}", keys.name);
    }
}

// AC 5, Δ8, cells U4 and D3 (changelog 2.1.169; probe M3): a wrapped line is
// walked row by row at the width the composer is drawn with.
#[test]
fn a_wrapped_line_is_walked_by_displayed_row_before_the_history() {
    for keys in both() {
        let mut h = open();
        remember(&mut h, &["older"]);
        h.event(TuiEvent::Terminal(crate::events::TerminalEvent::Resize(
            42, 24,
        )));
        // The field is 40 cells wide: 100 characters take three rows.
        let line = "abcdefghij".repeat(10);
        h.events(typed(&line));
        assert_eq!(cursor(&h), (0, 100));
        h.event(keys.up.clone());
        assert_eq!(cursor(&h), (0, 60), "{}: one displayed row up", keys.name);
        assert_eq!(h.composer(), line, "{}: no history yet", keys.name);
        h.event(keys.up.clone());
        assert_eq!(cursor(&h), (0, 20), "{}", keys.name);
        assert!(!browsing(&h));
        h.event(keys.down.clone());
        assert_eq!(cursor(&h), (0, 60), "{}: and down again", keys.name);
        h.event(keys.up.clone());
        h.event(keys.up.clone());
        assert_eq!(h.composer(), "older", "{}: from the first row", keys.name);
    }
}

// AC 6, Δ10, cells U10 and D6 (changelog 2.1.149; probe H3).
#[test]
fn an_edit_to_a_recalled_entry_survives_further_up_and_down() {
    for keys in both() {
        let mut h = open();
        remember(&mut h, &["e1", "e2"]);
        h.events(typed("draft"));
        h.event(keys.up.clone());
        assert_eq!(h.composer(), "e2");
        h.event(char_key('!'));
        h.event(keys.up.clone());
        assert_eq!(h.composer(), "e1", "{}", keys.name);
        h.event(keys.down.clone());
        assert_eq!(h.composer(), "e2!", "{}: the edit is kept", keys.name);
        h.event(keys.down.clone());
        assert_eq!(h.composer(), "draft", "{}: the original draft", keys.name);
    }
}

// AC 7, Δ12, cell U14 (Inferred from changelog 2.1.268 and 2.1.300; probe
// H4). Written before the fix: without it the recalled `/model` opened the
// command menu and the second Up moved the menu selection instead.
#[test]
fn a_recalled_command_opens_no_menu_until_it_is_edited() {
    for keys in both() {
        let mut h = open();
        remember(&mut h, &["older", "/model", "look at @src"]);
        h.event(keys.up.clone());
        assert_eq!(h.composer(), "look at @src");
        assert!(!menu_open(&h), "{}: no path menu on recall", keys.name);
        h.event(keys.up.clone());
        assert_eq!(h.composer(), "/model");
        assert!(!menu_open(&h), "{}: no command menu on recall", keys.name);
        h.event(keys.up.clone());
        assert_eq!(h.composer(), "older", "{}: Up keeps walking", keys.name);
        h.event(keys.down.clone());
        assert_eq!(h.composer(), "/model");
        assert!(!menu_open(&h), "{}", keys.name);
        // An edit opens it, and then Up and Down belong to the menu.
        h.event(key(KeyCode::End));
        h.event(key(KeyCode::Backspace));
        assert_eq!(h.composer(), "/mode");
        assert!(menu_open(&h), "{}: typing opens the menu", keys.name);
        h.event(keys.up.clone());
        assert_eq!(h.composer(), "/mode", "{}: the menu has the key", keys.name);
    }
}

// Δ11. Numbering per the spec's expectation for probes H1 and H2 (`3/3`,
// `2/3`, `1/3`, stays at `1/3`, gone at the draft): unverified until
// `probe-composer-keys.sh` stages H1 and H2.
#[test]
fn the_rule_shows_the_history_position() {
    let mut h = open();
    remember(&mut h, &["one", "two", "three"]);
    for expected in ["History 3/3", "History 2/3", "History 1/3", "History 1/3"] {
        h.event(key(KeyCode::Up));
        assert!(h.screen(80, 24).contains(expected), "{expected}");
    }
    for _ in 0..3 {
        h.event(key(KeyCode::Down));
    }
    assert!(h.composer().is_empty());
    assert!(!h.screen(80, 24).contains("History"));
}

// ----- queue lifecycle -----------------------------------------------------------------------

// Δ3 and Δ18, cell E1 (Observed, capture 21).
#[test]
fn queued_inputs_are_listed_with_the_send_now_keys_and_the_placeholder_changes() {
    let mut h = open();
    running(&mut h);
    assert!(h.screen(80, 24).contains("Message craft"));
    queue(
        &mut h,
        &["when finished, print the branch name", "second item"],
    );
    let screen = h.screen(80, 24);
    assert!(
        screen.contains("❯ when finished, print the branch name"),
        "{screen}"
    );
    assert!(screen.contains("  second item"), "{screen}");
    assert!(
        screen.contains("⎿  Queued · ctrl+x ctrl+s to send now"),
        "{screen}"
    );
    assert!(
        screen.contains("Press up to edit queued messages"),
        "{screen}"
    );
    // With a draft the placeholder is gone; without a queue it is the usual one.
    h.event(key(KeyCode::Up));
    let screen = h.screen(80, 24);
    assert!(!screen.contains("Press up to edit"), "{screen}");
    assert!(!screen.contains("⎿  Queued"), "{screen}");
}

// AC 9, Δ17, cell E7 (changelog 2.1.234, 2.1.295).
#[test]
fn a_queued_input_enters_the_history_when_it_is_sent_or_taken_back() {
    // Dropped: it never was in the history.
    let mut h = open();
    running(&mut h);
    queue(&mut h, &["a", "b"]);
    assert!(history(&h).is_empty(), "not while it is queued");
    h.command("/unqueue");
    assert_eq!(
        history(&h),
        ["/unqueue"],
        "only the command itself: the dropped inputs leave no phantom entry"
    );

    // Taken back: one entry per message.
    let mut h = open();
    running(&mut h);
    queue(&mut h, &["a", "b"]);
    h.event(key(KeyCode::Up));
    assert_eq!(history(&h), ["a", "b"]);

    // Delivered at the end of the turn: once each.
    let mut h = open();
    running(&mut h);
    queue(&mut h, &["a", "b"]);
    end_turn(&mut h, "completed");
    assert_eq!(history(&h), ["a", "b"]);

    // Sent directly: as before.
    let mut h = open();
    h.events(typed("direct")).event(key(KeyCode::Enter));
    assert_eq!(started(&h), ["direct"]);
    assert_eq!(history(&h), ["direct"]);
}

// Δ5, cell E6 (Documented order; one newline-joined message is Inferred
// from changelog 2.1.78 and capture 22: probe E3).
#[test]
fn the_queue_is_delivered_as_one_message_when_the_turn_ends() {
    let mut h = open();
    running(&mut h);
    queue(&mut h, &["a", "b", "c"]);
    assert!(started(&h).is_empty());
    end_turn(&mut h, "completed");
    assert_eq!(
        started(&h),
        ["a\nb\nc"],
        "typing order, joined by line breaks"
    );
    assert!(queued(&h).is_empty());
    assert_eq!(
        h.state.ui.conversation.sending.as_ref().unwrap().text,
        "a\nb\nc"
    );
}

// Δ5: commands keep running one at a time at the end of the turn. A queued
// skill activation is a command.
#[test]
fn a_queued_skill_activation_is_not_merged_into_a_message() {
    let mut h = open();
    running(&mut h);
    queue(&mut h, &["a"]);
    let activation = craft_protocol::dto::SkillActivation {
        name: "review".into(),
        arguments: None,
    };
    h.state
        .ui
        .conversation
        .queue
        .push_back(crate::state::QueuedInput {
            key: "k-skill".into(),
            text: "/review".into(),
            skills: vec![activation],
            mark: 0,
            typed: None,
        });
    queue_more(&mut h, "b");
    end_turn(&mut h, "completed");
    assert_eq!(started(&h), ["a"]);
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::StartTurn { .. }))
        .unwrap();
    h.respond(
        id,
        ResponseData::Turn(Box::new(turn_dto(SES, "trn_2", 2, "running"))),
    );
    h.emit(
        "turn.completed",
        json!({"turn": turn(SES, "trn_2", 2, "completed")}),
    );
    let skill = h
        .take_request(|r| matches!(r, ClientRequest::StartTurn { .. }))
        .unwrap()
        .1;
    assert!(
        matches!(&skill, ClientRequest::StartTurn { text, skills, .. }
            if text == "/review" && skills.len() == 1),
        "{skill:?}"
    );
    assert_eq!(queued(&h), ["b"]);
}

fn queue_more(h: &mut Harness, text: &str) {
    h.events(typed(text)).event(key(KeyCode::Enter));
}

// Δ5, rule 7 (Documented): a queued message reaches the running turn when
// its tool calls finish. The protocol's `turn.steer` is read at exactly
// that boundary.
#[test]
fn a_queued_message_is_sent_into_the_turn_when_its_tool_calls_finish() {
    let mut h = open();
    running(&mut h);
    turn_item(
        &mut h,
        1,
        "user_message",
        "completed",
        json!({"text": "go"}),
    );
    turn_item(
        &mut h,
        2,
        "tool_call",
        "completed",
        json!({"name": "shell"}),
    );
    turn_item(&mut h, 3, "tool_call", "completed", json!({"name": "read"}));
    queue(&mut h, &["a", "b"]);
    assert!(steered(&h).is_empty(), "tool calls are still open");
    turn_item(
        &mut h,
        4,
        "tool_result",
        "completed",
        json!({"output": "1"}),
    );
    assert!(steered(&h).is_empty(), "one of two calls is still open");
    assert_eq!(queued(&h), ["a", "b"], "and it can still be taken back");
    turn_item(
        &mut h,
        5,
        "tool_result",
        "completed",
        json!({"output": "2"}),
    );
    assert_eq!(steered(&h), ["a\nb"], "one message, in typing order");
    assert!(queued(&h).is_empty());
    assert_eq!(history(&h), ["a", "b"]);
    assert!(started(&h).is_empty());

    // Queued after the tools finished: it waits for the next tool round, or
    // for the end of the turn.
    queue(&mut h, &["c"]);
    turn_item(
        &mut h,
        6,
        "assistant_message",
        "completed",
        json!({"text": "x"}),
    );
    assert_eq!(steered(&h).len(), 1);
    assert_eq!(queued(&h), ["c"]);
    end_turn(&mut h, "completed");
    assert_eq!(started(&h), ["c"]);
}

// A steer that fails (the turn ended on the way) loses nothing: the text
// goes back to the head of the queue and is sent as the next turn.
#[test]
fn a_refused_mid_turn_delivery_is_sent_when_the_turn_ends() {
    let mut h = open();
    running(&mut h);
    turn_item(
        &mut h,
        1,
        "tool_call",
        "completed",
        json!({"name": "shell"}),
    );
    queue(&mut h, &["a"]);
    turn_item(
        &mut h,
        2,
        "tool_result",
        "completed",
        json!({"output": "1"}),
    );
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::Steer { .. }))
        .unwrap();
    h.fail(
        id,
        TuiFailure::new(
            ErrorClass::InvalidInput,
            FailureKind::Other,
            "no active turn",
        ),
    );
    assert_eq!(queued(&h), ["a"]);
    assert!(h.last_notice().contains("kept in the queue"));
    // Another tool round does not try again: it waits for the turn's end.
    turn_item(
        &mut h,
        3,
        "tool_call",
        "completed",
        json!({"name": "shell"}),
    );
    turn_item(
        &mut h,
        4,
        "tool_result",
        "completed",
        json!({"output": "2"}),
    );
    assert!(steered(&h).is_empty());
    end_turn(&mut h, "completed");
    assert_eq!(started(&h), ["a"]);
}

// ----- Esc ---------------------------------------------------------------------------------------

// AC 8, Δ4, cell E2 (Observed on 2.1.333, capture 22; with a draft: probe E1).
#[test]
fn esc_interrupts_keeps_the_draft_and_the_queue_is_sent_next() {
    let mut h = open();
    running(&mut h);
    queue(&mut h, &["a", "b"]);
    h.events(typed("c"));
    h.event(key(KeyCode::Esc));
    assert!(interrupted(&h), "the turn is interrupted");
    assert_eq!(h.composer(), "c", "the draft is left alone");
    assert_eq!(queued(&h), ["a", "b"], "the queue is not taken back");
    assert!(started(&h).is_empty());
    end_turn(&mut h, "interrupted");
    assert_eq!(started(&h), ["a\nb"], "sent next, without another key");
    assert_eq!(h.composer(), "c");
}

// Δ4, cell E3 (Documented; probe V3): Esc in vim INSERT only leaves INSERT.
#[test]
fn esc_in_vim_insert_mode_does_not_interrupt() {
    let mut h = open();
    h.state.ui.conversation.vim = Some(Vim::default());
    running(&mut h);
    queue(&mut h, &["a"]);
    h.event(key(KeyCode::Esc));
    assert!(!interrupted(&h), "INSERT to NORMAL only");
    assert_eq!(queued(&h), ["a"]);
    h.event(key(KeyCode::Esc));
    assert!(interrupted(&h), "NORMAL: interrupt");
    assert_eq!(queued(&h), ["a"]);
}

// Δ15, cell K1 (Observed, UX 7; probe E4). Owner direction: match Claude Code.
#[test]
fn esc_esc_with_a_draft_clears_it_and_up_brings_it_back() {
    let mut h = open();
    h.events(typed("draft"));
    h.event(key(KeyCode::Esc));
    assert_eq!(h.composer(), "draft", "one Esc never discards");
    assert!(h.screen(80, 24).contains("esc again to clear"));
    // Another key in between disarms.
    h.event(char_key('!'));
    h.event(key(KeyCode::Esc));
    assert_eq!(h.composer(), "draft!");
    h.event(key(KeyCode::Esc));
    assert!(h.composer().is_empty(), "the second Esc clears");
    assert!(
        !matches!(
            h.state.ui.overlays.dialog,
            Some(crate::state::Dialog::Rewind(_))
        ),
        "it does not open the rewind picker"
    );
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "draft!", "Up recovers the draft");

    // Too slow: the second Esc only arms again.
    let mut h = open();
    h.events(typed("draft"));
    h.event(key(KeyCode::Esc));
    h.event(TuiEvent::Timer(
        crate::testing::fixtures::now() + chrono::Duration::seconds(2),
    ));
    h.event(key(KeyCode::Esc));
    assert_eq!(h.composer(), "draft");
}

// Δ23, cell E4 (Observed, UX 7): the TUI-side half. Undoing the turn itself
// is the rewind picker's job.
#[test]
fn esc_before_any_output_gives_the_prompt_back() {
    let mut h = open();
    running(&mut h);
    turn_item(
        &mut h,
        1,
        "user_message",
        "completed",
        json!({"text": "fix the tset"}),
    );
    h.event(key(KeyCode::Esc));
    assert!(interrupted(&h));
    assert_eq!(h.composer(), "fix the tset", "ready to be corrected");

    // Once something was produced the prompt stays in the transcript only.
    let mut h = open();
    running(&mut h);
    turn_item(
        &mut h,
        1,
        "user_message",
        "completed",
        json!({"text": "go"}),
    );
    turn_item(
        &mut h,
        2,
        "assistant_message",
        "completed",
        json!({"text": "ok"}),
    );
    h.event(key(KeyCode::Esc));
    assert!(interrupted(&h));
    assert!(h.composer().is_empty());

    // A draft is never replaced.
    let mut h = open();
    running(&mut h);
    turn_item(
        &mut h,
        1,
        "user_message",
        "completed",
        json!({"text": "go"}),
    );
    h.events(typed("draft")).event(key(KeyCode::Esc));
    assert_eq!(h.composer(), "draft");
}

// ----- send now ----------------------------------------------------------------------------------

fn ctrl_enter() -> TuiEvent {
    TuiEvent::key(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL))
}

// Δ6, cell E5 (Documented; probe E2).
#[test]
fn send_now_sends_the_queue_and_queues_the_draft_behind_it() {
    let chord = vec![ctrl(KeyCode::Char('x')), ctrl(KeyCode::Char('s'))];
    for (name, keys) in [("Ctrl+X Ctrl+S", chord), ("Ctrl+Enter", vec![ctrl_enter()])] {
        let mut h = open();
        running(&mut h);
        queue(&mut h, &["a", "b"]);
        h.events(typed("c"));
        h.events(keys.clone());
        assert_eq!(steered(&h), ["a\nb"], "{name}: the queue goes now, as one");
        assert_eq!(queued(&h), ["c"], "{name}: the draft queues behind");
        assert!(h.composer().is_empty(), "{name}");
        assert_eq!(history(&h), ["a", "b"], "{name}");
        assert_eq!(h.route(), crate::navigation::routes::CONVERSATION, "{name}");
        assert!(
            h.state.ui.conversation.stash.is_none(),
            "{name}: not Ctrl+S"
        );

        // Nothing queued: the draft itself goes to the running turn.
        let mut h = open();
        running(&mut h);
        h.events(typed("only"));
        h.events(keys.clone());
        assert_eq!(steered(&h), ["only"], "{name}");
        assert!(queued(&h).is_empty() && h.composer().is_empty(), "{name}");

        // Nothing at all.
        let mut h = open();
        running(&mut h);
        h.events(keys);
        assert!(steered(&h).is_empty());
        assert_eq!(
            h.last_notice(),
            "Nothing to send to the running turn",
            "{name}"
        );
    }
}

#[test]
fn the_prefix_key_only_claims_the_key_it_is_bound_with() {
    let mut h = open();
    h.event(ctrl(KeyCode::Char('x')));
    assert!(h.state.ui.conversation.key_prefix);
    h.event(char_key('q'));
    assert!(!h.state.ui.conversation.key_prefix);
    assert_eq!(h.composer(), "q", "any other key is itself");
    // Ctrl+S alone is still the stash.
    h.event(ctrl(KeyCode::Char('s')));
    assert!(h.composer().is_empty());
    assert!(h.state.ui.conversation.stash.is_some());
}

// ----- history search (Ctrl+R) -------------------------------------------------------------------

fn searching(h: &mut Harness, draft: &str, query: &str) {
    remember(h, &["cargo test login", "cargo build"]);
    h.events(typed(draft));
    h.event(ctrl(KeyCode::Char('r')));
    h.events(typed(query));
    assert_eq!(h.composer(), "cargo test login");
}

// AC 11, Δ14, cell K5 (Documented, "Reverse search with Ctrl+R"; probes S1 to S3).
#[test]
fn history_search_end_keys() {
    // Enter accepts the match and submits it.
    let mut h = open();
    searching(&mut h, "draft", "login");
    h.event(key(KeyCode::Enter));
    assert_eq!(started(&h), ["cargo test login"]);
    assert!(h.composer().is_empty());
    assert!(h.state.ui.conversation.search.is_none());

    // Tab accepts it for editing.
    let mut h = open();
    searching(&mut h, "draft", "login");
    h.event(key(KeyCode::Tab));
    assert!(h.state.ui.conversation.search.is_none());
    assert_eq!(h.composer(), "cargo test login");
    assert!(started(&h).is_empty());
    h.event(char_key('!'));
    assert_eq!(h.composer(), "cargo test login!");

    // So does Esc.
    let mut h = open();
    searching(&mut h, "draft", "login");
    h.event(key(KeyCode::Esc));
    assert!(h.state.ui.conversation.search.is_none());
    assert_eq!(h.composer(), "cargo test login");
    assert!(started(&h).is_empty());

    // Ctrl+C cancels: the original input is back, and nothing quits.
    let mut h = open();
    searching(&mut h, "draft", "login");
    h.event(ctrl(KeyCode::Char('c')));
    assert!(h.state.ui.conversation.search.is_none());
    assert_eq!(h.composer(), "draft");
    assert!(!h.state.should_quit);

    // Backspace on an empty query cancels too.
    let mut h = open();
    searching(&mut h, "draft", "lo");
    h.event(key(KeyCode::Backspace));
    h.event(key(KeyCode::Backspace));
    assert!(
        h.state.ui.conversation.search.is_some(),
        "the query is empty"
    );
    h.event(key(KeyCode::Backspace));
    assert!(h.state.ui.conversation.search.is_none());
    assert_eq!(h.composer(), "draft");
}

// ----- the remaining differences -------------------------------------------------------------

fn stored(h: &Harness) -> Vec<String> {
    h.effects
        .iter()
        .filter_map(|effect| match effect {
            crate::actions::Effect::RememberPrompt(entry) => Some(entry.text.clone()),
            _ => None,
        })
        .collect()
}

// Δ16, cells U18 and K3 (Documented; the cursor and the order after a send
// wait for probe H5): a draft cleared with Ctrl+C or Esc Esc comes back with
// Up, also after a send, and is never written to the prompt history store.
#[test]
fn a_cleared_draft_is_kept_for_up_but_not_stored() {
    let mut h = open();
    h.state.ui.prefs.persist_history = true;
    h.events(typed("half a thought"));
    h.event(ctrl(KeyCode::Char('c')));
    assert!(h.composer().is_empty());
    h.events(typed("another"));
    h.event(key(KeyCode::Esc)).event(key(KeyCode::Esc));
    assert!(h.composer().is_empty());
    assert!(stored(&h).is_empty(), "cleared drafts stay in memory");

    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "another");
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "half a thought");
    h.event(key(KeyCode::Down)).event(key(KeyCode::Down));
    assert!(h.composer().is_empty());

    // After a send the cleared drafts are still there, behind the input.
    h.events(typed("sent")).event(key(KeyCode::Enter));
    assert_eq!(stored(&h), ["sent"]);
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "sent");
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "another");
}

fn big_paste() -> String {
    (1..=12)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n")
}

// Δ19, cell K7 (Documented, changelog 2.1.72 and 2.1.288): a queued input
// keeps its collapsed paste. The queue and a take back show the
// placeholder; what is sent is the full text. Paste numbers are never
// reused in craft, so a taken-back placeholder needs no renumbering.
#[test]
fn a_queued_input_keeps_its_collapsed_paste() {
    let pasted = big_paste();
    let placeholder = "[Pasted text #1 +12 lines]";
    let mut h = open();
    running(&mut h);
    h.events(typed("see "));
    h.event(TuiEvent::Input(InputEvent::Paste(pasted.clone())));
    assert_eq!(h.composer(), format!("see {placeholder}"));
    h.event(key(KeyCode::Enter));
    assert_eq!(queued(&h), [format!("see {pasted}")], "sent in full");
    let screen = h.screen(80, 24);
    assert!(screen.contains(placeholder), "{screen}");
    assert!(!screen.contains("line 7"), "{screen}");

    // Take back: the placeholder and its content return to the composer.
    h.events(typed("draft"));
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), format!("see {placeholder}\ndraft"));
    assert_eq!(h.state.ui.conversation.pastes.len(), 1);

    // Queued again and delivered at the end of the turn: the full text.
    h.event(key(KeyCode::Enter));
    assert!(h.state.ui.conversation.pastes.is_empty());
    end_turn(&mut h, "completed");
    assert_eq!(started(&h), [format!("see {pasted}\ndraft")]);
}

// Δ19: send now queues the draft behind the queue with its paste collapsed.
#[test]
fn send_now_keeps_the_collapsed_paste_of_the_draft() {
    let pasted = big_paste();
    let placeholder = "[Pasted text #1 +12 lines]";
    let mut h = open();
    running(&mut h);
    queue(&mut h, &["first"]);
    h.event(TuiEvent::Input(InputEvent::Paste(pasted.clone())));
    h.event(ctrl_enter());
    assert_eq!(steered(&h), ["first"]);
    let queue = &h.state.ui.conversation.queue;
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].text, pasted, "sent in full");
    assert_eq!(queue[0].shown(), placeholder, "listed collapsed");
    assert!(h.state.ui.conversation.pastes.is_empty());
    let screen = h.screen(80, 24);
    assert!(screen.contains(placeholder), "{screen}");
    // Taken back, the placeholder and its content return together.
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), placeholder);
    assert_eq!(h.state.ui.conversation.expand_pastes(&h.composer()), pasted);
}

// Δ20, cell K6 (Documented): `/` in vim NORMAL mode opens the history
// search; in INSERT mode it is a character.
#[test]
fn vim_slash_in_normal_mode_opens_the_history_search() {
    let mut h = open();
    h.state.ui.conversation.vim = Some(Vim::default());
    remember(&mut h, &["cargo test"]);
    h.event(char_key('/'));
    assert_eq!(h.composer(), "/", "INSERT mode types it");
    assert!(h.state.ui.conversation.search.is_none());
    h.event(key(KeyCode::Backspace)).event(key(KeyCode::Esc));
    h.event(char_key('/'));
    assert!(h.state.ui.conversation.search.is_some());
    h.events(typed("cargo"));
    assert_eq!(h.composer(), "cargo test");
}

// Δ21, cell U1 (Documented, changelog 2.1.72): Up meets the open session's
// inputs before those of the workspace's other sessions.
#[test]
fn up_recalls_this_sessions_inputs_first() {
    use crate::components::editor::HistoryEntry;
    let mut h = open();
    let context = h.state.ui.conversation.composer.history_context().clone();
    assert!(
        context.session.is_some(),
        "the open session tags its inputs"
    );
    remember(&mut h, &["mine"]);
    // A newer input of another session of the same workspace.
    h.state
        .ui
        .conversation
        .composer
        .load_history([HistoryEntry {
            text: "theirs".to_owned(),
            workspace: context.workspace.clone(),
            session: Some("ses_other".to_owned()),
        }]);
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "mine");
    assert!(h.screen(80, 24).contains("History 2/2"));
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "theirs");
}

// Δ23, second half of cell E4: in Claude Code, Up after an interrupt
// restores the prompt and rewinds the conversation in one step. craft's
// conversation rewind is a fork into a new session (`session.rewind`, ADR
// 0021), which a plain Up must not trigger: Up recalls the interrupted
// prompt and the turn stays. The in-place rewind needs the daemon.
#[test]
fn up_after_an_interrupt_recalls_the_prompt_and_does_not_rewind() {
    let mut h = open();
    h.events(typed("fix the tset")).event(key(KeyCode::Enter));
    running(&mut h);
    turn_item(
        &mut h,
        1,
        "user_message",
        "completed",
        json!({"text": "fix the tset"}),
    );
    turn_item(
        &mut h,
        2,
        "assistant_message",
        "completed",
        json!({"text": "Looking"}),
    );
    h.event(key(KeyCode::Esc));
    assert!(interrupted(&h));
    end_turn(&mut h, "interrupted");
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "fix the tset");
    assert!(
        !h.requests()
            .iter()
            .any(|(_, r)| matches!(r, ClientRequest::Rewind { .. })),
        "no rewind (it would fork the session)"
    );
}

// Δ24, cell U17 (Documented, changelog 2.1.172): in a child's view Up never
// moves the parent's queued inputs into the child's composer. The queue is
// local to the open session: opening another one drops it, and says so.
#[test]
fn a_childs_view_never_takes_back_the_parents_queue() {
    let mut h = open();
    running(&mut h);
    queue(&mut h, &["for the parent"]);
    h.action(crate::actions::ClientAction::OpenChild(
        "ses_child".parse().unwrap(),
    ));
    assert!(
        h.notices()
            .iter()
            .any(|n| n.contains("1 queued input(s) of the previous session were discarded")),
        "{:?}",
        h.notices()
    );
    h.event(key(KeyCode::Up));
    assert!(
        !h.composer().contains("for the parent"),
        "{:?}",
        h.composer()
    );
    assert!(queued(&h).is_empty());
}

// Δ25, cell K8 (Documented, "Background a session with messages queued"):
// Claude Code backgrounds the session with its queue when the queue can
// move, and otherwise stays put with a notice. craft's queue lives in this
// client and cannot move with the session, so Left on an empty composer
// stays put, keeps the queue and says how to empty it; with nothing queued
// Left Left leaves to the hub as before.
#[test]
fn left_with_a_queue_stays_put_and_says_how_to_empty_it() {
    let mut h = open();
    running(&mut h);
    queue(&mut h, &["a", "b"]);
    let route = h.route().to_owned();
    h.event(key(KeyCode::Left)).event(key(KeyCode::Left));
    assert_eq!(h.route(), route, "still in the conversation");
    assert_eq!(queued(&h), ["a", "b"]);
    assert!(h.composer().is_empty());
    let notice = h
        .notices()
        .into_iter()
        .find(|n| n.contains("2 queued input(s) would be dropped on leaving"))
        .expect("a notice");
    assert!(notice.contains("ctrl+x ctrl+s sends them now"), "{notice}");
    assert!(notice.contains("takes them back"), "{notice}");
    assert!(notice.contains("/unqueue"), "{notice}");

    // Once the queue is empty, Left Left leaves.
    h.events(typed("/unqueue")).event(key(KeyCode::Enter));
    assert!(queued(&h).is_empty());
    h.event(key(KeyCode::Left)).event(key(KeyCode::Left));
    assert_eq!(h.route(), crate::navigation::routes::AGENTS);
}

// Δ23, cell E4 (Documented, changelog 2.1.73): Up after an interrupt gives
// the interrupted prompt back in one step, also when it is not the newest
// history entry (here it was sent by another client). It does it once: the
// next Up walks the history. No rewind is requested (see above).
#[test]
fn up_after_an_interrupt_gives_back_a_prompt_sent_elsewhere() {
    let mut h = open();
    remember(&mut h, &["older input"]);
    running(&mut h);
    turn_item(
        &mut h,
        1,
        "user_message",
        "completed",
        json!({"text": "from the web client"}),
    );
    turn_item(
        &mut h,
        2,
        "assistant_message",
        "completed",
        json!({"text": "Working"}),
    );
    h.event(key(KeyCode::Esc));
    assert!(interrupted(&h));
    // The interrupt has not landed: Up is the ordinary Up.
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "older input");
    h.event(key(KeyCode::Down));
    assert!(h.composer().is_empty());
    end_turn(&mut h, "interrupted");
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "from the web client");
    assert!(!browsing(&h), "the prompt is a draft, not a history entry");
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "older input");
    assert!(
        !h.requests()
            .iter()
            .any(|(_, r)| matches!(r, ClientRequest::Rewind { .. }))
    );
}

// Δ23: a turn that ended on its own is not "after an interrupt", and a new
// input ends that moment too.
#[test]
fn up_gives_back_only_the_prompt_of_a_turn_that_was_interrupted() {
    let mut h = open();
    remember(&mut h, &["older input"]);
    running(&mut h);
    turn_item(
        &mut h,
        1,
        "user_message",
        "completed",
        json!({"text": "elsewhere"}),
    );
    turn_item(
        &mut h,
        2,
        "assistant_message",
        "completed",
        json!({"text": "Done"}),
    );
    h.event(key(KeyCode::Esc));
    // The turn completed before the interrupt landed.
    end_turn(&mut h, "completed");
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "older input");
    assert!(h.state.ui.conversation.interrupted.is_none());
}

// Δ19: an input that cannot be queued (the queue is full) comes back into
// the composer as typed, its collapsed paste included.
#[test]
fn an_input_that_cannot_be_queued_comes_back_with_its_paste_collapsed() {
    let pasted = big_paste();
    let mut h = open();
    running(&mut h);
    for n in 0..crate::state::ui::MAX_QUEUED_INPUTS {
        h.state
            .ui
            .conversation
            .queue
            .push_back(crate::state::QueuedInput {
                key: format!("k{n}").into(),
                text: format!("q{n}"),
                skills: Vec::new(),
                mark: 0,
                typed: None,
            });
    }
    h.events(typed("see "));
    h.event(TuiEvent::Input(InputEvent::Paste(pasted.clone())));
    h.event(key(KeyCode::Enter));
    assert_eq!(h.composer(), "see [Pasted text #1 +12 lines]");
    assert_eq!(h.state.ui.conversation.pastes.len(), 1);
    assert_eq!(
        h.state.ui.conversation.expand_pastes(&h.composer()),
        format!("see {pasted}")
    );
}

// Δ22, cells U8 and U19: craft has no `!` shell mode (it needs the daemon to
// run a user command into the context, parity row `T-BANG-01`). Until it
// exists a `!` line is an ordinary message: queued, taken back and sent like
// any other, with no shell history of its own.
#[test]
fn a_bang_line_is_an_ordinary_message_until_shell_mode_exists() {
    let mut h = open();
    running(&mut h);
    queue(&mut h, &["!ls"]);
    assert_eq!(queued(&h), ["!ls"]);
    h.event(key(KeyCode::Up));
    assert_eq!(h.composer(), "!ls");
    h.event(key(KeyCode::Enter));
    end_turn(&mut h, "completed");
    assert_eq!(started(&h), ["!ls"]);
}
