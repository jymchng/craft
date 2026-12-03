//! Dispatcher tests of the composer and transcript ergonomics (WP6 of the
//! Claude Code parity matrix): stash, scoped history, the external editor
//! effect, the shortcuts panel, queue take-back, transcript search, prompt
//! jumps, click to expand, `/copy` and large pastes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Instant;

use crossterm::event::KeyCode;
use serde_json::json;

use crate::actions::Effect;
use crate::client::{ClientRequest, ResponseData};
use crate::components::editor::{HistoryEntry, HistoryScope};
use crate::components::vim::Vim;
use crate::events::{InputEvent, TuiEvent};
use crate::navigation::routes;
use crate::testing::fixtures::{Harness, SES, item, turn, turn_dto};
use crate::testing::{alt, char_key, ctrl, key, typed};

fn start_turn(h: &Harness) -> Option<String> {
    h.requests().into_iter().rev().find_map(|(_, r)| match r {
        ClientRequest::StartTurn { text, .. } => Some(text),
        _ => None,
    })
}

fn running(h: &mut Harness) {
    h.emit(
        "turn.started",
        json!({"turn": turn(SES, "trn_1", 1, "running")}),
    );
}

fn message(h: &mut Harness, n: u64, kind: &str, text: &str) {
    h.emit(
        "item.created",
        json!({"item": item(SES, &format!("itm_{n}"), n, kind, "completed", json!({"text": text}))}),
    );
}

#[test]
fn ctrl_s_stashes_restores_and_swaps_the_draft() {
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("first draft"));
    h.event(ctrl(KeyCode::Char('s')));
    assert_eq!(h.composer(), "", "the draft is put aside");
    assert!(h.last_notice().contains("Draft stashed"));
    assert_eq!(h.route(), routes::CONVERSATION, "no session browser");
    h.events(typed("second"));
    h.event(ctrl(KeyCode::Char('s')));
    assert_eq!(h.composer(), "first draft", "the two drafts swap");
    h.event(ctrl(KeyCode::Char('s')));
    assert_eq!(h.composer(), "second");
    h.event(ctrl(KeyCode::Char('c')));
    h.event(ctrl(KeyCode::Char('s')));
    assert_eq!(h.composer(), "first draft", "an empty composer restores");
    assert!(h.state.ui.conversation.stash.is_none());
    // Nothing to stash and nothing stashed: Ctrl+S browses sessions.
    h.event(ctrl(KeyCode::Char('c')));
    h.event(ctrl(KeyCode::Char('s')));
    assert_eq!(h.route(), routes::SESSIONS);
}

#[test]
fn stash_keeps_collapsed_pastes() {
    let mut h = Harness::new();
    h.open_default();
    let pasted = (1..=20)
        .map(|n| format!("l{n}"))
        .collect::<Vec<_>>()
        .join("\n");
    h.event(TuiEvent::Input(InputEvent::Paste(pasted.clone())));
    h.event(ctrl(KeyCode::Char('s')));
    assert!(h.state.ui.conversation.pastes.is_empty());
    h.event(ctrl(KeyCode::Char('s')));
    h.event(key(KeyCode::Enter));
    assert_eq!(start_turn(&h), Some(pasted), "the paste is still expanded");
}

#[test]
fn ctrl_r_cycles_the_history_scope_with_ctrl_s() {
    let mut h = Harness::new();
    h.open_default();
    let entry = |text: &str, workspace: Option<&str>, session: Option<&str>| HistoryEntry {
        text: text.to_owned(),
        workspace: workspace.map(str::to_owned),
        session: session.map(str::to_owned),
    };
    h.state.ui.conversation.composer.load_history([
        entry("deploy elsewhere", Some("prj_other"), Some("ses_9")),
        entry("deploy here earlier", None, Some("ses_8")),
        entry("deploy in this session", None, Some(SES)),
    ]);
    h.event(ctrl(KeyCode::Char('r')));
    h.events(typed("deploy"));
    let search = h.state.ui.conversation.search.clone().unwrap();
    assert_eq!(search.scope, HistoryScope::Workspace);
    // The default session has no workspace: the workspace scope is open.
    assert_eq!(h.composer(), "deploy in this session");
    h.event(ctrl(KeyCode::Char('s')));
    assert_eq!(
        h.state.ui.conversation.search.as_ref().unwrap().scope,
        HistoryScope::Session
    );
    h.event(ctrl(KeyCode::Char('r')));
    assert_eq!(
        h.composer(),
        "deploy in this session",
        "no older match in this session: it stays"
    );
    h.event(ctrl(KeyCode::Char('s')));
    h.event(ctrl(KeyCode::Char('r')));
    h.event(ctrl(KeyCode::Char('r')));
    assert_eq!(h.composer(), "deploy elsewhere", "all sessions");
    assert!(h.screen(120, 30).contains("search prompts (all sessions)"));
    // Ctrl+S during the search never stashes.
    assert!(h.state.ui.conversation.stash.is_none());
}

#[test]
fn remembered_inputs_become_effects_only_with_a_store() {
    let mut h = Harness::new();
    h.open_default();
    h.events(typed("hello")).event(key(KeyCode::Enter));
    assert!(
        !h.effects
            .iter()
            .any(|e| matches!(e, Effect::RememberPrompt(_)))
    );
    // The first turn ends, so the next input is sent at once. An input that
    // is only queued is not remembered yet (composer-keys spec difference
    // 17): before, `again` was remembered while `hello` was still on its way.
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::StartTurn { .. }))
        .unwrap();
    h.respond(
        id,
        ResponseData::Turn(Box::new(turn_dto(SES, "trn_1", 1, "completed"))),
    );
    h.state.ui.prefs.persist_history = true;
    h.events(typed("again")).event(key(KeyCode::Enter));
    let remembered: Vec<&HistoryEntry> = h
        .effects
        .iter()
        .filter_map(|e| match e {
            Effect::RememberPrompt(entry) => Some(entry),
            _ => None,
        })
        .collect();
    assert_eq!(remembered.len(), 1);
    assert_eq!(remembered[0].text, "again");
    assert_eq!(remembered[0].session.as_deref(), Some(SES));
}

#[test]
fn ctrl_g_emits_the_editor_effect_and_the_result_replaces_the_draft() {
    let mut h = Harness::new();
    h.open_default();
    let pasted = (1..=12)
        .map(|n| format!("p{n}"))
        .collect::<Vec<_>>()
        .join("\n");
    h.events(typed("look: "));
    h.event(TuiEvent::Input(InputEvent::Paste(pasted.clone())));
    h.event(ctrl(KeyCode::Char('g')));
    assert_eq!(
        h.effects.last(),
        Some(&Effect::ExternalEditor(format!("look: {pasted}"))),
        "the editor gets the full text"
    );
    assert_eq!(h.route(), routes::CONVERSATION, "not the palette");
    h.event(TuiEvent::Input(InputEvent::Edited(Ok(
        "rewritten\ntext".to_owned()
    ))));
    assert_eq!(h.composer(), "rewritten\ntext");
    assert!(h.state.ui.conversation.pastes.is_empty());
    // One undo step brings the draft back.
    h.event(ctrl(KeyCode::Char('z')));
    assert!(h.composer().starts_with("look: [Pasted text #1"));
    // A failed edit leaves the draft and says why.
    h.event(TuiEvent::Input(InputEvent::Edited(Err(
        "`vi` exited with 1".to_owned(),
    ))));
    assert!(h.composer().starts_with("look: "));
    assert!(
        h.last_notice()
            .contains("External editor: `vi` exited with 1")
    );
    // Elsewhere Ctrl+G is still the palette.
    h.event(key(KeyCode::F(1)));
    h.event(ctrl(KeyCode::Char('g')));
    assert_eq!(h.route(), routes::PALETTE);
}

#[test]
fn question_mark_on_an_empty_composer_toggles_the_shortcuts_panel() {
    let mut h = Harness::new();
    h.open_default();
    let screen = h.screen(100, 30);
    assert!(screen.contains("? for shortcuts"), "{screen}");
    h.event(char_key('?'));
    assert!(h.state.ui.conversation.shortcuts);
    assert_eq!(h.composer(), "", "`?` is not typed");
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("ctrl+s stash or restore the draft")
            && screen.contains("ctrl+g edit in $EDITOR")
            && screen.contains("/ commands"),
        "{screen}"
    );
    h.event(key(KeyCode::Esc));
    assert!(!h.state.ui.conversation.shortcuts);
    // With text in the composer `?` is a character.
    h.events(typed("why?"));
    assert_eq!(h.composer(), "why?");
    assert!(!h.state.ui.conversation.shortcuts);
    assert!(h.screen(100, 30).contains("F1 help"));
}

// Rewritten for the composer-keys spec (differences 1 and 4): Up used to
// take back only the newest queued input and Esc used to move the rest into
// the composer. Claude Code takes all of them back with Up, and Esc
// interrupts and leaves the queue to be sent. The detailed cases are in
// `composer_keys_tests.rs`.
#[test]
fn up_takes_back_all_queued_input_and_esc_leaves_the_queue_to_be_sent() {
    let mut h = Harness::new();
    h.open_default();
    running(&mut h);
    h.events(typed("one")).event(key(KeyCode::Enter));
    h.events(typed("two")).event(key(KeyCode::Enter));
    assert_eq!(h.state.ui.conversation.queue.len(), 2);
    assert!(h.screen(100, 30).contains("esc to interrupt"));
    h.event(key(KeyCode::Up));
    assert_eq!(
        h.composer(),
        "one\ntwo",
        "Up on an empty composer takes every queued input back"
    );
    assert!(h.state.ui.conversation.queue.is_empty());
    h.event(key(KeyCode::Enter));
    assert_eq!(h.state.ui.conversation.queue.len(), 1);
    h.event(key(KeyCode::Esc));
    assert!(
        h.composer().is_empty(),
        "Esc moves nothing into the composer"
    );
    assert_eq!(h.state.ui.conversation.queue.len(), 1);
    assert!(
        h.requests()
            .iter()
            .any(|(_, r)| matches!(r, ClientRequest::SessionOp { .. })),
        "and interrupts the turn"
    );
}

#[test]
fn transcript_search_finds_and_highlights_older_matches() {
    let mut h = Harness::new();
    h.open_default();
    for n in 1..=40 {
        let text = if n % 10 == 0 {
            format!("needle number {n}")
        } else {
            format!("hay {n}")
        };
        message(&mut h, n, "user_message", &text);
    }
    h.event(ctrl(KeyCode::Char('f')));
    h.events(typed("needle"));
    let search = h.state.ui.conversation.transcript_search.clone().unwrap();
    assert_eq!(search.matches, 4);
    assert_eq!(search.hit.as_ref().unwrap().0, "itm_40", "newest first");
    h.event(key(KeyCode::Enter));
    let hit = h
        .state
        .ui
        .conversation
        .transcript_search
        .clone()
        .unwrap()
        .hit;
    assert_eq!(hit.unwrap().0, "itm_30");
    h.event(ctrl(KeyCode::Char('f')));
    h.event(ctrl(KeyCode::Char('f')));
    let screen = h.screen(80, 24);
    assert!(
        screen.contains("needle number 10"),
        "scrolled to it\n{screen}"
    );
    assert!(screen.contains("search transcript: needle_"), "{screen}");
    assert_eq!(h.composer(), "", "typing went to the search");
    h.event(key(KeyCode::Esc));
    assert!(h.state.ui.conversation.transcript_search.is_none());
}

#[test]
fn prompt_jumps_scroll_from_prompt_to_prompt() {
    let mut h = Harness::new();
    h.open_default();
    let mut n = 0;
    for prompt in 1..=4 {
        n += 1;
        message(&mut h, n, "user_message", &format!("prompt {prompt}"));
        for line in 0..12 {
            n += 1;
            message(
                &mut h,
                n,
                "assistant_message",
                &format!("answer {prompt}.{line}"),
            );
        }
    }
    h.event(alt(KeyCode::Char('{')));
    let first = h.screen(80, 24);
    assert!(first.contains("prompt 4"), "{first}");
    h.event(alt(KeyCode::Char('{')));
    let second = h.screen(80, 24);
    assert!(
        second.contains("prompt 3") && !second.contains("prompt 4"),
        "{second}"
    );
    h.event(alt(KeyCode::Char('}')));
    assert!(h.screen(80, 24).contains("prompt 4"));
    h.event(alt(KeyCode::Char('}')));
    assert_eq!(h.state.ui.conversation.scroll, 0, "past the last: the tail");
}

#[test]
fn a_click_expands_the_entry_under_it() {
    let mut h = Harness::new();
    h.open_default();
    h.state.ui.terminal.size = (80, 24);
    let output = (1..=9)
        .map(|n| format!("out {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    h.emit(
        "item.created",
        json!({"item": item(SES, "itm_c", 1, "tool_call", "completed", json!({"tool_call_id": "c1", "tool_name": "bash", "arguments": {"command": "ls"}}))}),
    );
    h.emit(
        "item.created",
        json!({"item": item(SES, "itm_r", 2, "tool_result", "completed", json!({"tool_call_id": "c1", "output": output, "is_error": false}))}),
    );
    let screen = h.screen(80, 24);
    assert!(screen.contains("+6 lines (ctrl+o to expand)"), "{screen}");
    let row = screen
        .lines()
        .position(|line| line.contains("bash("))
        .unwrap();
    h.event(TuiEvent::Input(InputEvent::Click(
        5,
        u16::try_from(row).unwrap(),
    )));
    assert!(h.state.ui.conversation.expanded.contains("itm_c"));
    assert!(h.screen(80, 24).contains("out 9"));
    // A click outside the transcript does nothing.
    h.event(TuiEvent::Input(InputEvent::Click(5, 23)));
    assert!(h.state.ui.conversation.expanded.contains("itm_c"));
}

#[test]
fn copy_puts_the_latest_response_on_the_clipboard() {
    let mut h = Harness::new();
    h.open_default();
    message(&mut h, 1, "assistant_message", "first **answer**");
    message(&mut h, 2, "assistant_message", "second answer");
    h.command("/copy");
    assert_eq!(
        h.effects.last(),
        Some(&Effect::Clipboard("second answer".to_owned()))
    );
    h.command("/copy 2");
    assert_eq!(
        h.effects.last(),
        Some(&Effect::Clipboard("first **answer**".to_owned())),
        "Markdown source, no box drawing"
    );
    h.command("/copy 9");
    assert!(h.last_notice().contains("fewer than 9"));
}

#[test]
fn rename_updates_the_session_title() {
    use crate::client::{ResponseData, SessionOp};
    let mut h = Harness::new();
    h.open_default();
    h.command("/rename");
    assert!(h.last_notice().contains("the new name is missing"));
    h.command("/rename Login fix");
    let (id, request) = h
        .take_request(|r| matches!(r, ClientRequest::SessionOp { .. }))
        .unwrap();
    assert!(matches!(
        request,
        ClientRequest::SessionOp { op: SessionOp::Rename { ref title }, .. } if title == "Login fix"
    ));
    let renamed = crate::testing::fixtures::session(SES, "Login fix", "completed");
    h.respond(id, ResponseData::Session(Box::new(renamed)));
    assert_eq!(h.last_notice(), "Session renamed to: Login fix");
    assert_eq!(h.state.view().unwrap().session.title, "Login fix");
}

#[test]
fn detailed_view_says_so_and_stamps_messages() {
    let mut h = Harness::new();
    h.open_default();
    h.emit(
        "item.created",
        json!({"item": item(SES, "itm_1", 1, "assistant_message", "completed", json!({"text": "hi", "model": "craft-large"}))}),
    );
    h.event(ctrl(KeyCode::Char('o')));
    let screen = h.screen(100, 30);
    assert!(
        screen.contains("Showing detailed transcript · ctrl+o to toggle"),
        "{screen}"
    );
    assert!(screen.contains("10:00:00Z · craft-large"), "{screen}");
}

#[test]
fn vim_mode_shows_its_label_and_esc_leaves_insert_mode() {
    let mut h = Harness::new();
    h.open_default();
    h.state.ui.conversation.vim = Some(Vim::default());
    assert!(h.screen(80, 24).contains("-- INSERT --"));
    h.events(typed("text"));
    h.event(key(KeyCode::Esc));
    assert!(h.screen(80, 24).contains("-- NORMAL --"));
    assert!(
        !h.requests()
            .iter()
            .any(|(_, r)| matches!(r, ClientRequest::SessionOp { .. })),
        "Esc in insert mode does not interrupt"
    );
}

#[test]
fn a_ten_thousand_line_paste_stays_bounded() {
    let mut h = Harness::new();
    h.open_default();
    let pasted = (0..10_000)
        // About 120 KB: under the composer's 256 KiB cap.
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let started = Instant::now();
    h.event(TuiEvent::Input(InputEvent::Paste(pasted.clone())));
    let _ = h.screen(120, 40);
    h.event(key(KeyCode::Enter));
    let elapsed = started.elapsed();
    assert_eq!(h.state.ui.conversation.composer.lines().len(), 1);
    assert_eq!(start_turn(&h), Some(pasted));
    // Linear work: far below a second even on a loaded debug build.
    assert!(elapsed.as_secs() < 5, "took {elapsed:?}");
}
